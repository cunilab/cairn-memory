use crate::capture::{
    SessionTouch, capture_in_tx, clipped_recent_files, known_capture, upsert_session,
};
use crate::memory::resolve_project_on;
use crate::rule_cards::move_rule_cards;
use crate::{Result, Store, StoreError};
use cairn_core::account::hash_token;
use cairn_core::capture::observation::OBSERVATION_TTL_SECONDS;
use cairn_core::capture::{ChatContext, ObservationInput, WorkContext, redact_work_context};
use cairn_core::id::{new_id, sha256_hex};
use cairn_core::process::jobs::{JobKind, distill_key};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};

#[derive(Clone, Copy)]
pub struct Writer<'a> {
    pub person: &'a str,
    pub device: &'a str,
    pub token: &'a str,
}

#[derive(sqlx::FromRow)]
struct Installation {
    hook_installation_epoch: Option<i64>,
    hook_installation_hash: Option<String>,
}

impl Installation {
    fn verify(&self, proof: &str) -> Result<i64> {
        match (self.hook_installation_epoch, &self.hook_installation_hash) {
            (Some(epoch), Some(hash)) if *hash == hash_token(proof) => Ok(epoch),
            _ => Err(StoreError::DeviceUnauthorized),
        }
    }
}

#[derive(sqlx::FromRow, Serialize)]
struct Stream {
    #[serde(skip)]
    device_id: String,
    #[serde(skip)]
    installation_epoch: i64,
    writer_epoch: i64,
    committed_through: i64,
    compacted_through: i64,
}

impl Stream {
    fn verify(&self, device: &str, installation_epoch: i64, writer_epoch: i64) -> Result<()> {
        if self.device_id == device
            && self.installation_epoch == installation_epoch
            && self.writer_epoch == writer_epoch
        {
            Ok(())
        } else {
            Err(StoreError::OrderedSessionConflict)
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    source_device_id: String,
    destination_device_id: String,
    destination_installation_epoch: i64,
    pub sessions: Vec<TransferSession>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferSession {
    pub session_id: String,
    writer_epoch: i64,
    committed_through: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Close {
    pub session_id: String,
    pub close_id: String,
    pub chat: Option<ChatContext>,
    project_id: Option<String>,
    generation: Option<i64>,
    callback_chain: Option<String>,
    no_session_observation: Option<String>,
    nudge_asked: Option<bool>,
    nudge_saved: Option<bool>,
}

pub enum HookEvent {
    Capture(Box<ObservationInput>, Option<String>),
    Close(Close),
}

#[derive(sqlx::FromRow)]
struct Scope {
    project_id: Option<String>,
    chat_hash: Option<String>,
    thread_hash: Option<String>,
    run_generation: i64,
    ended: bool,
    close_provenance: Option<String>,
}

impl Scope {
    fn matches_chat(&self, chat: Option<&ChatContext>) -> bool {
        self.chat_hash.as_deref() == chat_hash(chat)
            && self.thread_hash.as_deref() == thread_hash(chat)
    }
}

#[derive(Default)]
pub struct Applied {
    pub committed_through: Option<i64>,
    pub blocked: Option<&'static str>,
    pub outcome: Option<Value>,
}

fn chat_hash(chat: Option<&ChatContext>) -> Option<&str> {
    chat.map(|chat| chat.chat_id_hash.as_str())
}

fn thread_hash(chat: Option<&ChatContext>) -> Option<&str> {
    chat.and_then(|chat| chat.thread_id_hash.as_ref())
        .map(|hash| hash.as_str())
}

fn stage_scope(project: Option<&str>, chat: Option<&ChatContext>) -> String {
    sha256_hex(&[
        project.unwrap_or_default(),
        chat_hash(chat).unwrap_or_default(),
        thread_hash(chat).unwrap_or_default(),
    ])
}

fn denied() -> StoreError {
    StoreError::Forbidden("ordered session access denied".into())
}

fn stream_conflict() -> StoreError {
    StoreError::Conflict("ordered writer or prefix changed".into())
}

async fn lock_device(
    conn: &mut PgConnection,
    person: &str,
    device: &str,
    token: Option<&str>,
    active: bool,
) -> Result<Installation> {
    sqlx::query_as(
        "SELECT hook_installation_epoch, hook_installation_hash
           FROM devices d JOIN accounts a USING (person_id)
          WHERE d.person_id = $1 AND d.device_id = $2 AND a.status = 'active'
            AND (NOT $4 OR d.status = 'active') AND ($3::text IS NULL OR d.token_hash = $3)
          FOR UPDATE OF d",
    )
    .bind(person)
    .bind(device)
    .bind(token.map(hash_token))
    .bind(active)
    .fetch_optional(conn)
    .await?
    .ok_or(StoreError::DeviceUnauthorized)
}

impl Writer<'_> {
    async fn lock(self, conn: &mut PgConnection) -> Result<Installation> {
        lock_device(conn, self.person, self.device, Some(self.token), true).await
    }
}

pub(crate) async fn lock_hook_stream(
    conn: &mut PgConnection,
    person: &str,
    session: &str,
) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 4122))")
        .bind(sha256_hex(&[person, session]))
        .execute(conn)
        .await?;
    Ok(())
}

