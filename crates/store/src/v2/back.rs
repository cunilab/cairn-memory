//! The way back to 0.1. It adds what 0.2.0 knows to the table of 0.1, in one transaction: either all of it is
//! there, or nothing changed. Old memories that nobody touched aren't written at all.

use super::moved::{BACK, LOCK, STATE, WHOLE};
use crate::{Result, Store, StoreError};
use cairn_core::v2::back::{self, Item};
use cairn_core::v2::{Reason, State};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};
use std::collections::HashSet;

/// What the way back did, for the person who asked for it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Back {
    /// Memories of 0.2.0 that 0.1 has now.
    pub new: usize,
    /// Older ones that have a newer answer.
    pub corrected: usize,
    pub forgotten: usize,
    /// Older ones that are in doubt, or not any more.
    pub other: usize,
    /// Accounts that were closed in 0.2.0 and are now closed in 0.1 too.
    pub accounts: usize,
    /// People that somebody removed from a project. 0.1 can't show that, and can't let them in again.
    pub removed: Vec<Removed>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Removed {
    pub person: String,
    pub project: String,
}

impl Store {
    /// Runs as the owner of the tables, while no server runs.
    pub async fn move_back(&self) -> Result<Back> {
        let mut tx = self.pool().begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(LOCK)
            .execute(&mut *tx)
            .await?;
        let there: bool = sqlx::query_scalar("SELECT to_regclass('item_origin') IS NOT NULL")
            .fetch_one(&mut *tx)
            .await?;
        let stands: Option<String> =
            sqlx::query_scalar("SELECT value FROM server_state WHERE key = $1")
                .bind(STATE)
                .fetch_optional(&mut *tx)
                .await?;
        // 0.2.0 never answered on this database, so 0.1 has everything.
        let Some(since) = stands
            .as_deref()
            .and_then(|it| it.strip_prefix("done "))
            .filter(|_| there)
        else {
            return Ok(Back::default());
        };
        let mut done = Back {
            new: add(&mut tx).await?,
            ..Back::default()
        };
        change(&mut tx, since, &mut done).await?;
        follow(&mut tx, since).await?;
        done.accounts = sqlx::query(
            "UPDATE accounts SET status = 'disabled' WHERE closed_at IS NOT NULL AND status <> 'disabled'",
        )
        .execute(&mut *tx)
        .await?
        .rows_affected() as usize;
        done.removed = sqlx::query_as::<_, (String, String)>(
            "SELECT a.email, p.name FROM project_removed r JOIN accounts a USING (person_id) JOIN projects p USING (project_id)
              WHERE r.back_at IS NULL AND a.status = 'active' ORDER BY 1, 2",
        )
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|(person, project)| Removed { person, project })
        .collect();
        complete(&mut tx).await?;
        // The next start of 0.2.0 takes over what 0.1 changes from now on.
        sqlx::query(
            "INSERT INTO server_state (key, value) VALUES ($1, clock_timestamp()::text)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind(BACK)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(done)
    }
}

/// A team is nothing that 0.1 knows, so each of its projects gets what the team knows.
const PLACES: &str = "
  CREATE TEMP TABLE places ON COMMIT DROP AS
  SELECT i.code, 'mem_v2_' || i.code || CASE WHEN t.n > 1 THEN '_' || t.n ELSE '' END AS memory_id,
         CASE s.kind WHEN 'me' THEN s.person_id WHEN 'chat' THEN s.chat_account ELSE i.saved_by END AS owner_id,
         CASE WHEN s.kind = 'project' OR t.project_id IS NOT NULL THEN 'project' WHEN s.kind = 'library' THEN 'global' ELSE 'personal' END AS scope,
         CASE s.kind WHEN 'project' THEN s.project_id WHEN 'me' THEN i.only_project ELSE t.project_id END AS project_id,
         CASE WHEN s.chat_hash ~ '^[0-9a-f]{64}$' THEN s.chat_hash
              WHEN s.chat_hash IS NOT NULL THEN encode(sha256(convert_to(s.chat_hash, 'UTF8')), 'hex') END AS chat_id_hash
    FROM items i JOIN spaces s USING (space_id)
    LEFT JOIN LATERAL (SELECT p.project_id, row_number() OVER (ORDER BY p.created_at, p.project_id) AS n
                         FROM projects p WHERE p.team_id = s.team_id) t ON true
   WHERE i.old_id IS NULL AND NOT EXISTS (SELECT 1 FROM memories m WHERE m.memory_id = 'mem_v2_' || i.code)";

