//! Retrieval usage: how often agents look memory up and how much text comes back. Counts only;
//! never what was asked.

use crate::memory::visible;
use crate::{Result, Store};
use sqlx::{Postgres, Transaction};

/// Rows older than this are dropped by the idle sweep.
pub const RETRIEVAL_RETENTION_DAYS: i64 = 120;
pub(crate) const SHOWN_RETENTION_DAYS: i64 = 7;
pub(crate) const SESSION_PUSH_LIMIT: usize = 8;
/// The distinct IDs charged against `SESSION_PUSH_LIMIT`: automatic pushes (a brief source, `brief`
/// or `brief_mcp`, deduplicates without a slot), reserved rule cards, and for seven days the
/// cancelled ones, whose card may still be on its way.
pub(crate) const SESSION_RECALL_BUDGET: &str = "SELECT memory_id AS id FROM session_shown
      WHERE person_id = $1 AND session_id = $2 AND source NOT IN ('brief', 'brief_mcp')
        AND compacted_at IS NULL
     UNION
     SELECT skill_id FROM session_skill_shown WHERE person_id = $1 AND session_id = $2
     UNION
     SELECT memory_id FROM rule_deliveries WHERE person_id = $1 AND session_id = $2
        AND (state = 'pending' OR state = 'cancelled' AND settled_at > now() - interval '7 days')";

/// Rule cards that block their memory: a reserved one, and a cancelled one of the current wording
/// in the conversation's current scope, until that wording is delivered there again.
const WITHHELD_CARDS: &str = "SELECT d.memory_id FROM rule_deliveries d
  WHERE d.person_id = $1 AND d.session_id = $2
    AND (d.state = 'pending' OR d.state = 'cancelled' AND EXISTS (
          SELECT 1 FROM sessions s JOIN memories m ON m.memory_id = d.memory_id
           WHERE s.person_id = d.person_id AND s.session_id = d.session_id
             AND s.project_id IS NOT DISTINCT FROM d.project_id
             AND s.context->'chat'->>'chat_id_hash' IS NOT DISTINCT FROM d.chat_hash
             AND s.context->'chat'->>'thread_id_hash' IS NOT DISTINCT FROM d.thread_hash
             AND m.rule_revision = d.revision)
        AND NOT EXISTS (SELECT 1 FROM rule_deliveries c
           WHERE c.person_id = d.person_id AND c.session_id = d.session_id AND c.state = 'confirmed'
             AND c.memory_id = d.memory_id AND c.revision = d.revision
             AND c.project_id IS NOT DISTINCT FROM d.project_id
             AND c.chat_hash IS NOT DISTINCT FROM d.chat_hash
             AND c.thread_hash IS NOT DISTINCT FROM d.thread_hash))";

#[derive(Default)]
pub(crate) struct SessionShown {
    /// All memory and skill IDs already sent in this session (including brief), for deduplication.
    pub ids: Vec<String>,
    /// Memories a rule card blocks; see `WITHHELD_CARDS`.
    pub withheld: Vec<String>,
    /// IDs charged against `SESSION_PUSH_LIMIT`; see `SESSION_RECALL_BUDGET`.
    pub charged: Vec<String>,
    pub recall_count: usize,
    /// When the ledger lock was taken. Empty without a session, which records no ledger row.
    pub at: String,
}

impl SessionShown {
    /// What no automatic push may send again.
    pub fn blocked(&self) -> Vec<String> {
        self.ids.iter().chain(&self.withheld).cloned().collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lookup {
    Search,
    Get,
    Brief,
    Topic,
}

impl Lookup {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Get => "get",
            Self::Brief => "brief",
            Self::Topic => "topic",
        }
    }
}

impl Store {
    /// One lookup: `bytes` of response (tokens are estimated as bytes / 4) and whether it found
    /// anything. Kept in 15-minute buckets so a reader can group by any local day.
    pub async fn record_retrieval(
        &self,
        person_id: &str,
        lookup: Lookup,
        bytes: usize,
        hit: bool,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO retrieval_log (person_id, bucket, kind, calls, bytes, hits)
             VALUES ($1, to_timestamp(floor(extract(epoch FROM now()) / 900) * 900), $2, 1, $3, $4)
             ON CONFLICT (person_id, bucket, kind) DO UPDATE
                SET calls = retrieval_log.calls + 1, bytes = retrieval_log.bytes + EXCLUDED.bytes,
                    hits = retrieval_log.hits + EXCLUDED.hits",
        )
        .bind(person_id)
        .bind(lookup.as_str())
        .bind(bytes as i64)
        .bind(i32::from(hit))
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// `push_usage.muted` is no longer set: a card that was not fetched may have said enough. The
/// column stays for a 0.1.23 server on the same database.
pub(crate) fn unmuted(memory: &str, person: &str) -> String {
    format!("({memory}.pinned_at IS NOT NULL OR {memory}.kind IN ('rule','preference') OR NOT EXISTS (SELECT 1 FROM push_usage pu
                          WHERE pu.person_id = {person} AND pu.memory_id = {memory}.memory_id AND pu.muted))")
}