async fn stream(conn: &mut PgConnection, person: &str, session: &str) -> Result<Option<Stream>> {
    Ok(sqlx::query_as(
        "SELECT device_id, installation_epoch, writer_epoch, committed_through, compacted_through
           FROM hook_streams WHERE person_id = $1 AND session_id = $2",
    )
    .bind(person)
    .bind(session)
    .fetch_optional(conn)
    .await?)
}

async fn scope(conn: &mut PgConnection, person: &str, session: &str) -> Result<Option<Scope>> {
    Ok(sqlx::query_as(
        "SELECT project_id, context->'chat'->>'chat_id_hash' AS chat_hash,
                context->'chat'->>'thread_id_hash' AS thread_hash, run_generation,
                ended_at IS NOT NULL AS ended, close_provenance
           FROM sessions WHERE person_id = $1 AND session_id = $2 FOR NO KEY UPDATE",
    )
    .bind(person)
    .bind(session)
    .fetch_optional(conn)
    .await?)
}

async fn require_project(
    conn: &mut PgConnection,
    person: &str,
    project: Option<&str>,
) -> Result<()> {
    if let Some(project) = project {
        let member = sqlx::query_scalar::<_, bool>(
            "SELECT true FROM project_members WHERE person_id = $1 AND project_id = $2 FOR SHARE",
        )
        .bind(person)
        .bind(project)
        .fetch_optional(conn)
        .await?;
        if member.is_none() {
            return Err(denied());
        }
    }
    Ok(())
}

async fn check_session_scope(
    conn: &mut PgConnection,
    person: &str,
    existing: Option<&Scope>,
    work: &WorkContext,
) -> Result<()> {
    if let Some(existing) = existing {
        if !existing.matches_chat(work.chat.as_ref()) {
            return Err(denied());
        }
        require_project(conn, person, existing.project_id.as_deref()).await?;
    }
    Ok(())
}

async fn check_scope(
    conn: &mut PgConnection,
    person: &str,
    existing: Option<&Scope>,
    work: &WorkContext,
    allow_project_change: bool,
) -> Result<Option<String>> {
    check_session_scope(conn, person, existing, work).await?;
    let project = resolve_project_on(&mut *conn, person, work)
        .await?
        .project_id;
    // A named project must resolve for this person. Only a request bound to the session's
    // recorded project, like a close binding, also requires that the project is unchanged.
    if work.project_id.is_some() && project.is_none()
        || !allow_project_change && existing.is_some_and(|found| found.project_id != project)
    {
        return Err(denied());
    }
    Ok(project)
}

async fn resolve_incoming_project(
    conn: &mut PgConnection,
    person: &str,
    work: &WorkContext,
    capture: bool,
) -> Result<std::result::Result<Option<String>, &'static str>> {
    match resolve_project_on(&mut *conn, person, work).await {
        Ok(resolved) if !capture && work.project_id.is_some() && resolved.project_id.is_none() => {
            Ok(Err("scope_denied"))
        }
        Ok(resolved) => Ok(Ok(resolved.project_id)),
        Err(StoreError::Forbidden(_) | StoreError::NotFound(_) | StoreError::Validation(_)) => {
            Ok(Err("scope_denied"))
        }
        Err(error) => Err(error),
    }
}

pub(crate) async fn lock_legacy(
    conn: &mut PgConnection,
    person: &str,
    session: &str,
    device: Option<(&str, Option<&str>)>,
) -> Result<()> {
    let enrolled = if let Some((device, token)) = device {
        lock_device(conn, person, device, token, true)
            .await?
            .hook_installation_epoch
            .is_some()
    } else {
        false
    };
    lock_hook_stream(conn, person, session).await?;
    if enrolled || stream(conn, person, session).await?.is_some() {
        return Err(StoreError::OrderedWriterRequired);
    }
    Ok(())
}

async fn locked_stream(
    conn: &mut PgConnection,
    writer: Writer<'_>,
    proof: &str,
    session: &str,
    epoch: i64,
) -> Result<Stream> {
    let installation = writer.lock(conn).await?.verify(proof)?;
    lock_hook_stream(conn, writer.person, session).await?;
    let stream = stream(conn, writer.person, session)
        .await?
        .ok_or(StoreError::OrderedSessionConflict)?;
    stream.verify(writer.device, installation, epoch)?;
    Ok(stream)
}

impl Store {
    pub async fn enroll_hook_writer(&self, writer: Writer<'_>, proof: &str) -> Result<i64> {
        let mut tx = self.pool.begin().await?;
        let installation = writer.lock(&mut tx).await?;
        let epoch = if installation.hook_installation_epoch.is_some() {
            installation.verify(proof)?
        } else {
            set_installation(&mut tx, writer.device, proof).await?
        };
        tx.commit().await?;
        Ok(epoch)
    }