/// Memories that were made in 0.2.0, with their dates and owners.
async fn add(db: &mut PgConnection) -> Result<usize> {
    sqlx::query(PLACES).execute(&mut *db).await?;
    let mut after = String::new();
    let mut new = 0;
    loop {
        let rows: Vec<(String, Value, String, Option<String>)> = sqlx::query_as(
            "SELECT i.code, to_jsonb(i) - 'words' || jsonb_build_object('record', o.record), i.state, i.state_reason
               FROM items i LEFT JOIN item_origin o ON o.code = i.code
              WHERE i.code > $1 AND i.code IN (SELECT code FROM places) ORDER BY i.code LIMIT 200",
        )
        .bind(&after)
        .fetch_all(&mut *db)
        .await?;
        let Some((last, ..)) = rows.last() else {
            return Ok(new);
        };
        after = last.clone();
        new += rows.len();
        let mut all = Vec::new();
        for (code, item, state, reason) in rows {
            let item: Item = serde_json::from_value(item)
                .map_err(|error| StoreError::Conflict(format!("{code} can't be read: {error}")))?;
            let mut row = serde_json::to_value(back::row(&item)).expect("the columns of 0.1");
            // What the move retired was old already, so it doesn't count in 0.1 either.
            let (status, cause) =
                standing(&state, reason.as_deref()).unwrap_or(("forgotten", None));
            (row["status"], row["stale_cause"]) = (json!(status), json!(cause));
            all.push(row);
        }
        insert(db, &Value::Array(all)).await?;
    }
}

async fn insert(db: &mut PgConnection, rows: &Value) -> Result<()> {
    // Two with the same words in one place: 0.1 allows one, so the second gets a name of its own. So does history.
    let own = "encode(sha256(convert_to('v2 ' || p.memory_id, 'UTF8')), 'hex')";
    let words =
        format!("CASE WHEN n.status IN ('active', 'held') THEN n.identity_hash ELSE {own} END");
    for identity in [&words[..], own] {
        sqlx::query(&format!(
            "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary, reason, detail, fields, evidence, evidence_count,
                                   evidence_hash, identity_hash, applies_when, applies_here, chat_id_hash, repo_branch, status, stale_cause,
                                   expires_at, device_id, save_agent, created_at, updated_at, status_changed_at)
             SELECT p.memory_id, p.owner_id, p.project_id, p.scope, n.kind, n.title, n.summary, n.reason, n.detail, n.fields, n.evidence,
                    cardinality(n.evidence), n.evidence_hash, {identity}, nullif(n.applies_when, 'null'), i.only_project IS NOT NULL AND p.scope = 'personal',
                    p.chat_id_hash, i.on_branch, n.status, n.stale_cause, (i.until + 1)::timestamptz, i.device_id, i.agent, i.created_at, l.at, l.at
               FROM jsonb_to_recordset($1) AS n (code text, kind text, title text, summary text, reason text, detail text, fields jsonb, evidence text[],
                                                 evidence_hash text, identity_hash text, applies_when jsonb, status text, stale_cause text)
               JOIN items i USING (code) JOIN places p USING (code)
               CROSS JOIN LATERAL (SELECT coalesce(max(at), i.created_at) AS at FROM item_log WHERE code = i.code) l
              WHERE NOT EXISTS (SELECT 1 FROM memories m WHERE m.memory_id = p.memory_id)
              ORDER BY n.status <> 'active', i.counts_from DESC, i.code
             ON CONFLICT (owner_id, scope, (coalesce(project_id, '')), identity_hash) DO NOTHING"
        ))
        .bind(rows)
        .execute(&mut *db)
        .await?;
    }
    let codes: Vec<&str> = rows
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["code"].as_str())
        .collect();
    // Other ways to ask, its title as 0.1 adds it, and what it names.
    sqlx::query(
        "INSERT INTO memory_aliases (memory_id, ord, source, text)
         SELECT p.memory_id, row_number() OVER (PARTITION BY p.memory_id ORDER BY a.kind DESC, a.n) - 1, 'agent', a.ask
           FROM item_asks a JOIN places p USING (code) WHERE a.code = ANY($1)
         UNION ALL SELECT m.memory_id, 100, 'derived', left(m.title, 120) FROM memories m JOIN places p USING (memory_id)
          WHERE p.code = ANY($1) AND m.title <> ''",
    )
    .bind(&codes)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT INTO entities (memory_id, kind, name)
         SELECT p.memory_id, CASE WHEN n.kind IN ('file','module','symbol','command','test','service') THEN n.kind ELSE 'term' END, n.name
           FROM item_names n JOIN places p USING (code) WHERE n.code = ANY($1) ON CONFLICT DO NOTHING",
    )
    .bind(&codes)
    .execute(&mut *db)
    .await?;
    // How each stands in 0.1 now. A difference later is a change that somebody made there.
    sqlx::query(&format!(
        "INSERT INTO item_origin (code, old_id, record, links, aliases, names, votes, usage)
         SELECT p.code, m.memory_id, to_jsonb(m) {WHOLE}, '[]', '[]', '[]', '[]', '{{}}'
           FROM memories m JOIN places p USING (memory_id)
          WHERE p.code = ANY($1) AND m.memory_id = 'mem_v2_' || p.code ON CONFLICT (code) DO NOTHING"
    ))
    .bind(&codes)
    .execute(&mut *db)
    .await?;
    Ok(())
}

