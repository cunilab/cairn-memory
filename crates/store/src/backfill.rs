//! One-time backfill of the file and command entities that saves derive from evidence since
//! 0.1.12. Insert-only: it never updates or deletes a memory or an existing entity.

use crate::consolidate::{Probe, SAVE_DUPLICATE_MIN_LEXEMES, save_duplicate_of};
use crate::{Result, Store, StoreError};
use cairn_core::capture::WorkContext;
use cairn_core::memory::coaching::{legacy_save_hints, save_hints};
use cairn_core::memory::{Fields, Kind, Scope};
use cairn_core::process::entities::{ENTITY_CAP, derive_with_evidence};
use sqlx::Row;

/// `server_state` key: the last memory id scanned, or `done`.
const EVIDENCE_KEY: &str = "backfill_evidence_entities";
/// `server_state` key: `done` once the hidden agent notes were re-checked.
const RECHECK_KEY: &str = "recheck_hidden_agent_notes_v2";
const SCRIPT_RECHECK_KEY: &str = "recheck_script_coaching_candidates";
/// Memories scanned per call; each call is one short transaction.
pub const EVIDENCE_BATCH: i64 = 200;

impl Store {
    /// Scans the next `batch` active memories that carry evidence and inserts their evidence
    /// entities, within each memory's 32-entity cap. Returns how many it scanned; 0 means finished.
    /// The cursor row lock serialises servers sharing a database, and a rerun inserts nothing new.
    pub async fn backfill_evidence_entities(&self, batch: i64) -> Result<usize> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("INSERT INTO server_state (key, value) VALUES ($1, '') ON CONFLICT DO NOTHING")
            .bind(EVIDENCE_KEY)
            .execute(&mut *tx)
            .await?;
        let cursor: String =
            sqlx::query_scalar("SELECT value FROM server_state WHERE key = $1 FOR UPDATE")
                .bind(EVIDENCE_KEY)
                .fetch_one(&mut *tx)
                .await?;
        if cursor == "done" {
            return Ok(0);
        }
        let rows = sqlx::query(
            "SELECT m.memory_id, m.evidence, m.repo_worktree,
                    (SELECT count(*) FROM entities e WHERE e.memory_id = m.memory_id) AS have
               FROM memories m
              WHERE m.memory_id > $1 AND m.status = 'active' AND m.stale_cause IS NULL AND m.evidence <> '{}'
              ORDER BY m.memory_id LIMIT $2",
        )
        .bind(&cursor)
        .bind(batch)
        .fetch_all(&mut *tx)
        .await?;
        let mut last = cursor;
        for row in &rows {
            let id: String = row.try_get("memory_id")?;
            let evidence: Vec<String> = row.try_get("evidence")?;
            let have: i64 = row.try_get("have")?;
            let work = WorkContext {
                worktree: row.try_get("repo_worktree")?,
                ..WorkContext::default()
            };
            let room = ENTITY_CAP.saturating_sub(usize::try_from(have).unwrap_or(ENTITY_CAP));
            let (kinds, names): (Vec<&str>, Vec<String>) =
                derive_with_evidence(&[], &evidence, &work)
                    .into_iter()
                    .take(room)
                    .map(|e| (e.kind.as_str(), e.name))
                    .unzip();
            if !kinds.is_empty() {
                sqlx::query(
                    "INSERT INTO entities (memory_id, kind, name)
                     SELECT $1, k, n FROM unnest($2::text[], $3::text[]) AS t(k, n)
                     ON CONFLICT DO NOTHING",
                )
                .bind(&id)
                .bind(&kinds)
                .bind(&names)
                .execute(&mut *tx)
                .await?;
            }
            last = id;
        }
        let finished = rows.len() < usize::try_from(batch).unwrap_or(usize::MAX);
        sqlx::query("UPDATE server_state SET value = $2 WHERE key = $1")
            .bind(EVIDENCE_KEY)
            .bind(if finished { "done" } else { last.as_str() })
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(rows.len())
    }

    /// Runs once per database. Re-checks the agent notes that hints alone hid with the card-visible
    /// rule: a note with no hint left about its title, summary or a likely duplicate becomes
    /// `normal`. Personal chat saves always have a chat marker. Project chat saves before 0037
    /// cannot be distinguished from coding saves unless they predate chat support (0023).
    /// `None` means already done. The state row lock serializes concurrent starts.
    pub async fn recheck_hidden_agent_notes(&self) -> Result<Option<(usize, usize, usize)>> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("INSERT INTO server_state (key, value) VALUES ($1, '') ON CONFLICT DO NOTHING")
            .bind(RECHECK_KEY)
            .execute(&mut *tx)
            .await?;
        let state: String =
            sqlx::query_scalar("SELECT value FROM server_state WHERE key = $1 FOR UPDATE")
                .bind(RECHECK_KEY)
                .fetch_one(&mut *tx)
                .await?;
        if state == "done" {
            return Ok(None);
        }
        let rows = sqlx::query(
            "SELECT m.memory_id, m.owner_id, m.scope, m.project_id, m.kind, m.title, m.summary,
                    m.reason, m.fields, m.identity_hash, m.repo_branch,
                    CASE WHEN m.save_chat_kind = 'none'
                              AND (m.save_agent IS NULL OR m.save_agent = 'hermes') THEN NULL
                         WHEN m.save_chat_kind IS NOT NULL THEN m.save_chat_kind = 'none'
                         WHEN m.scope = 'personal' OR m.created_at < (
                             SELECT applied_at FROM schema_version WHERE version = '0023_hermes_chat')
                         THEN true END AS non_chat
               FROM memories m
              WHERE m.origin = 'agent' AND m.rank = 'candidate' AND m.status = 'active'
                AND m.stale_cause IS NULL AND m.scope <> 'global' AND m.chat_id_hash IS NULL
              ORDER BY m.memory_id FOR UPDATE OF m",
        )
        .fetch_all(&mut *tx)
        .await?;
        let (mut checked, mut promoted, mut ambiguous) = (0, 0, 0);
        for row in &rows {
            match row.try_get::<Option<bool>, _>("non_chat")? {
                Some(true) => checked += 1,
                Some(false) => continue,
                None => {
                    ambiguous += 1;
                    continue;
                }
            }
            let id: String = row.try_get("memory_id")?;
            let owner: String = row.try_get("owner_id")?;
            let project: Option<String> = row.try_get("project_id")?;
            let title: String = row.try_get("title")?;
            let summary: String = row.try_get("summary")?;
            let identity: String = row.try_get("identity_hash")?;
            let branch: Option<String> = row.try_get("repo_branch")?;
            let scope: Scope = row
                .try_get::<String, _>("scope")?
                .parse()
                .map_err(StoreError::Validation)?;
            let kind: Kind = row
                .try_get::<String, _>("kind")?
                .parse()
                .map_err(StoreError::Validation)?;
            let fields = Fields::parse(kind, Some(row.try_get("fields")?))?;
            let duplicate = save_duplicate_of(
                &mut tx,
                &owner,
                project.as_deref(),
                &Probe {
                    scope,
                    title: &title,
                    summary: &summary,
                    identity_hash: &identity,
                    excluded: vec![id.as_str()],
                    chat_id_hash: None,
                    branch: branch.as_deref(),
                },
            )
            .await?;
            let hints = legacy_save_hints(
                &title,
                &summary,
                &row.try_get::<String, _>("reason")?,
                &fields,
                duplicate
                    .as_ref()
                    .map(|(id, title)| (id.as_str(), title.as_str())),
            );
            if hints.iter().all(|hint| hint.gate.is_none()) {
                sqlx::query("UPDATE memories SET rank = 'normal' WHERE memory_id = $1 AND rank = 'candidate'")
                    .bind(&id)
                    .execute(&mut *tx)
                    .await?;
                promoted += 1;
            }
        }
        sqlx::query("UPDATE server_state SET value = 'done' WHERE key = $1")
            .bind(RECHECK_KEY)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some((checked, promoted, ambiguous)))
    }

    /// Re-check only rows whose stored text and scope rule out the other 0.1.19 candidate causes.
    /// Project group-chat saves had no row marker, and a historical duplicate can disappear.
    pub async fn recheck_script_coaching_candidates(
        &self,
    ) -> Result<Option<(usize, usize, usize)>> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("INSERT INTO server_state (key, value) VALUES ($1, '') ON CONFLICT DO NOTHING")
            .bind(SCRIPT_RECHECK_KEY)
            .execute(&mut *tx)
            .await?;
        let state: String =
            sqlx::query_scalar("SELECT value FROM server_state WHERE key = $1 FOR UPDATE")
                .bind(SCRIPT_RECHECK_KEY)
                .fetch_one(&mut *tx)
                .await?;
        if state == "done" {
            return Ok(None);
        }
        let rows = sqlx::query(
            "SELECT m.memory_id, m.kind, m.title, m.summary, m.reason, m.fields,
                    (m.save_chat_kind IS NOT DISTINCT FROM 'none'
                        AND (m.save_agent IS NULL OR m.save_agent = 'hermes')) AS ambiguous
               FROM memories m
              WHERE m.origin = 'agent' AND m.rank = 'candidate' AND m.status = 'active'
                AND m.stale_cause IS NULL AND m.scope = 'personal' AND m.chat_id_hash IS NULL
                AND m.updated_at = m.created_at
                AND cardinality(tsvector_to_array(to_tsvector('english', m.title || ' ' || m.summary))) < $1
                AND (m.save_chat_kind IS NULL OR m.save_chat_kind = 'none')
              ORDER BY m.memory_id FOR UPDATE OF m",
        )
        .bind(SAVE_DUPLICATE_MIN_LEXEMES)
        .fetch_all(&mut *tx)
        .await?;
        let (mut promoted, mut ambiguous) = (0, 0);
        for row in &rows {
            if row.try_get::<bool, _>("ambiguous")? {
                ambiguous += 1;
                continue;
            }
            let kind: Kind = row
                .try_get::<&str, _>("kind")?
                .parse()
                .map_err(StoreError::Validation)?;
            let fields = Fields::parse(kind, Some(row.try_get("fields")?))?;
            let title: &str = row.try_get("title")?;
            let summary: &str = row.try_get("summary")?;
            let reason: &str = row.try_get("reason")?;
            let old = legacy_save_hints(title, summary, reason, &fields, None);
            if !old.is_empty()
                && old.iter().all(|hint| hint.gate.is_some())
                && save_hints(title, summary, reason, &fields, None)
                    .iter()
                    .all(|hint| hint.gate.is_none())
            {
                sqlx::query("UPDATE memories SET rank = 'normal' WHERE memory_id = $1")
                    .bind(row.try_get::<&str, _>("memory_id")?)
                    .execute(&mut *tx)
                    .await?;
                promoted += 1;
            }
        }
        sqlx::query("UPDATE server_state SET value = 'done' WHERE key = $1")
            .bind(SCRIPT_RECHECK_KEY)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some((rows.len() - ambiguous, promoted, ambiguous)))
    }
}