    pub async fn recover_hook_installation(
        &self,
        owner: &str,
        device: &str,
        proof: &str,
    ) -> Result<i64> {
        let mut tx = self.pool.begin().await?;
        lock_device(&mut tx, owner, device, None, true).await?;
        let epoch = set_installation(&mut tx, device, proof).await?;
        let sessions: Vec<String> = sqlx::query_scalar(
            "SELECT session_id FROM hook_streams WHERE person_id = $1 AND device_id = $2 ORDER BY session_id COLLATE \"C\"",
        ).bind(owner).bind(device).fetch_all(&mut *tx).await?;
        for session in sessions {
            lock_hook_stream(&mut tx, owner, &session).await?;
            change_writer(&mut tx, owner, &session, device, epoch).await?;
        }
        tx.commit().await?;
        Ok(epoch)
    }

    pub async fn discover_hook_writer(
        &self,
        writer: Writer<'_>,
        session: Option<&str>,
        work: &WorkContext,
    ) -> Result<(Option<i64>, Option<Value>)> {
        let mut tx = self.pool.begin().await?;
        let epoch = writer.lock(&mut tx).await?.hook_installation_epoch;
        let status = if let Some(session) = session {
            lock_hook_stream(&mut tx, writer.person, session).await?;
            let existing = scope(&mut tx, writer.person, session).await?;
            check_scope(&mut tx, writer.person, existing.as_ref(), work, true).await?;
            // No run is left to end: none was ever stored, or an end or the sweep closed it.
            let ended = existing.as_ref().is_none_or(|run| run.ended);
            Some(match stream(&mut tx, writer.person, session).await? {
                Some(stream) if stream.device_id == writer.device => {
                    json!({"claimed": true, "stream": stream, "run_ended": ended})
                }
                Some(_) => json!({"claimed": true, "run_ended": ended}),
                None => json!({"claimed": false, "run_ended": ended}),
            })
        } else {
            None
        };
        tx.commit().await?;
        Ok((epoch, status))
    }

    pub async fn claim_hook_writer(
        &self,
        writer: Writer<'_>,
        proof: &str,
        session: &str,
        work: &WorkContext,
    ) -> Result<Value> {
        let mut tx = self.pool.begin().await?;
        let installation = writer.lock(&mut tx).await?.verify(proof)?;
        lock_hook_stream(&mut tx, writer.person, session).await?;
        let scoped = scope(&mut tx, writer.person, session).await?;
        check_scope(&mut tx, writer.person, scoped.as_ref(), work, true).await?;
        let stream = match stream(&mut tx, writer.person, session).await? {
            Some(existing) => {
                existing.verify(writer.device, installation, existing.writer_epoch)?;
                existing
            }
            None => sqlx::query_as(
                "INSERT INTO hook_streams (person_id, session_id, device_id, installation_epoch)
                 VALUES ($1,$2,$3,$4)
                 RETURNING device_id, installation_epoch, writer_epoch, committed_through, compacted_through",
            ).bind(writer.person).bind(session).bind(writer.device).bind(installation)
                 .fetch_one(&mut *tx).await?,
        };
        tx.commit().await?;
        Ok(json!(stream))
    }

    /// Hands what `source` holds to the writer's device, which replaced it on one computer. The
    /// evidence is the installation proof the server accepted for `source`, revoked or not, shown
    /// by an active device of the same person. A source that never registered a proof and writes
    /// no conversation has nothing a proof would protect. Without a session this only checks that
    /// evidence.
    /// With one, its stream, brief stages and the right to acknowledge its rule cards move;
    /// repeating it changes nothing more.
    pub async fn take_over_hook_writer(
        &self,
        writer: Writer<'_>,
        proof: &str,
        source: &str,
        session: Option<&str>,
    ) -> Result<()> {
        if source == writer.device {
            return Err(stream_conflict());
        }
        let mut tx = self.pool.begin().await?;
        let mut devices = [source, writer.device];
        devices.sort_unstable();
        let mut destination = None;
        for device in devices {
            if device == writer.device {
                destination = Some(writer.lock(&mut tx).await?);
            } else {
                let held = lock_device(&mut tx, writer.person, device, None, false).await?;
                // Under this row lock the device can neither register a proof nor claim.
                let claimed: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM hook_streams WHERE person_id = $1 AND device_id = $2)",
                )
                .bind(writer.person)
                .bind(device)
                .fetch_one(&mut *tx)
                .await?;
                if held.hook_installation_hash.is_some() || claimed {
                    held.verify(proof)?;
                }
            }
        }
        if let Some(session) = session {
            let installation = destination
                .ok_or(StoreError::DeviceUnauthorized)?
                .verify(proof)?;
            lock_hook_stream(&mut tx, writer.person, session).await?;
            if stream(&mut tx, writer.person, session)
                .await?
                .is_some_and(|stream| stream.device_id == source)
            {
                change_writer(&mut tx, writer.person, session, writer.device, installation).await?;
            }
            move_brief_stages(&mut tx, writer.person, session, source, writer.device).await?;
            move_rule_cards(&mut tx, writer.person, session, source, writer.device).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn rebind_hook_writers(
        &self,
        person: &str,
        mut transfer: Transfer,
    ) -> Result<Vec<Value>> {
        let mut tx = self.pool.begin().await?;
        let mut devices = [&transfer.source_device_id, &transfer.destination_device_id];
        devices.sort_unstable();
        if devices[0] == devices[1] {
            return Err(stream_conflict());
        }
        for device in devices {
            let destination = *device == transfer.destination_device_id;
            let installation = lock_device(&mut tx, person, device, None, destination).await?;
            if destination
                && installation.hook_installation_epoch
                    != Some(transfer.destination_installation_epoch)
            {
                return Err(stream_conflict());
            }
        }
        transfer
            .sessions
            .sort_unstable_by(|a, b| a.session_id.cmp(&b.session_id));
        let mut changed = Vec::with_capacity(transfer.sessions.len());
        for expected in transfer.sessions {
            lock_hook_stream(&mut tx, person, &expected.session_id).await?;
            let current = stream(&mut tx, person, &expected.session_id)
                .await?
                .ok_or_else(stream_conflict)?;
            if current.device_id != transfer.source_device_id
                || current.writer_epoch != expected.writer_epoch
                || current.committed_through != expected.committed_through
            {
                return Err(stream_conflict());
            }
            let stream = change_writer(
                &mut tx,
                person,
                &expected.session_id,
                &transfer.destination_device_id,
                transfer.destination_installation_epoch,
            )
            .await?;
            move_brief_stages(
                &mut tx,
                person,
                &expected.session_id,
                &transfer.source_device_id,
                &transfer.destination_device_id,
            )
            .await?;
            move_rule_cards(
                &mut tx,
                person,
                &expected.session_id,
                &transfer.source_device_id,
                &transfer.destination_device_id,
            )
            .await?;
            changed.push(
                json!({"session_id": expected.session_id, "writer_epoch": stream.writer_epoch,
                "committed_through": stream.committed_through}),
            );
        }
        tx.commit().await?;
        Ok(changed)
    }
}

