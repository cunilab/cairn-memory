use crate::hook_events::{Writer, lock_hook_stream, lock_legacy};
use crate::jobs::enqueue_tx;
use crate::memory::{
    ProjectResolution, SaveSource, context_project_on, insert_memory, resolve_project_on,
    save_in_tx,
};
use crate::usage::{RETRIEVAL_RETENTION_DAYS, SHOWN_RETENTION_DAYS};
use crate::{Result, Store, StoreError};
use cairn_core::capture::session::IDLE_SESSION_SECONDS;
use cairn_core::capture::{
    CaptureKind, CaptureResult, Observation, ObservationInput, WorkContext, normalize_observation,
};
use cairn_core::capture::{redact_sensitive_content, redact_work_context};
use cairn_core::id::{now_seconds, sha256_hex};
use cairn_core::memory::{Fields, Scope};
use cairn_core::process::distill::{distill, fit_fields, legacy_handoff};

const HANDOFF_CHAIN_ORIGIN: &str = "system";

/// A pointer when the active handoff was written by another session after this one started.
async fn replaced_handoff(
    tx: &mut sqlx::PgConnection,
    session_id: &str,
    started: Option<f64>,
    old_id: &str,
    created: f64,
    summary: &str,
) -> Result<Option<(String, String)>> {
    let Some(started) = started else {
        return Ok(None);
    };
    if created <= started {
        return Ok(None);
    }
    let writer: Option<String> =
        sqlx::query_scalar("SELECT session_id FROM memory_sessions WHERE memory_id = $1")
            .bind(old_id)
            .fetch_optional(&mut *tx)
            .await?;
    Ok(match writer {
        Some(writer) if writer != session_id => Some((old_id.to_owned(), handoff_task(summary))),
        _ => None,
    })
}

/// The task is the `Task:` segment of the summary, at most 100 characters.
fn handoff_task(summary: &str) -> String {
    let body = summary.strip_prefix("Task: ").unwrap_or(summary);
    let task = body
        .split(". ")
        .next()
        .unwrap_or(body)
        .trim()
        .trim_end_matches('.');
    let task = if task.is_empty() {
        summary.trim()
    } else {
        task
    };
    task.chars().take(100).collect()
}

fn point_at_replaced(new: &mut cairn_core::process::NewMemory, id: &str, task: &str) {
    if let Fields::Handoff(handoff) = &mut new.fields {
        handoff.replaced_handoff.id = id.to_owned();
        handoff.replaced_handoff.task = task.to_owned();
    }
    // The pointer is added after validation, so the lists may have to make room for it.
    fit_fields(&mut new.fields);
    let line = format!("Another session also left a handoff: {task} ({id})");
    new.detail = Some(match new.detail.take().filter(|text| !text.is_empty()) {
        Some(existing) => format!("{existing}\n{line}"),
        None => line,
    });
    new.identity_hash = cairn_core::memory::identity::identity_hash(
        new.kind,
        &new.title,
        &new.summary,
        &new.fields.to_json(),
    );
}
use cairn_core::process::jobs::{JOB_DONE_RETENTION_SECONDS, JobKind, distill_key};
use cairn_core::process::{Origin, prepare_save};
use sqlx::{Acquire, PgConnection, PgExecutor, Postgres, Row, Transaction};

pub(crate) const RECENT_FILES_MAX: usize = 20;
pub(crate) const RECENT_FILE_MAX_BYTES: usize = 512;

/// What `distill_session` wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DistillReport {
    pub notes: usize,
    /// Notes that could not be saved as they are. The rest of the session is saved without them.
    pub skipped: usize,
    pub handoff: bool,
    /// The new handoff is thin and an older one in the chain has files or open questions, so the
    /// brief keeps that older one.
    pub handoff_kept: bool,
}

/// What one sweep did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SweepReport {
    pub sessions_closed: u64,
    pub memories_deleted: u64,
    pub observations_deleted: u64,
    pub jobs_deleted: u64,
}

impl Store {
    /// Stores one redacted observation. The same event id with the same content, or the same
    /// content in the session under another event id, is a duplicate; an event id with other
    /// content is a 409.
    pub async fn capture(&self, person_id: &str, input: ObservationInput) -> Result<CaptureResult> {
        self.capture_from(person_id, input, None).await
    }