/// Memory `m` is unused for `person`: no agent of anyone has opened or replaced it
/// (`usage.fetched`), and no automatic card of it was used in `person`'s sessions
/// (`push_usage.used`, which can rest on an error not coming back, a guess). The query joins
/// `usage u`.
pub(crate) fn never_used(person: &str) -> String {
    format!(
        "(coalesce(u.fetched, 0) = 0 AND NOT EXISTS (SELECT 1 FROM push_usage pu
            WHERE pu.person_id = {person} AND pu.memory_id = m.memory_id AND pu.used > 0))"
    )
}

/// Cairn has shown memory `m` automatically in `person`'s sessions.
pub(crate) fn was_pushed(person: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM push_usage pu
            WHERE pu.person_id = {person} AND pu.memory_id = m.memory_id AND pu.pushed > 0)"
    )
}

impl Store {
    /// A get, a helpful vote, or a supersede is a use of a push, muted or not. It is charged
    /// once to its session's ledger row; with no session, or no row for it, each call credits one
    /// use. It also restores a muted card.
    pub async fn record_push_use(
        &self,
        person_id: &str,
        session_id: Option<&str>,
        ids: &[String],
        revive: bool,
    ) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        let mut used = Vec::<String>::new();
        // IDs whose use their rule cards settle here: the older ledger rows cannot.
        let mut carded = Vec::<String>::new();
        if let Some(session) = session_id {
            lock_push_ledger(&mut tx, person_id).await?;
            let (blocked, first) = card_use(&mut tx, person_id, session, ids).await?;
            let legacy: Vec<String> = ids
                .iter()
                .filter(|id| !blocked.contains(id) && !first.contains(id))
                .cloned()
                .collect();
            // An explicit use takes precedence over inferred use, with one credit per row.
            used = sqlx::query_scalar::<_, Option<String>>(&format!(
                "WITH old AS MATERIALIZED (
                    SELECT s.memory_id, s.used_at IS NULL AS first_use FROM session_shown s
                      JOIN memories m USING (memory_id)
                     WHERE s.person_id = $1 AND s.session_id = $2 AND s.memory_id = ANY($3)
                       AND (s.used_at IS NULL OR s.inferred_use) AND {}
                     ORDER BY s.memory_id FOR UPDATE OF s
                 )
                 UPDATE session_shown s SET used_at = now(), inferred_use = false
                   FROM old WHERE s.person_id = $1 AND s.session_id = $2 AND s.memory_id = old.memory_id
                 RETURNING CASE WHEN old.first_use THEN s.memory_id END",
                visible("m", "$1")
            ))
            .bind(person_id)
            .bind(session)
            .bind(&legacy)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .flatten()
            .collect();
            // The older row takes the same use, so nothing counts it again.
            sqlx::query(
                "UPDATE session_shown SET used_at = now(), inferred_use = false
                  WHERE person_id = $1 AND session_id = $2 AND memory_id = ANY($3)",
            )
            .bind(person_id)
            .bind(session)
            .bind(&first)
            .execute(&mut *tx)
            .await?;
            carded = blocked;
            carded.extend(first.iter().cloned());
            used.extend(first);
            // A confirmed card of this wording takes the use too, in whatever scope it was
            // delivered, so returning there does not count it again.
            sqlx::query(
                "UPDATE rule_deliveries d SET used_at = now() FROM memories m
                  WHERE d.person_id = $1 AND d.session_id = $2 AND d.memory_id = ANY($3)
                    AND d.state = 'confirmed' AND m.memory_id = d.memory_id
                    AND m.rule_revision = d.revision",
            )
            .bind(person_id)
            .bind(session)
            .bind(&used)
            .execute(&mut *tx)
            .await?;
        }
        if revive || !used.is_empty() {
            sqlx::query(&format!(
                "UPDATE push_usage pu SET used = pu.used + (pu.memory_id = ANY($2) OR ($4 AND pu.memory_id <> ALL($6) AND NOT EXISTS (
                            SELECT 1 FROM session_shown s
                             WHERE s.person_id = $1 AND s.session_id = $5 AND s.memory_id = pu.memory_id)))::int,
                        revived = pu.revived OR ($4 AND pu.muted), muted = false
                  FROM memories m
                 WHERE pu.person_id = $1 AND pu.memory_id = m.memory_id AND {}
                   AND (pu.memory_id = ANY($2) OR ($4 AND pu.memory_id = ANY($3)))",
                visible("m", "$1")
            ))
            .bind(person_id)
            .bind(used)
            .bind(ids)
            .bind(revive)
            .bind(session_id)
            .bind(carded)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