async fn move_brief_stages(
    conn: &mut PgConnection,
    person: &str,
    session: &str,
    source: &str,
    destination: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE hook_brief_stages SET transferred_device_id = $4
          WHERE person_id = $1 AND session_id = $2
            AND COALESCE(transferred_device_id, device_id) = $3",
    )
    .bind(person)
    .bind(session)
    .bind(source)
    .bind(destination)
    .execute(conn)
    .await?;
    Ok(())
}

async fn set_installation(conn: &mut PgConnection, device: &str, proof: &str) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "UPDATE devices SET hook_installation_epoch = nextval('hook_writer_epoch_seq'),
                            hook_installation_hash = $2 WHERE device_id = $1
          RETURNING hook_installation_epoch",
    )
    .bind(device)
    .bind(hash_token(proof))
    .fetch_one(conn)
    .await?)
}

async fn change_writer(
    conn: &mut PgConnection,
    person: &str,
    session: &str,
    device: &str,
    installation: i64,
) -> Result<Stream> {
    Ok(sqlx::query_as(
        "UPDATE hook_streams SET device_id = $3, installation_epoch = $4,
                                 writer_epoch = nextval('hook_writer_epoch_seq')
          WHERE person_id = $1 AND session_id = $2
          RETURNING device_id, installation_epoch, writer_epoch, committed_through, compacted_through",
    ).bind(person).bind(session).bind(device).bind(installation).fetch_one(conn).await?)
}

pub struct Entry<'a> {
    pub sequence: i64,
    pub transport_id: &'a str,
    pub digest: &'a str,
    pub event: Option<HookEvent>,
    /// A capture sent once before by a writer that kept no receipt, applied only when it cannot
    /// have arrived.
    pub unproven: bool,
    /// Seconds since an unproven capture was first sent, as its writer counts them.
    pub first_send_age: Option<i64>,
}

/// An unproven capture first sent less than this long ago, with no copy here, never arrived: a
/// capture is kept for at least seven days after it arrives.
const NEVER_ARRIVED_SECONDS: i64 = 24 * 60 * 60;

/// Whether a capture sent once before still is here (`true`) or cannot have arrived (`false`);
/// the error is why neither can be said. A capture and its session row are written together and
/// rows are never deleted, so without a row none of the session's earlier sends arrived. A row
/// also says so when nothing on it is a capture's: every capture since 0.1.9 leaves the
/// `capture_project_id` key, even with no project, and older ones leave a pending or distilled
/// mark or an observation. A receipt that found none speaks for the rest: each was sent before this
/// writer took the session.
async fn prior_send(
    conn: &mut PgConnection,
    person: &str,
    session: &str,
    has_row: bool,
    input: &ObservationInput,
) -> Result<std::result::Result<bool, &'static str>> {
    let Ok(observation) = cairn_core::capture::normalize_observation(input) else {
        return Ok(Err("invalid_entry"));
    };
    match known_capture(&mut *conn, person, &observation).await {
        Ok(false) => {}
        Ok(true) => return Ok(Ok(true)),
        Err(StoreError::Conflict(_)) => return Ok(Err("business_conflict")),
        Err(error) => return Err(error),
    }
    let never = !has_row
        || sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM hook_receipts
              WHERE person_id = $1 AND session_id = $2 AND outcome ? 'session_absent')
             OR EXISTS (SELECT 1 FROM sessions s
              WHERE s.person_id = $1 AND s.session_id = $2
                AND NOT s.context ? 'capture_project_id'
                AND s.pending_since IS NULL AND s.distilled_at IS NULL
                AND NOT EXISTS (SELECT 1 FROM observations o
                  WHERE o.person_id = s.person_id AND o.session_id = s.session_id))",
        )
        .bind(person)
        .bind(session)
        .fetch_one(conn)
        .await?;
    Ok(if never { Ok(false) } else { Err("uncertain") })
}