    /// `capture`, remembering the device that sent it (a distilled session names it).
    pub async fn capture_from(
        &self,
        person_id: &str,
        input: ObservationInput,
        device_id: Option<&str>,
    ) -> Result<CaptureResult> {
        let mut tx = self.pool.begin().await?;
        lock_legacy(
            &mut tx,
            person_id,
            &input.session_id,
            device_id.map(|id| (id, None)),
        )
        .await?;
        let (result, _) = capture_in_tx(&mut tx, person_id, device_id, input).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn capture_legacy(
        &self,
        writer: Writer<'_>,
        input: ObservationInput,
        health: Option<(i32, Option<&str>, Option<i64>)>,
    ) -> Result<(CaptureResult, ProjectResolution)> {
        let mut tx = self.pool.begin().await?;
        lock_legacy(
            &mut tx,
            writer.person,
            &input.session_id,
            Some((writer.device, Some(writer.token))),
        )
        .await?;
        if let Some((depth, class, at)) = health {
            crate::device::record_hook_health_on(
                &mut *tx,
                writer.person,
                writer.device,
                class,
                at,
                depth,
            )
            .await?;
        }
        let result = capture_in_tx(&mut tx, writer.person, Some(writer.device), input).await?;
        tx.commit().await?;
        Ok(result)
    }

    /// Opens (or touches) the session a brief was served to and keeps the repo-relative files
    /// the hook saw, redacted, at most 20, for step 5's ranking. Nothing is pending.
    pub async fn record_session_files(
        &self,
        person_id: &str,
        session_id: &str,
        work: &WorkContext,
        recent_files: &[String],
        project_id: Option<&str>,
    ) -> Result<()> {
        if session_id.trim().is_empty() {
            return Err(StoreError::Validation(
                "session_id must not be empty".into(),
            ));
        }
        let files = clipped_recent_files(recent_files);
        let mut tx = self.pool.begin().await?;
        lock_hook_stream(&mut tx, person_id, session_id).await?;
        upsert_session(
            &mut *tx,
            person_id,
            session_id,
            &redact_work_context(work),
            SessionTouch {
                project_id,
                recent_files: &files,
                pending: false,
                device_id: None,
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Ends a session and queues its distill job. False when there is nothing to distill.
    pub async fn end_session(&self, person_id: &str, session_id: &str) -> Result<bool> {
        self.end_legacy(person_id, None, session_id, None, None)
            .await
    }

    pub async fn end_session_with_nudge(
        &self,
        person_id: &str,
        session_id: &str,
        asked: Option<bool>,
        saved: Option<bool>,
    ) -> Result<bool> {
        self.end_legacy(person_id, None, session_id, asked, saved)
            .await
    }

    pub async fn end_legacy(
        &self,
        person_id: &str,
        device: Option<(&str, &str)>,
        session_id: &str,
        asked: Option<bool>,
        saved: Option<bool>,
    ) -> Result<bool> {
        let mut tx = self.pool.begin().await?;
        lock_legacy(
            &mut tx,
            person_id,
            session_id,
            device.map(|(id, token)| (id, Some(token))),
        )
        .await?;
        let queued = queue_distill(&mut tx, person_id, session_id, true, asked, saved).await?;
        tx.commit().await?;
        Ok(queued)
    }

    /// Queues a distill job and keeps the session open.
    pub async fn checkpoint_session(&self, person_id: &str, session_id: &str) -> Result<bool> {
        let mut tx = self.pool.begin().await?;
        lock_hook_stream(&mut tx, person_id, session_id).await?;
        let queued = queue_distill(&mut tx, person_id, session_id, false, None, None).await?;
        tx.commit().await?;
        Ok(queued)
    }

    /// What a session did, for 0.2.0. Afterwards it isn't waiting any more, unless it went on meanwhile.
    pub async fn take_session(
        &self,
        person_id: &str,
        session_id: &str,
    ) -> Result<Vec<Observation>> {
        let began: f64 = sqlx::query_scalar("SELECT EXTRACT(EPOCH FROM clock_timestamp())::float8")
            .fetch_one(&self.pool)
            .await?;
        let events = self.session_observations(person_id, session_id).await?;
        sqlx::query(
            "UPDATE sessions SET pending_since = NULL WHERE person_id = $1 AND session_id = $2
                AND NOT EXISTS (SELECT 1 FROM observations o WHERE o.person_id = $1 AND o.session_id = $2
                                   AND o.captured_at > to_timestamp($3))",
        )
        .bind(person_id)
        .bind(session_id)
        .bind(began)
        .execute(&self.pool)
        .await?;
        Ok(events)
    }

    pub async fn session_observations(
        &self,
        person_id: &str,
        session_id: &str,
    ) -> Result<Vec<Observation>> {
        let rows = sqlx::query(
            "SELECT event_id, session_id, role, source, kind, ok, content, content_hash, context,
                    EXTRACT(EPOCH FROM captured_at)::bigint AS captured_at,
                    EXTRACT(EPOCH FROM expires_at)::bigint AS expires_at
               FROM observations
              WHERE person_id = $1 AND session_id = $2 AND expires_at > now()
              ORDER BY observation_order NULLS FIRST, observations.captured_at, event_id",
        )
        .bind(person_id)
        .bind(session_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(Observation {
                    event_id: r.try_get("event_id")?,
                    session_id: r.try_get("session_id")?,
                    role: r.try_get("role")?,
                    source: r.try_get("source")?,
                    kind: r
                        .try_get::<String, _>("kind")?
                        .parse()
                        .map_err(StoreError::Validation)?,
                    ok: r.try_get("ok")?,
                    content: r.try_get("content")?,
                    content_hash: r.try_get("content_hash")?,
                    context: serde_json::from_value(r.try_get("context")?).unwrap_or_default(),
                    captured_at: r.try_get("captured_at")?,
                    expires_at: r.try_get("expires_at")?,
                })
            })
            .collect()
    }

    /// The `distill` job body: typed notes become memories, and the checkout's handoff is a new
    /// row linked to the previous one. A session with no retained observation is an error whose
    /// text `is_empty_session` recognises.
    pub async fn distill_session(
        &self,
        person_id: &str,
        session_id: &str,
    ) -> Result<DistillReport> {
        let started: f64 =
            sqlx::query_scalar("SELECT EXTRACT(EPOCH FROM clock_timestamp())::float8")
                .fetch_one(&self.pool)
                .await?;
        let observations = self.session_observations(person_id, session_id).await?;
        let Some(last) = observations.last() else {
            return Err(StoreError::Validation(format!(
                "session has no retained observations: {session_id}"
            )));
        };
        let mut tx = self.pool.begin().await?;
        let (session_project, session_device, session_context, session_ended, session_started): (
            Option<String>,
            Option<String>,
            serde_json::Value,
            bool,
            Option<f64>,
        ) = sqlx::query_as(
            "SELECT context->>'capture_project_id', device_id, context, ended_at IS NOT NULL, EXTRACT(EPOCH FROM started_at)::float8 FROM sessions WHERE person_id = $1 AND session_id = $2",
        )
        .bind(person_id)
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or_default();
        if let Some(project_id) = &session_project {
            crate::project::lock_active_project(&mut tx, project_id).await?;
        }
        let automated = session_context
            .get("origin")
            .and_then(|value| value.as_str())
            == Some("automation");
        let device = session_device.as_deref();
        // The checkout only; each note adds the files it is about.
        let work = WorkContext {
            project_id: session_project.clone(),
            chat: last.context.chat.clone(),
            repository: last.context.repository.clone(),
            branch: last.context.branch.clone(),
            worktree: last.context.worktree.clone(),
            commit: last.context.commit.clone(),
            ..WorkContext::default()
        };
        let output = distill(&observations);
        let mut report = DistillReport::default();
        let mut written: Vec<String> = Vec::new();
        let note_scope = if session_project.is_some() {
            Scope::Project
        } else {
            Scope::Personal
        };
        let note_count = output.notes.len();
        let mut notes_created = 0;
        let mut notes_deduplicated = 0;
        let mut notes_forgotten = 0;
        for mut note in output.notes {
            note.input.scope = Some(note_scope);
            let note_work = WorkContext {
                files: note.files,
                ..work.clone()
            };
            match save_in_tx(
                &mut tx,
                person_id,
                note.input,
                &note_work,
                &SaveSource::System,
                device,
                session_project.as_deref(),
                None,
                automated,
            )
            .await
            {
                Ok(saved) => {
                    report.notes += 1;
                    if saved.deduplicated {
                        notes_deduplicated += 1;
                    } else {
                        notes_created += 1;
                        crate::provenance::record_output(
                            &mut tx,
                            person_id,
                            session_id,
                            &saved.id,
                            "distilled",
                        )
                        .await?;
                    }
                    written.push(saved.id);
                }
                // A note the person forgot stays forgotten.
                Err(StoreError::Conflict(_)) => notes_forgotten += 1,
                // Refused before anything was written, and a retry would refuse it again.
                Err(StoreError::Validation(error)) => {
                    eprintln!("cairn: skipped a distilled note: {error}");
                    report.skipped += 1;
                }
                Err(error) => return Err(error),
            }
        }
        // Session digests are not written. The column stays false once the session has ended.
        let digest_written = session_ended.then_some(false);
        let mut handoff_written = None;
        let mut kept_id = None;
        let mut handoff_outcome_val = None;
        let had_handoff = output.handoff.is_some();
        // An automated session keeps its notes and leaves the checkout's handoff alone.
        if let Some(handoff) = output.handoff.filter(|_| session_ended && !automated) {
            let now = now_seconds();
            let prepare =
                |input| prepare_save(input, &work, session_project.is_some(), Origin::System, now);
            let mut new = prepare(handoff)?;
            let mut identity = legacy_handoff(&observations).map(prepare).transpose()?;
            // Each handoff is its own row. The previous one of this checkout (same person, repo,
            // branch, worktree and project) is superseded and linked newer → older.
            let previous = sqlx::query(
                "SELECT memory_id, status, fields, summary, identity_hash, EXTRACT(EPOCH FROM created_at)::float8 AS created_at FROM memories
                  WHERE owner_id = $1 AND kind = 'handoff'
                    AND repo IS NOT DISTINCT FROM $2 AND repo_branch IS NOT DISTINCT FROM $3
                    AND repo_worktree IS NOT DISTINCT FROM $4
                    AND ($6::text IS NOT NULL OR project_id IS NOT DISTINCT FROM $5)
                    AND chat_id_hash IS NOT DISTINCT FROM $6
                  ORDER BY created_at DESC, memory_id DESC LIMIT 1 FOR UPDATE",
            )
            .bind(person_id)
            .bind(&new.context.repo)
            .bind(&new.context.branch)
            .bind(&new.context.worktree)
            .bind(session_project.as_deref())
            .bind(new.chat_id_hash.as_ref().map(|hash| hash.as_str()))
            .fetch_optional(&mut *tx)
            .await?;
            let kept = match &previous {
                Some(row) => {
                    let fields: serde_json::Value = row.try_get("fields")?;
                    row.try_get::<String, _>("status")?.as_str() == "active"
                        && (json_list_nonempty(&fields, "files")
                            || json_list_nonempty(&fields, "open_questions"))
                        && handoff_is_thin(&new.fields)
                }
                None => false,
            };
            if let Some(row) = &previous {
                let old_id: String = row.try_get("memory_id")?;
                let old_hash: String = row.try_get("identity_hash")?;
                // A pointer changes the identity, so the same handoff must dedupe instead.
                let exact_hash = identity
                    .as_ref()
                    .map_or(&new.identity_hash, |memory| &memory.identity_hash);
                if old_hash != *exact_hash {
                    let created: f64 = row.try_get("created_at")?;
                    let summary: String = row.try_get("summary")?;
                    if let Some((id, task)) = replaced_handoff(
                        &mut tx,
                        session_id,
                        session_started,
                        &old_id,
                        created,
                        &summary,
                    )
                    .await?
                    {
                        point_at_replaced(&mut new, &id, &task);
                        if let Some(identity) = &mut identity {
                            point_at_replaced(identity, &id, &task);
                        }
                    }
                }
            }
            if let Some(identity) = identity {
                new.identity_hash = identity.identity_hash;
            }
            match insert_memory(
                &mut tx,
                person_id,
                session_project.as_deref(),
                &new,
                None,
                device,
                false,
                None,
                false,
            )
            .await
            {
                Ok(saved) => {
                    if !saved.deduplicated {
                        crate::provenance::record_output(
                            &mut tx,
                            person_id,
                            session_id,
                            &saved.id,
                            "distilled",
                        )
                        .await?;
                        if let Some(row) = &previous {
                            let old: String = row.try_get("memory_id")?;
                            if old != saved.id {
                                sqlx::query(&format!(
                                    "INSERT INTO links (source_id, target_id, relation, origin)
                                     VALUES ($1, $2, 'supersedes', '{HANDOFF_CHAIN_ORIGIN}')
                                     ON CONFLICT (source_id, target_id, relation) DO NOTHING"
                                ))
                                .bind(&saved.id)
                                .bind(&old)
                                .execute(&mut *tx)
                                .await?;
                                sqlx::query(
                                    "UPDATE memories SET status = 'superseded', stale_cause = NULL,
                                            status_changed_at = now(), updated_at = now()
                                      WHERE memory_id = $1 AND status = 'active'",
                                )
                                .bind(&old)
                                .execute(&mut *tx)
                                .await?;
                            }
                        }
                        report.handoff = true;
                        handoff_written = Some(saved.id);
                        handoff_outcome_val = Some("written");
                    } else {
                        handoff_outcome_val = Some("kept");
                    }
                    if kept && !saved.deduplicated {
                        report.handoff_kept = true;
                        kept_id = previous.as_ref().map(|row| row.get("memory_id"));
                    }
                    Ok(())
                }
                // The same content was forgotten; it stays forgotten.
                Err(StoreError::Conflict(_)) => {
                    handoff_outcome_val = Some("none");
                    Ok(())
                }
                Err(error) => Err(error),
            }?;
        }
        let handoff_outcome: Option<&str> = if session_ended {
            if automated {
                Some("skipped")
            } else if !had_handoff {
                Some("none")
            } else {
                handoff_outcome_val.or(Some("none"))
            }
        } else {
            None
        };
        let mut changed_files = Vec::new();
        let mut outside_count = 0;
        for o in &observations {
            if o.kind == CaptureKind::Edit {
                for f in &o.context.files {
                    let trimmed = f.trim();
                    if !trimmed.is_empty() && !changed_files.iter().any(|c| c == trimmed) {
                        changed_files.push(trimmed.to_owned());
                    }
                }
                if o.context.outside_files > outside_count {
                    outside_count = o.context.outside_files;
                }
            }
        }
        let files_changed = (changed_files.len() + outside_count as usize) as i32;
        let why_none: Option<Vec<String>> = if notes_created == 0 {
            let mut reasons: Vec<String> = output.why_none.iter().map(|&s| s.to_owned()).collect();
            if note_count > 0 && notes_deduplicated == note_count {
                reasons.push("all_duplicates".to_owned());
            }
            if note_count > 0 && notes_forgotten == note_count {
                reasons.push("all_forgotten".to_owned());
            }
            if note_count > 0 && report.skipped == note_count {
                reasons.push("all_skipped".to_owned());
            }
            if automated && !reasons.iter().any(|r| r == "automated") {
                reasons.push("automated".to_owned());
            }
            (!reasons.is_empty()).then_some(reasons)
        } else {
            None
        };
        sqlx::query(
            "UPDATE sessions
                SET distilled_at = now(),
                    files_changed = $3,
                    notes_written = COALESCE(notes_written, 0) + $4,
                    digest_written = CASE WHEN $5 THEN $6 ELSE digest_written END,
                    handoff_outcome = CASE WHEN $5 THEN $7 ELSE handoff_outcome END,
                    why_none = CASE WHEN COALESCE(notes_written, 0) + $4 > 0 THEN NULL ELSE $8 END
              WHERE person_id = $1 AND session_id = $2",
        )
        .bind(person_id)
        .bind(session_id)
        .bind(files_changed)
        .bind(notes_created)
        .bind(session_ended)
        .bind(digest_written)
        .bind(handoff_outcome)
        .bind(why_none.as_deref())
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE sessions SET pending_since = NULL WHERE person_id = $1 AND session_id = $2
                AND NOT EXISTS (SELECT 1 FROM observations o WHERE o.person_id = $1 AND o.session_id = $2
                                   AND o.captured_at > to_timestamp($3))",
        )
        .bind(person_id)
        .bind(session_id)
        .bind(started)
        .execute(&mut *tx)
        .await?;
        if report.handoff || report.notes > 0 || report.handoff_kept {
            let recorded = handoff_written.clone().or(kept_id);
            let ids: Vec<&String> = recorded.iter().chain(&written).collect();
            crate::account::audit_tx(
                &mut tx,
                person_id,
                None,
                "session_distilled",
                recorded.as_deref().or(written.first().map(String::as_str)),
                serde_json::json!({
                    "handoff_id": recorded,
                    "handoff_kept": report.handoff_kept,
                    "branch": work.branch,
                    "notes": report.notes,
                    "skipped": report.skipped,
                    "device_id": session_device,
                    "ids": ids,
                    "automated": automated,
                }),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(report)
    }

    /// Housekeeping, safe to run often: closes idle sessions with pending captures (queueing their
    /// distill), and deletes expired observations, old done jobs and old retrieval-log rows.
    /// Memories are never deleted.
    pub async fn sweep(&self) -> Result<SweepReport> {
        let mut report = SweepReport::default();
        let mut tx = self.pool.begin().await?;
        // Lock idle candidates without waiting on active writers, then recheck idleness in a
        // fresh statement so an observation committed before the lock is acquired is visible.
        let candidates: Vec<(String, String)> = sqlx::query_as(&format!(
            "SELECT s.person_id, s.session_id
               FROM sessions s
              WHERE s.ended_at IS NULL
                AND EXISTS (SELECT 1 FROM observations o
                             WHERE o.person_id = s.person_id AND o.session_id = s.session_id
                               AND o.captured_at > now() - interval '48 hours')
                AND (SELECT max(o.captured_at) FROM observations o
                      WHERE o.person_id = s.person_id AND o.session_id = s.session_id)
                    < now() - make_interval(secs => {IDLE_SESSION_SECONDS})
              ORDER BY s.person_id, s.session_id
              FOR NO KEY UPDATE OF s SKIP LOCKED"
        ))
        .fetch_all(&mut *tx)
        .await?;
        let idle = if candidates.is_empty() {
            Vec::new()
        } else {
            let (persons, sessions): (Vec<&str>, Vec<&str>) = candidates
                .iter()
                .map(|(person, session)| (person.as_str(), session.as_str()))
                .unzip();
            sqlx::query(&format!(
                "UPDATE sessions s SET ended_at = now(), close_provenance = 'sweep'
                   FROM unnest($1::text[], $2::text[]) AS c(person_id, session_id)
                  WHERE s.person_id = c.person_id AND s.session_id = c.session_id
                    AND s.ended_at IS NULL
                    AND EXISTS (SELECT 1 FROM observations o
                                 WHERE o.person_id = s.person_id AND o.session_id = s.session_id
                                   AND o.captured_at > now() - interval '48 hours')
                    AND (SELECT max(o.captured_at) FROM observations o
                          WHERE o.person_id = s.person_id AND o.session_id = s.session_id)
                        < now() - make_interval(secs => {IDLE_SESSION_SECONDS})
                  RETURNING s.person_id, s.session_id"
            ))
            .bind(persons)
            .bind(sessions)
            .fetch_all(&mut *tx)
            .await?
        };
        for row in &idle {
            let person: String = row.try_get("person_id")?;
            let session: String = row.try_get("session_id")?;
            crate::usage::settle_errors(&mut tx, Some((&person, &session))).await?;
            let key = distill_key(&person, &session);
            enqueue_tx(&mut tx, JobKind::Distill, &key).await?;
        }
        report.sessions_closed = idle.len() as u64;
        report.observations_deleted =
            sqlx::query("DELETE FROM observations WHERE expires_at < now()")
                .execute(&mut *tx)
                .await?
                .rows_affected();
        // Distilled sessions keep their raw captures for a week.
        report.observations_deleted += sqlx::query(
            "DELETE FROM observations o USING sessions s
              WHERE o.person_id = s.person_id AND o.session_id = s.session_id
                AND s.pending_since IS NULL AND s.ended_at < now() - interval '7 days'",
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        sqlx::query("DELETE FROM hook_brief_stages WHERE expires_at < now()")
            .execute(&mut *tx)
            .await?;
        report.jobs_deleted = sqlx::query(&format!(
            "DELETE FROM jobs WHERE status = 'done' AND finished_at < now() - make_interval(secs => {JOB_DONE_RETENTION_SECONDS})"
        ))
        .execute(&mut *tx)
        .await?
        .rows_affected();
        sqlx::query(&format!(
            "DELETE FROM retrieval_log WHERE bucket < now() - interval '{RETRIEVAL_RETENTION_DAYS} days'"
        ))
        .execute(&mut *tx)
        .await?;
        crate::usage::settle_errors(&mut tx, None).await?;
        for ledger in ["session_shown", "session_skill_shown"] {
            sqlx::query(&format!(
                "DELETE FROM {ledger} WHERE shown_at < now() - interval '{SHOWN_RETENTION_DAYS} days'"
            ))
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("DELETE FROM lookup_log WHERE at < now() - interval '14 days'")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        // A failed retry must not stop the reconcile pass.
        let retried = self.retry_quarantined().await;
        self.reconcile_promoted().await?;
        retried?;
        Ok(report)
    }
}

async fn queue_distill(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
    session_id: &str,
    end: bool,
    asked: Option<bool>,
    saved: Option<bool>,
) -> Result<bool> {
    let res: Option<(bool, bool)> = sqlx::query_as(
            "WITH prev AS (
                 SELECT person_id, session_id, ended_at, pending_since, close_provenance
                   FROM sessions
                  WHERE person_id = $1 AND session_id = $2
                    FOR UPDATE
             )
             UPDATE sessions s
                SET ended_at = CASE WHEN $3 AND prev.ended_at IS NULL THEN now() ELSE s.ended_at END,
                    nudge_asked = COALESCE($4, s.nudge_asked), nudge_saved = COALESCE($5, s.nudge_saved),
                    run_nudge_asked = COALESCE($4, s.run_nudge_asked),
                    run_nudge_saved = COALESCE($5, s.run_nudge_saved),
                    close_provenance = CASE WHEN $3 AND (prev.ended_at IS NULL OR prev.close_provenance = 'sweep') THEN 'explicit'
                                            ELSE s.close_provenance END
               FROM prev
              WHERE s.person_id = prev.person_id AND s.session_id = prev.session_id
             RETURNING prev.pending_since IS NOT NULL AS pending,
                       prev.ended_at IS NULL AS was_open",
        )
        .bind(person_id)
        .bind(session_id)
        .bind(end)
        .bind(asked)
        .bind(saved)
        .fetch_optional(&mut **tx)
        .await?;
    let queued = match res {
        Some((pending, was_open)) => {
            let should_queue = if end { was_open } else { pending };
            if should_queue {
                enqueue_tx(tx, JobKind::Distill, &distill_key(person_id, session_id)).await?;
                true
            } else {
                false
            }
        }
        None => false,
    };
    if end {
        crate::usage::settle_errors(tx, Some((person_id, session_id))).await?;
    }
    Ok(queued)
}

pub(crate) fn clipped_recent_files(recent_files: &[String]) -> Vec<String> {
    recent_files
        .iter()
        .take(RECENT_FILES_MAX)
        .map(|file| clip(&redact_sensitive_content(file), RECENT_FILE_MAX_BYTES))
        .collect()
}

fn observation_hash(observation: &Observation) -> String {
    if observation.kind == CaptureKind::Command {
        sha256_hex(&[
            &observation.content_hash,
            &observation.event_id,
            match observation.ok {
                Some(true) => "ok",
                Some(false) => "failed",
                None => "unknown",
            },
        ])
    } else {
        observation.content_hash.clone()
    }
}

pub(crate) async fn known_capture(
    conn: &mut PgConnection,
    person_id: &str,
    observation: &Observation,
) -> Result<bool> {
    let hash = observation_hash(observation);
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT event_id, content_hash FROM observations
          WHERE person_id = $1
            AND (event_id = $2 OR (session_id = $3 AND content_hash = $4))
          FOR KEY SHARE",
    )
    .bind(person_id)
    .bind(&observation.event_id)
    .bind(&observation.session_id)
    .bind(&hash)
    .fetch_all(conn)
    .await?;
    if let Some((_, stored)) = rows.iter().find(|(id, _)| *id == observation.event_id) {
        // A queued event sent by 0.1.8 can refer to a row with the previous hash.
        replay(
            stored == &hash || *stored == observation.content_hash,
            &observation.event_id,
        )?;
    }
    Ok(!rows.is_empty())
}

pub(crate) async fn capture_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
    device_id: Option<&str>,
    input: ObservationInput,
) -> Result<(CaptureResult, ProjectResolution)> {
    let mut observation = normalize_observation(&input)?;
    let result = |duplicate| CaptureResult {
        accepted: true,
        duplicate,
        event_id: input.event_id.clone(),
    };
    if known_capture(tx, person_id, &observation).await? {
        let resolution = resolve_project_on(&mut **tx, person_id, &observation.context).await?;
        return Ok((result(true), resolution));
    }
    let mut effects = tx.begin().await?;
    // Git context inherited for the report must never grant a project attachment.
    let resolution =
        context_project_on(&mut effects, person_id, &observation.context, device_id).await?;
    let bare = WorkContext {
        project_id: None,
        ..observation.context.clone()
    } == WorkContext::default();
    if bare {
        let context: Option<serde_json::Value> = sqlx::query_scalar(
            "SELECT context FROM sessions WHERE person_id = $1 AND session_id = $2",
        )
        .bind(person_id)
        .bind(&observation.session_id)
        .fetch_optional(&mut *effects)
        .await?;
        if let Some(inherited) = context.and_then(|value| serde_json::from_value(value).ok()) {
            observation.context = WorkContext {
                project_id: observation.context.project_id.clone(),
                ..inherited
            };
        }
    }
    upsert_session(
        &mut *effects,
        person_id,
        &observation.session_id,
        &observation.context,
        SessionTouch {
            project_id: resolution.project_id.as_deref(),
            recent_files: &[],
            pending: true,
            device_id,
        },
    )
    .await?;
    let hash = observation_hash(&observation);
    let done = sqlx::query(
            // The capture time is `clock_timestamp()`, not the request's whole second: distillation reads the
            // order of a fast session (a failure, an edit, a pass) and event ids do not sort by time. The
            // expiry keeps the same distance from it.
            "INSERT INTO observations (person_id, event_id, session_id, role, source, kind, ok, content, content_hash, context, captured_at, expires_at)
             SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10, t.now, t.now + make_interval(secs => $11)
               FROM (SELECT clock_timestamp() AS now) t
             ON CONFLICT DO NOTHING",
        )
        .bind(person_id)
        .bind(&observation.event_id)
        .bind(&observation.session_id)
        .bind(&observation.role)
        .bind(&observation.source)
        .bind(observation.kind.as_str())
        .bind(observation.ok)
        .bind(&observation.content)
        .bind(hash)
        .bind(serde_json::to_value(&observation.context).unwrap_or_default())
        .bind((observation.expires_at - observation.captured_at) as f64)
        .execute(&mut *effects)
        .await?;
    if done.rows_affected() == 1 {
        effects.commit().await?;
        return Ok((result(false), resolution));
    }
    effects.rollback().await?;
    if !known_capture(tx, person_id, &observation).await? {
        return Err(StoreError::Conflict(
            "capture outcome changed during apply".into(),
        ));
    }
    let resolution = resolve_project_on(&mut **tx, person_id, &input.context).await?;
    Ok((result(true), resolution))
}

fn json_list_nonempty(fields: &serde_json::Value, key: &str) -> bool {
    fields
        .get(key)
        .and_then(serde_json::Value::as_array)
        .is_some_and(|items| !items.is_empty())
}

fn handoff_is_thin(fields: &Fields) -> bool {
    match fields {
        Fields::Handoff(handoff) => handoff.files.is_empty() && handoff.open_questions.is_empty(),
        _ => false,
    }
}

fn replay(same: bool, event_id: &str) -> Result<()> {
    if same {
        Ok(())
    } else {
        Err(StoreError::Conflict(format!(
            "event id already used with different content: {event_id}"
        )))
    }
}

/// What a write to a session carries besides its git state.
pub(crate) struct SessionTouch<'a> {
    pub project_id: Option<&'a str>,
    pub recent_files: &'a [String],
    /// A capture (not a brief) leaves distillation pending.
    pub pending: bool,
    pub device_id: Option<&'a str>,
}

pub(crate) async fn upsert_session<'e>(
    executor: impl PgExecutor<'e>,
    person_id: &str,
    session_id: &str,
    work: &WorkContext,
    touch: SessionTouch<'_>,
) -> Result<()> {
    let SessionTouch {
        project_id,
        recent_files,
        pending,
        device_id,
    } = touch;
    // Git state, recent files and an automation origin are kept on the session; a later write
    // merges over the keys it carries and NULL means "nothing new to remember".
    let has_git = work.repository.is_some()
        || work.branch.is_some()
        || work.worktree.is_some()
        || work.commit.is_some();
    let mut context = serde_json::Map::new();
    if has_git {
        context.insert("repository".into(), work.repository.clone().into());
        context.insert("branch".into(), work.branch.clone().into());
        context.insert("worktree".into(), work.worktree.clone().into());
        context.insert("commit".into(), work.commit.clone().into());
    }
    if !recent_files.is_empty() {
        context.insert("recent_files".into(), recent_files.into());
    }
    if let Some(origin) = work.origin.as_deref().filter(|origin| !origin.is_empty()) {
        context.insert("origin".into(), origin.into());
    }
    if let Some(chat) = &work.chat {
        context.insert("chat".into(), serde_json::json!(chat));
    }
    let context = (!context.is_empty()).then_some(serde_json::Value::Object(context));
    // A project is safe for distillation only if every accepted capture resolved to it. An
    // existing observation without this metadata predates tracking and is indeterminate.
    let done = sqlx::query(
        "INSERT INTO sessions (person_id, session_id, project_id, context, pending_since, device_id)
         VALUES ($1, $2, $3, COALESCE($4::jsonb, '{}'::jsonb) || CASE WHEN $5 THEN jsonb_build_object('capture_project_id', $3::text) ELSE '{}'::jsonb END,
                 CASE WHEN $5 THEN now() END, $6)
         ON CONFLICT (person_id, session_id) DO UPDATE
            SET project_id = CASE WHEN $5 THEN COALESCE(EXCLUDED.project_id, sessions.project_id)
                                  ELSE sessions.project_id END,
                device_id = COALESCE(EXCLUDED.device_id, sessions.device_id),
                context = sessions.context || COALESCE($4::jsonb, '{}'::jsonb) || CASE
                    WHEN sessions.context->>'origin' = 'automation' THEN '{\"origin\":\"automation\"}'::jsonb
                    ELSE '{}'::jsonb END || CASE
                    WHEN NOT $5 THEN '{}'::jsonb
                    WHEN sessions.context->>'capture_project_id' = $3::text OR (
                        NOT (sessions.context ? 'capture_project_id') AND NOT EXISTS (
                            SELECT 1 FROM observations WHERE person_id = $1 AND session_id = $2
                        )
                    ) THEN jsonb_build_object('capture_project_id', $3::text)
                    ELSE '{\"capture_project_id\":null}'::jsonb END,
                ended_at = CASE WHEN $5 THEN NULL ELSE sessions.ended_at END,
                run_generation = sessions.run_generation + ($5 AND sessions.ended_at IS NOT NULL)::int,
                close_provenance = CASE WHEN $5 AND sessions.ended_at IS NOT NULL THEN NULL
                                        ELSE sessions.close_provenance END,
                run_nudge_asked = CASE WHEN $5 AND sessions.ended_at IS NOT NULL THEN NULL
                                       ELSE sessions.run_nudge_asked END,
                run_nudge_saved = CASE WHEN $5 AND sessions.ended_at IS NOT NULL THEN NULL
                                       ELSE sessions.run_nudge_saved END,
                pending_since = CASE WHEN $5 THEN COALESCE(sessions.pending_since, now()) ELSE sessions.pending_since END
            WHERE sessions.context->'chat'->>'chat_id_hash' IS NOT DISTINCT FROM $4::jsonb->'chat'->>'chat_id_hash'
              AND sessions.context->'chat'->>'thread_id_hash' IS NOT DISTINCT FROM $4::jsonb->'chat'->>'thread_id_hash'",
    )
    .bind(person_id)
    .bind(session_id)
    .bind(project_id)
    .bind(context)
    .bind(pending)
    .bind(device_id)
    .execute(executor)
    .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::Conflict(
            "session already belongs to another chat or thread".into(),
        ));
    }
    Ok(())
}

pub(crate) fn clip(text: &str, max_bytes: usize) -> String {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