/// A late repeat (including after SessionEnd on a resumed host) revokes inferred use.
/// Keep explicit gets and votes, regardless of the outcome of the command.
pub(crate) async fn repeat_error(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
    session_id: &str,
    source: &str,
) -> Result<()> {
    sqlx::query(
        "WITH old AS MATERIALIZED (
             SELECT memory_id, inferred_use FROM session_shown
              WHERE person_id = $1 AND session_id = $2 AND source = $3 AND NOT error_repeated
              ORDER BY memory_id FOR UPDATE
         ), repeated AS (
             UPDATE session_shown s
                SET error_repeated = true, inferred_use = false,
                    used_at = CASE WHEN old.inferred_use THEN NULL ELSE s.used_at END
               FROM old WHERE s.person_id = $1 AND s.session_id = $2 AND s.memory_id = old.memory_id
                 RETURNING s.memory_id, old.inferred_use
         )
         UPDATE push_usage pu SET used = used - 1 FROM repeated r
          WHERE pu.person_id = $1 AND pu.memory_id = r.memory_id AND r.inferred_use",
    )
    .bind(person_id)
    .bind(session_id)
    .bind(source)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn settle_errors(
    tx: &mut Transaction<'_, Postgres>,
    session: Option<(&str, &str)>,
) -> Result<()> {
    let (person, id) = session.unzip();
    sqlx::query(
        "WITH settled AS (
            UPDATE session_shown
               SET used_at = now(), inferred_use = true
             WHERE used_at IS NULL AND NOT error_repeated AND source LIKE 'error:%'
               AND ((person_id = $1 AND session_id = $2)
                    OR ($1 IS NULL AND shown_at < now() - make_interval(days => $3)))
             RETURNING person_id, memory_id
         ), credits AS (
            SELECT person_id, memory_id, count(*)::int AS amount FROM settled
             GROUP BY person_id, memory_id
         )
         UPDATE push_usage pu SET used = pu.used + c.amount, muted = false
           FROM credits c WHERE pu.person_id = c.person_id AND pu.memory_id = c.memory_id",
    )
    .bind(person)
    .bind(id)
    .bind(SHOWN_RETENTION_DAYS as i32)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Serialize automatic pushes for a person, so simultaneous sessions cannot bypass muting.
/// Splits explicitly used `ids` by their rule cards: those that take no use now (blocked, or a
/// confirmed card already counted), and those whose confirmed card records its first use here.
async fn card_use(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
    session_id: &str,
    ids: &[String],
) -> Result<(Vec<String>, Vec<String>)> {
    let mut blocked: Vec<String> = sqlx::query_scalar(WITHHELD_CARDS)
        .bind(person_id)
        .bind(session_id)
        .fetch_all(&mut **tx)
        .await?;
    blocked.retain(|id| ids.contains(id));
    let delivered: Vec<(String, bool)> = sqlx::query_as(&format!(
        "SELECT d.memory_id, bool_or(d.used_at IS NOT NULL)
           FROM rule_deliveries d
           JOIN memories m ON m.memory_id = d.memory_id AND m.rule_revision = d.revision
           JOIN sessions s ON s.person_id = d.person_id AND s.session_id = d.session_id
            AND s.project_id IS NOT DISTINCT FROM d.project_id
            AND s.context->'chat'->>'chat_id_hash' IS NOT DISTINCT FROM d.chat_hash
            AND s.context->'chat'->>'thread_id_hash' IS NOT DISTINCT FROM d.thread_hash
          WHERE d.person_id = $1 AND d.session_id = $2 AND d.memory_id = ANY($3)
            AND d.state = 'confirmed' AND {}
          GROUP BY d.memory_id",
        visible("m", "$1")
    ))
    .bind(person_id)
    .bind(session_id)
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?;
    let mut first = Vec::new();
    for (id, counted) in delivered {
        if blocked.contains(&id) {
            continue;
        }
        if counted {
            blocked.push(id);
        } else {
            first.push(id);
        }
    }
    Ok((blocked, first))
}