pub struct CloseBinding<'a> {
    pub session: &'a str,
    pub epoch: i64,
    pub context: &'a WorkContext,
    pub chain: &'a str,
    pub transport_id: &'a str,
    pub digest: &'a str,
}

#[derive(sqlx::FromRow)]
struct Receipt {
    transport_id: String,
    digest: String,
    outcome: Value,
    project_id: Option<String>,
}

impl Store {
    pub async fn apply_hook_event(
        &self,
        writer: Writer<'_>,
        proof: &str,
        session: &str,
        epoch: i64,
        entry: Entry<'_>,
    ) -> Result<Applied> {
        let mut tx = self.pool.begin().await?;
        let stream = locked_stream(&mut tx, writer, proof, session, epoch).await?;
        let Some(event) = entry.event else {
            return Ok(Applied {
                blocked: Some("invalid_entry"),
                ..Applied::default()
            });
        };
        let session_scope = scope(&mut tx, writer.person, session).await?;
        let work = match &event {
            HookEvent::Capture(input, _) => input.context.clone(),
            HookEvent::Close(close) => WorkContext {
                project_id: close.project_id.clone(),
                chat: close.chat.clone(),
                ..WorkContext::default()
            },
        };
        let capture = matches!(event, HookEvent::Capture(..));
        if let Err(error) =
            check_session_scope(&mut tx, writer.person, session_scope.as_ref(), &work).await
        {
            return match error {
                StoreError::Forbidden(_) => Ok(Applied {
                    blocked: Some("scope_denied"),
                    ..Applied::default()
                }),
                error => Err(error),
            };
        }
        let blocked = |reason| Applied {
            blocked: Some(reason),
            committed_through: Some(stream.committed_through),
            outcome: None,
        };
        if entry.sequence <= stream.committed_through {
            let prior: Option<Receipt> = sqlx::query_as(
                "SELECT transport_id, digest, outcome, project_id FROM hook_receipts
                  WHERE person_id = $1 AND session_id = $2 AND sequence = $3",
            )
            .bind(writer.person)
            .bind(session)
            .bind(entry.sequence)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(prior) = prior {
                match require_project(&mut tx, writer.person, prior.project_id.as_deref()).await {
                    Err(StoreError::Forbidden(_)) => {
                        return Ok(Applied {
                            blocked: Some("scope_denied"),
                            ..Applied::default()
                        });
                    }
                    other => other?,
                }
                if prior.transport_id == entry.transport_id && prior.digest == entry.digest {
                    tx.commit().await?;
                    return Ok(Applied {
                        committed_through: Some(stream.committed_through),
                        outcome: Some(prior.outcome),
                        blocked: None,
                    });
                }
                return Ok(blocked("identity_conflict"));
            }
            if let Err(reason) =
                resolve_incoming_project(&mut tx, writer.person, &work, capture).await?
            {
                return Ok(Applied {
                    blocked: Some(reason),
                    ..Applied::default()
                });
            }
            return Ok(blocked("identity_conflict"));
        }
        if stream.committed_through.checked_add(1) != Some(entry.sequence) {
            if let Err(reason) =
                resolve_incoming_project(&mut tx, writer.person, &work, capture).await?
            {
                return Ok(Applied {
                    blocked: Some(reason),
                    ..Applied::default()
                });
            }
            return Ok(blocked("sequence_gap"));
        }
        let transport_used = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM hook_receipts WHERE person_id = $1 AND session_id = $2 AND transport_id = $3)",
        ).bind(writer.person).bind(session).bind(entry.transport_id).fetch_one(&mut *tx).await?;
        if transport_used {
            return Ok(blocked("identity_conflict"));
        }
        let recent = entry
            .first_send_age
            .is_some_and(|age| (0..NEVER_ARRIVED_SECONDS).contains(&age));
        let mut close_id = None;
        let mut callback_chain = None;
        let mut receipt_project;
        let mut result = match event {
            HookEvent::Capture(input, chain) => 'capture: {
                // The session's record shows that nothing of it sent before this writer arrived.
                let mut session_absent = false;
                if entry.unproven {
                    let has_row = session_scope.is_some();
                    match prior_send(&mut tx, writer.person, session, has_row, &input).await? {
                        Ok(false) => session_absent = true,
                        // Still here: settled without touching the session.
                        Ok(true) => {
                            receipt_project = session_scope.and_then(|row| row.project_id);
                            break 'capture json!({"result": "duplicate", "generation": null});
                        }
                        // The age speaks for this capture alone, so it leaves no mark that
                        // would speak for the session's older ones.
                        Err("uncertain") if recent => {}
                        Err(reason) => return Ok(blocked(reason)),
                    }
                }
                receipt_project =
                    match resolve_incoming_project(&mut tx, writer.person, &work, true).await? {
                        Ok(project) => project,
                        Err(reason) => {
                            return Ok(Applied {
                                blocked: Some(reason),
                                ..Applied::default()
                            });
                        }
                    };
                let (capture, attachment) = match capture_in_tx(
                    &mut tx,
                    writer.person,
                    Some(writer.device),
                    *input,
                )
                .await
                {
                    Ok(capture) => capture,
                    Err(StoreError::Conflict(_)) => return Ok(blocked("business_conflict")),
                    Err(StoreError::Validation(_)) => return Ok(blocked("invalid_entry")),
                    Err(StoreError::NotFound(_) | StoreError::Forbidden(_)) => {
                        return Ok(blocked("scope_denied"));
                    }
                    Err(error) => return Err(error),
                };
                let actual = scope(&mut tx, writer.person, session).await?;
                if let Some(actual) = &actual {
                    receipt_project.clone_from(&actual.project_id);
                }
                let generation = if capture.duplicate {
                    None
                } else {
                    if let Some(chain) = chain.as_deref() {
                        consume_brief_stage(
                            &mut tx,
                            writer,
                            session,
                            chain,
                            receipt_project.as_deref(),
                            work.chat.as_ref(),
                        )
                        .await?;
                    }
                    callback_chain = chain;
                    actual.map(|row| row.run_generation)
                };
                let mut result = json!({
                    "result": if capture.duplicate { "duplicate" } else { "captured" },
                    "generation": generation, "event_id": capture.event_id,
                    "project_attachment": {"status": if attachment.by_repository { "attached_by_repository" }
                        else if attachment.project_id.is_some() { "attached" } else { "personal" }}
                });
                if session_absent {
                    result["session_absent"] = json!(true);
                }
                result
            }
            HookEvent::Close(close) => {
                let prior: Option<(String, Value, Option<String>)> = sqlx::query_as(
                    "SELECT digest, outcome, project_id FROM hook_receipts
                      WHERE person_id = $1 AND session_id = $2 AND close_id = $3",
                )
                .bind(writer.person)
                .bind(session)
                .bind(&close.close_id)
                .fetch_optional(&mut *tx)
                .await?;
                if let Some((digest, old, project)) = prior {
                    match require_project(&mut tx, writer.person, project.as_deref()).await {
                        Err(StoreError::Forbidden(_)) => {
                            return Ok(Applied {
                                blocked: Some("scope_denied"),
                                ..Applied::default()
                            });
                        }
                        other => other?,
                    }
                    if digest != entry.digest {
                        return Ok(blocked("identity_conflict"));
                    }
                    receipt_project = project;
                    json!({"result": "no_op", "generation": old["generation"]})
                } else {
                    receipt_project =
                        match resolve_incoming_project(&mut tx, writer.person, &work, false).await?
                        {
                            Ok(project) => project,
                            Err(reason) => {
                                return Ok(Applied {
                                    blocked: Some(reason),
                                    ..Applied::default()
                                });
                            }
                        };
                    let result = match apply_close(
                        &mut tx,
                        writer,
                        session_scope,
                        receipt_project.as_deref(),
                        &close,
                    )
                    .await
                    {
                        Ok(Some(result)) => result,
                        Ok(None) => return Ok(blocked("unresolved_close")),
                        Err(StoreError::Forbidden(_)) => {
                            return Ok(Applied {
                                blocked: Some("scope_denied"),
                                ..Applied::default()
                            });
                        }
                        Err(error) => return Err(error),
                    };
                    close_id = Some(close.close_id);
                    result
                }
            }
        };
        result["sequence"] = json!(entry.sequence);
        sqlx::query(
            "INSERT INTO hook_receipts (person_id,session_id,sequence,transport_id,digest,outcome,project_id,close_id,callback_chain)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        ).bind(writer.person).bind(session).bind(entry.sequence).bind(entry.transport_id)
            .bind(entry.digest).bind(&result).bind(receipt_project).bind(close_id)
            .bind(callback_chain).execute(&mut *tx).await?;
        sqlx::query("UPDATE hook_streams SET committed_through = $3 WHERE person_id = $1 AND session_id = $2")
            .bind(writer.person).bind(session).bind(entry.sequence).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(Applied {
            committed_through: Some(entry.sequence),
            outcome: Some(result),
            blocked: None,
        })
    }

    pub async fn ack_hook_events(
        &self,
        writer: Writer<'_>,
        proof: &str,
        session: &str,
        cursor: (i64, i64),
        work: &WorkContext,
    ) -> Result<i64> {
        let (epoch, through) = cursor;
        let mut tx = self.pool.begin().await?;
        let stream = locked_stream(&mut tx, writer, proof, session, epoch).await?;
        let actual = scope(&mut tx, writer.person, session).await?;
        check_scope(&mut tx, writer.person, actual.as_ref(), work, true).await?;
        if through < 0 || through > stream.committed_through {
            return Err(stream_conflict());
        }
        let through = stream.compacted_through.max(through);
        sqlx::query(
            "UPDATE hook_receipts SET outcome = outcome - 'event_id'
              WHERE person_id = $1 AND session_id = $2 AND sequence > $3 AND sequence <= $4",
        )
        .bind(writer.person)
        .bind(session)
        .bind(stream.compacted_through)
        .bind(through)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE hook_streams SET compacted_through = $3 WHERE person_id = $1 AND session_id = $2")
            .bind(writer.person).bind(session).bind(through).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(through)
    }

    pub async fn reconcile_legacy_capture(
        &self,
        writer: Writer<'_>,
        proof: &str,
        epoch: i64,
        input: ObservationInput,
    ) -> Result<bool> {
        let observation = cairn_core::capture::normalize_observation(&input)?;
        let mut tx = self.pool.begin().await?;
        locked_stream(&mut tx, writer, proof, &input.session_id, epoch).await?;
        let actual = scope(&mut tx, writer.person, &input.session_id).await?;
        check_scope(
            &mut tx,
            writer.person,
            actual.as_ref(),
            &input.context,
            true,
        )
        .await?;
        let known = known_capture(&mut tx, writer.person, &observation)
            .await
            .map_err(|err| match err {
                StoreError::Conflict(_) => {
                    StoreError::Conflict("legacy business identity conflict".into())
                }
                other => other,
            })?;
        tx.commit().await?;
        Ok(known)
    }

    pub async fn bind_hook_close(
        &self,
        writer: Writer<'_>,
        proof: &str,
        binding: CloseBinding<'_>,
    ) -> Result<Option<(i64, Option<String>)>> {
        let mut tx = self.pool.begin().await?;
        locked_stream(&mut tx, writer, proof, binding.session, binding.epoch).await?;
        let Some(actual) = scope(&mut tx, writer.person, binding.session).await? else {
            return Ok(None);
        };
        let project = check_scope(
            &mut tx,
            writer.person,
            Some(&actual),
            binding.context,
            false,
        )
        .await?;
        let generation = sqlx::query_scalar::<_, i64>(
            "SELECT (outcome->>'generation')::bigint FROM hook_receipts
              WHERE person_id = $1 AND session_id = $2 AND transport_id = $3
                AND digest = $4 AND callback_chain = $5
                AND project_id IS NOT DISTINCT FROM $6 AND outcome->>'result' = 'captured'",
        )
        .bind(writer.person)
        .bind(binding.session)
        .bind(binding.transport_id)
        .bind(binding.digest)
        .bind(binding.chain)
        .bind(project.as_deref())
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(generation
            .filter(|&generation| {
                generation < actual.run_generation
                    || (generation == actual.run_generation
                        && actual.close_provenance.as_deref() != Some("unknown"))
            })
            .map(|generation| (generation, project)))
    }
}