fn standing(state: &str, reason: Option<&str>) -> Option<(&'static str, Option<&'static str>)> {
    back::standing(State::parse(state)?, reason.and_then(Reason::parse))
}

/// What 0.1 knows already, and somebody settled in 0.2.0.
async fn change(db: &mut PgConnection, since: &str, done: &mut Back) -> Result<()> {
    let rows = sqlx::query(
        "WITH changed AS (SELECT code, max(at) AS at FROM item_log WHERE from_state <> to_state AND at >= $1::timestamptz GROUP BY code),
              known AS (SELECT memory_id, memory_id AS old_id, NULL AS code FROM memories WHERE NOT starts_with(memory_id, 'mem_v2_')
                        UNION ALL SELECT memory_id, NULL, split_part(memory_id, '_', 3) FROM memories WHERE starts_with(memory_id, 'mem_v2_'))
         SELECT m.memory_id, i.state, i.state_reason, m.status, m.stale_cause, l.at::text AS at
           FROM changed l JOIN items i USING (code)
           JOIN known k ON coalesce(k.old_id, k.code) = coalesce(i.old_id, i.code) JOIN memories m ON m.memory_id = k.memory_id
          WHERE NOT EXISTS (SELECT 1 FROM places p WHERE p.code = i.code)",
    )
    .bind(since)
    .fetch_all(&mut *db)
    .await?;
    let mut all = Vec::new();
    let mut counted = HashSet::new();
    for row in &rows {
        let Some((status, cause)) = standing(row.get("state"), row.get("state_reason")) else {
            continue;
        };
        let now: (&str, Option<&str>) = (row.get("status"), row.get("stale_cause"));
        // `stale` is the older way to say that it is in doubt.
        if now == (status, cause) || (now.0 == "stale" && cause.is_some()) {
            continue;
        }
        let memory: &str = row.get("memory_id");
        all.push(json!({"memory_id": memory, "status": status, "cause": cause, "at": row.get::<&str, _>("at")}));
        if counted.insert(memory) {
            *match status {
                "superseded" => &mut done.corrected,
                "forgotten" => &mut done.forgotten,
                _ => &mut done.other,
            } += 1;
        }
    }
    sqlx::query(
        "UPDATE memories m SET status = n.status, stale_cause = n.cause, status_changed_at = n.at, updated_at = n.at,
                rank = CASE WHEN n.status = 'active' AND n.cause IS NULL THEN 'normal' ELSE m.rank END,
                pinned_at = CASE WHEN n.status <> 'forgotten' THEN m.pinned_at END,
                pin_position = CASE WHEN n.status <> 'forgotten' THEN m.pin_position END,
                held_supersedes = NULL, held_contradicts = NULL, held_identity_hash = NULL,
                identity_hash = CASE WHEN n.status <> 'active' OR m.held_identity_hash IS NULL OR EXISTS (
                    SELECT 1 FROM memories o WHERE (o.owner_id, o.scope, coalesce(o.project_id, ''), o.identity_hash)
                                                 = (m.owner_id, m.scope, coalesce(m.project_id, ''), m.held_identity_hash))
                  THEN m.identity_hash ELSE m.held_identity_hash END
           FROM jsonb_to_recordset($1) AS n (memory_id text, status text, cause text, at timestamptz) WHERE m.memory_id = n.memory_id",
    )
    .bind(Value::Array(all))
    .execute(&mut *db)
    .await?;
    Ok(())
}

/// 0.1 finds the newer answer of a replaced one by a link.
async fn follow(db: &mut PgConnection, since: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO links (source_id, target_id, relation, origin, created_at)
         SELECT coalesce(n.old_id, 'mem_v2_' || n.code), coalesce(i.old_id, 'mem_v2_' || i.code), 'supersedes', 'agent', coalesce(i.counts_to, now())
           FROM items i JOIN items n ON n.code = i.replaced_by
          WHERE i.state = 'replaced' AND i.counts_to >= $1::timestamptz ON CONFLICT DO NOTHING",
    )
    .bind(since)
    .execute(db)
    .await?;
    Ok(())
}

/// Nothing that 0.2.0 knows is missing in 0.1.
async fn complete(db: &mut PgConnection) -> Result<()> {
    let missing: Vec<String> = sqlx::query_scalar(
        "SELECT code FROM items i WHERE NOT EXISTS (SELECT 1 FROM memories m WHERE m.memory_id = coalesce(i.old_id, 'mem_v2_' || i.code)) ORDER BY 1",
    )
    .fetch_all(db)
    .await?;
    if missing.is_empty() {
        Ok(())
    } else {
        Err(StoreError::Conflict(format!(
            "{} memories of 0.2.0 can't be added to 0.1, such as {}",
            missing.len(),
            missing[0]
        )))
    }
}