/// The lock that serializes everything that reads and writes one person's push ledgers. Take it
/// before a session row. Returns the time it was taken, for `finish_push`.
pub(crate) async fn lock_push_ledger(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
) -> Result<String> {
    Ok(sqlx::query_scalar(
        "SELECT clock_timestamp()::text
           FROM pg_advisory_xact_lock(hashtext(current_schema() || ':session_shown'), hashtext($1))",
    )
    .bind(person_id)
    .fetch_one(&mut **tx)
    .await?)
}

pub(crate) async fn already_shown(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
    session_id: Option<&str>,
) -> Result<SessionShown> {
    let Some(session_id) = session_id else {
        return Ok(SessionShown::default());
    };
    let at = lock_push_ledger(tx, person_id).await?;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT memory_id FROM session_shown
          WHERE person_id = $1 AND session_id = $2 AND compacted_at IS NULL
         UNION ALL
         SELECT skill_id FROM session_skill_shown WHERE person_id = $1 AND session_id = $2",
    )
    .bind(person_id)
    .bind(session_id)
    .fetch_all(&mut **tx)
    .await?;
    let charged: Vec<String> = sqlx::query_scalar(SESSION_RECALL_BUDGET)
        .bind(person_id)
        .bind(session_id)
        .fetch_all(&mut **tx)
        .await?;
    let withheld = sqlx::query_scalar(WITHHELD_CARDS)
        .bind(person_id)
        .bind(session_id)
        .fetch_all(&mut **tx)
        .await?;
    Ok(SessionShown {
        ids,
        withheld,
        recall_count: charged.len(),
        charged,
        at,
    })
}

/// The host compacted the conversation: the cards shown so far left the agent's context. They may be
/// shown again and take no slot until then. Their rows keep the usage counts.
pub(crate) async fn compact_shown(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
    session_id: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE session_shown SET compacted_at = now()
          WHERE person_id = $1 AND session_id = $2 AND compacted_at IS NULL
            AND source NOT IN ('brief', 'brief_mcp')",
    )
    .bind(person_id)
    .bind(session_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Commit both the reservation and its usage counter for exactly the cards that fit. `read_at` is a
/// time from before the cards were read: a rule text published after it counts as not seen.
pub(crate) async fn finish_push(
    mut tx: Transaction<'_, Postgres>,
    person_id: &str,
    session_id: Option<&str>,
    source: &str,
    ids: &[String],
    read_at: &str,
) -> Result<()> {
    if !ids.is_empty() {
        if let Some(session_id) = session_id {
            sqlx::query(
                // Only a new wording of a rule comes back for a memory already in the ledger.
                "WITH shown AS (
                     INSERT INTO session_shown (person_id, session_id, memory_id, source, shown_at)
                     SELECT $1, $2, id, $4, $5::timestamptz FROM unnest($3::text[]) AS id ORDER BY id
                     ON CONFLICT (person_id, session_id, memory_id)
                     DO UPDATE SET shown_at = EXCLUDED.shown_at, source = EXCLUDED.source,
                         compacted_at = NULL
                     RETURNING memory_id
                 )
                 INSERT INTO push_usage (person_id, memory_id, pushed)
                 SELECT $1, memory_id, 1 FROM shown ORDER BY memory_id
                 ON CONFLICT (person_id, memory_id) DO UPDATE SET pushed = push_usage.pushed + 1",
            )
            .bind(person_id)
            .bind(session_id)
            .bind(ids)
            .bind(source)
            .bind(read_at)
            .execute(&mut *tx)
            .await?;
        }
        let scope = visible("m", "$1");
        sqlx::query(&format!(
            "INSERT INTO usage (memory_id, shown, last_shown_at)
             SELECT m.memory_id, 1, now() FROM memories m
              WHERE m.memory_id = ANY($2) AND {scope}
              ORDER BY m.memory_id
             ON CONFLICT (memory_id) DO UPDATE
                 SET shown = usage.shown + 1,
                     last_shown_at = greatest(usage.last_shown_at, EXCLUDED.last_shown_at)",
        ))
        .bind(person_id)
        .bind(ids)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}