async fn apply_close(
    tx: &mut Transaction<'_, Postgres>,
    writer: Writer<'_>,
    session: Option<Scope>,
    project: Option<&str>,
    close: &Close,
) -> Result<Option<Value>> {
    if let (None, Some(chain), Some(observation)) = (
        close.generation,
        &close.callback_chain,
        &close.no_session_observation,
    ) {
        let proven: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM hook_brief_stages
              WHERE person_id = $1 AND COALESCE(transferred_device_id, device_id) = $2
               AND session_id = $3 AND callback_chain = $4 AND scope_key = $5 AND observation_id = $6)",
        ).bind(writer.person).bind(writer.device).bind(&close.session_id).bind(chain)
            .bind(stage_scope(project, close.chat.as_ref())).bind(observation)
            .fetch_one(&mut **tx).await?;
        return Ok(proven.then(|| json!({"result": "no_op", "generation": null})));
    }
    let (Some(session), Some(target)) = (session, close.generation) else {
        return Ok(None);
    };
    if target <= 0 || target > session.run_generation {
        return Ok(None);
    }
    if target == session.run_generation && session.project_id.as_deref() != project {
        return Err(denied());
    }
    if target < session.run_generation || session.close_provenance.as_deref() == Some("explicit") {
        return Ok(Some(json!({"result": "no_op", "generation": target})));
    }
    if (session.ended && session.close_provenance.as_deref() != Some("sweep"))
        || session.close_provenance.as_deref() == Some("unknown")
    {
        return Ok(None);
    }
    sqlx::query(
        "UPDATE sessions SET ended_at = COALESCE(ended_at, now()), close_provenance = 'explicit',
                 nudge_asked = COALESCE(run_nudge_asked, $3), nudge_saved = COALESCE(run_nudge_saved, $4),
                 run_nudge_asked = COALESCE(run_nudge_asked, $3), run_nudge_saved = COALESCE(run_nudge_saved, $4)
          WHERE person_id = $1 AND session_id = $2",
    ).bind(writer.person).bind(&close.session_id).bind(close.nudge_asked).bind(close.nudge_saved)
        .execute(&mut **tx).await?;
    if !session.ended {
        crate::usage::settle_errors(tx, Some((writer.person, &close.session_id))).await?;
        crate::jobs::enqueue_tx(
            tx,
            JobKind::Distill,
            &distill_key(writer.person, &close.session_id),
        )
        .await?;
    }
    Ok(Some(json!({"result": "closed", "generation": target})))
}

#[derive(sqlx::FromRow)]
struct BriefStage {
    brief_at: Option<String>,
    context: Value,
    recent_files: Vec<String>,
}

impl Store {
    pub async fn observe_hook_run(
        &self,
        writer: Writer<'_>,
        intent: (&str, &str),
        session: &str,
        work: &WorkContext,
        recent_files: Option<&[String]>,
    ) -> Result<Value> {
        let (proof, chain) = intent;
        let mut tx = self.pool.begin().await?;
        let installation = writer.lock(&mut tx).await?;
        if installation.hook_installation_epoch.is_some() {
            installation.verify(proof)?;
        }
        lock_hook_stream(&mut tx, writer.person, session).await?;
        let existing = scope(&mut tx, writer.person, session).await?;
        let project = check_scope(&mut tx, writer.person, existing.as_ref(), work, true).await?;
        let result = if let Some(existing) = existing {
            if let Some(files) = recent_files {
                update_brief(
                    &mut tx,
                    writer.person,
                    session,
                    work,
                    &clipped_recent_files(files),
                    None,
                )
                .await?;
            }
            json!({"generation": existing.run_generation})
        } else {
            let observation: String = sqlx::query_scalar(
                "INSERT INTO hook_brief_stages (person_id,device_id,session_id,callback_chain,scope_key,observation_id,brief_at,context,recent_files,expires_at)
                 VALUES ($1,$2,$3,$4,$5,$6,CASE WHEN $7 THEN clock_timestamp() END,$8,$9,
                         now() + make_interval(secs => $10))
                 ON CONFLICT (person_id,device_id,session_id,callback_chain,scope_key)
                 DO UPDATE SET brief_at = COALESCE(hook_brief_stages.brief_at, EXCLUDED.brief_at),
                     context = CASE WHEN $7 THEN EXCLUDED.context ELSE hook_brief_stages.context END,
                     recent_files = CASE WHEN $7 THEN EXCLUDED.recent_files ELSE hook_brief_stages.recent_files END,
                     expires_at = EXCLUDED.expires_at
                 RETURNING observation_id",
            ).bind(writer.person).bind(writer.device).bind(session).bind(chain)
                .bind(stage_scope(project.as_deref(), work.chat.as_ref())).bind(new_id("run"))
                .bind(recent_files.is_some()).bind(json!(redact_work_context(work)))
                .bind(clipped_recent_files(recent_files.unwrap_or_default())).bind(OBSERVATION_TTL_SECONDS as f64)
                .fetch_one(&mut *tx).await?;
            json!({"generation": null, "no_session_observation": observation})
        };
        tx.commit().await?;
        Ok(result)
    }
}

async fn consume_brief_stage(
    conn: &mut PgConnection,
    writer: Writer<'_>,
    session: &str,
    chain: &str,
    project: Option<&str>,
    chat: Option<&ChatContext>,
) -> Result<()> {
    // A stage follows its session to another device. Where two devices then hold one, the
    // earlier brief counts.
    let stage: Option<BriefStage> = sqlx::query_as(
        "WITH seen AS (
           DELETE FROM hook_brief_stages
            WHERE person_id = $1 AND COALESCE(transferred_device_id, device_id) = $2
              AND session_id = $3 AND callback_chain = $4 AND scope_key = $5
           RETURNING brief_at, context, recent_files
         )
         SELECT brief_at::text, context, recent_files FROM seen
          ORDER BY seen.brief_at LIMIT 1",
    )
    .bind(writer.person)
    .bind(writer.device)
    .bind(session)
    .bind(chain)
    .bind(stage_scope(project, chat))
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(stage) = stage
        && let Some(at) = stage.brief_at
    {
        let work = serde_json::from_value(stage.context).map_err(|_| denied())?;
        update_brief(
            conn,
            writer.person,
            session,
            &work,
            &stage.recent_files,
            Some(&at),
        )
        .await?;
    }
    Ok(())
}

async fn update_brief(
    conn: &mut PgConnection,
    person: &str,
    session: &str,
    work: &WorkContext,
    files: &[String],
    at: Option<&str>,
) -> Result<()> {
    upsert_session(
        &mut *conn,
        person,
        session,
        &redact_work_context(work),
        SessionTouch {
            project_id: None,
            recent_files: files,
            pending: false,
            device_id: None,
        },
    )
    .await?;
    sqlx::query(
        "UPDATE sessions SET rule_recall_after = COALESCE($3::text::timestamptz, clock_timestamp()) - interval '10 seconds'
          WHERE person_id = $1 AND session_id = $2 AND rule_recall_after IS NULL",
    ).bind(person).bind(session).bind(at).execute(conn).await?;
    Ok(())
}
