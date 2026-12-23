//! Rule cards: which rules a poll may offer a conversation, and the confirmed poll that reserves a
//! card until the client says it printed it.

use crate::memory::{resolve_project_on, visible};
use crate::retrieve::{PUSH_TRUST, chat_key, chat_visibility};
use crate::usage::{SESSION_PUSH_LIMIT, already_shown, finish_push, lock_push_ledger};
use crate::{Result, Store, StoreError};
use cairn_core::capture::{ChatContext, WorkContext};
use cairn_core::id::new_id;
use cairn_core::retrieve::brief::new_rule_notes;
use serde::Serialize;
use sqlx::{PgConnection, Postgres, Transaction};

/// Cards in one update.
const CARDS: i64 = 2;

/// One poll's reply: the block to print and the receipt of each card in it.
#[derive(Default, Serialize)]
pub struct RuleCards {
    pub text: String,
    pub receipts: Vec<String>,
}

/// The terminal answer for one acknowledged receipt: `confirmed` or `cancelled`.
#[derive(Serialize)]
pub struct Receipt {
    pub id: String,
    pub status: String,
}

/// The conversation's authoritative scope. A request's context never changes it.
#[derive(sqlx::FromRow)]
struct Binding {
    project_id: Option<String>,
    chat_hash: Option<String>,
    thread_hash: Option<String>,
    cursor: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Card {
    memory_id: String,
    title: String,
    summary: String,
    revision: i64,
}

/// What a poll may newly offer one conversation.
struct Fresh {
    /// Newest first.
    cards: Vec<Card>,
    /// Every eligible rule, for the search hint.
    total: i64,
    newest: Option<String>,
    /// The oldest eligible rule this update leaves out.
    floor: Option<String>,
}

fn denied() -> StoreError {
    StoreError::Forbidden("rule card access denied".into())
}

fn thread_key(chat: Option<&ChatContext>) -> Option<&str> {
    chat.and_then(|chat| chat.thread_id_hash.as_ref())
        .map(|hash| hash.as_str())
}

fn notes(cards: &[Card], total: i64) -> String {
    let rules: Vec<_> = cards
        .iter()
        .map(|c| (c.memory_id.as_str(), c.title.as_str(), c.summary.as_str()))
        .collect();
    new_rule_notes(&rules, total)
}

/// The conversation's cards that were cancelled, with that rule text confirmed nowhere: they never
/// arrived, so the cursor that moved past them does not hold them back. `$1` is the person, `$2`
/// the session.
const UNDELIVERED: &str = "SELECT c.memory_id FROM rule_deliveries c
       JOIN memories r ON r.memory_id = c.memory_id AND r.rule_revision = c.revision
      WHERE c.person_id = $1 AND c.session_id = $2 AND c.state = 'cancelled'
        AND NOT EXISTS (SELECT 1 FROM rule_deliveries done
              WHERE done.person_id = $1 AND done.session_id = $2 AND done.memory_id = c.memory_id
                AND done.revision = c.revision AND done.state = 'confirmed')";

/// A cheap superset of what `fresh` can pick, read without the person lock: a stale read at worst
/// sends a poll to the locked path. `session_project` names the project the session is bound to
/// in place of `project`. `memories_rule_published_idx` serves the range.
async fn may_have_fresh(
    conn: &mut PgConnection,
    person_id: &str,
    session_id: &str,
    project: Option<&str>,
    session_project: bool,
) -> Result<bool> {
    const OFFERABLE: &str = "m.kind = 'rule' AND m.status = 'active'
        AND m.rank <> 'candidate' AND m.stale_cause IS NULL
        AND (m.scope = 'global' OR m.owner_id = $1
             OR (m.scope = 'project'
                 AND m.project_id = CASE WHEN $4 THEN s.project_id ELSE $3 END))
        AND NOT EXISTS (SELECT 1 FROM session_shown sh
              WHERE sh.person_id = $1 AND sh.session_id = $2 AND sh.memory_id = m.memory_id
                AND sh.shown_at >= coalesce(m.rule_published_at, m.created_at))
        AND NOT EXISTS (SELECT 1 FROM memory_sessions ms
              WHERE ms.memory_id = m.memory_id AND ms.person_id = $1 AND ms.session_id = $2)";
    Ok(sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM sessions s
          WHERE s.person_id = $1 AND s.session_id = $2 AND s.rule_recall_after IS NOT NULL
            AND (EXISTS (SELECT 1 FROM memories m
                   WHERE coalesce(m.rule_published_at, m.created_at) > s.rule_recall_after
                     AND {OFFERABLE})
              OR EXISTS (SELECT 1 FROM memories m
                   WHERE m.memory_id = ANY(ARRAY({UNDELIVERED})) AND {OFFERABLE})))"
    ))
    .bind(person_id)
    .bind(session_id)
    .bind(project)
    .bind(session_project)
    .fetch_one(conn)
    .await?)
}

/// The locked selector both polls share. `free` is the cap's open slots; a memory already charged
/// there needs none.
async fn fresh(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
    session_id: &str,
    project: Option<&str>,
    chat: Option<&ChatContext>,
    charged: &[String],
    free: usize,
) -> Result<Fresh> {
    #[derive(sqlx::FromRow)]
    struct Row {
        total: i64,
        newest: Option<String>,
        floor: Option<String>,
        memory_id: Option<String>,
        title: Option<String>,
        summary: Option<String>,
        rule_revision: Option<i64>,
    }
    let rows: Vec<Row> = sqlx::query_as(&format!(
        "WITH seen AS (
             SELECT rule_recall_after AS up_to FROM sessions
              WHERE person_id = $1 AND session_id = $2
                AND context->'chat'->>'chat_id_hash' IS NOT DISTINCT FROM $4::text
                AND context->'chat'->>'thread_id_hash' IS NOT DISTINCT FROM $5::text
         ), eligible AS (
             SELECT m.memory_id, m.title, m.summary, m.rule_revision,
                    coalesce(m.rule_published_at, m.created_at) AS published,
                    m.memory_id = ANY($6) AS charged
               FROM memories m LEFT JOIN usage u ON u.memory_id = m.memory_id
              WHERE {} AND {PUSH_TRUST} AND m.status = 'active' AND m.kind = 'rule'
                AND (m.scope <> 'project' OR m.project_id = $3)
                AND (m.scope <> 'personal' OR NOT m.applies_here OR m.project_id IS NOT DISTINCT FROM $3)
                -- Past the cursor, or never delivered.
                AND (coalesce(m.rule_published_at, m.created_at) > (SELECT up_to FROM seen)
                     OR (SELECT up_to FROM seen) IS NOT NULL
                        AND m.memory_id = ANY(ARRAY({UNDELIVERED})))
                -- A ledger row written before this wording was published showed an older one.
                AND NOT EXISTS (SELECT 1 FROM session_shown sh
                      WHERE sh.person_id = $1 AND sh.session_id = $2 AND sh.memory_id = m.memory_id
                        AND sh.shown_at >= coalesce(m.rule_published_at, m.created_at))
                AND NOT EXISTS (SELECT 1 FROM rule_deliveries d
                      WHERE d.person_id = $1 AND d.session_id = $2 AND d.memory_id = m.memory_id
                        AND (d.state = 'pending' OR d.state = 'confirmed' AND d.revision = m.rule_revision
                             AND d.project_id IS NOT DISTINCT FROM $3
                             AND d.chat_hash IS NOT DISTINCT FROM $4::text
                             AND d.thread_hash IS NOT DISTINCT FROM $5::text))
                AND NOT EXISTS (SELECT 1 FROM memory_sessions ms WHERE ms.memory_id = m.memory_id
                      AND ms.person_id = $1 AND ms.session_id = $2)
                {}
         ), picked AS (
             SELECT memory_id, title, summary, rule_revision, published
               FROM (SELECT e.*, row_number() OVER
                            (PARTITION BY charged ORDER BY published DESC, memory_id) AS turn
                       FROM eligible e) ranked
              WHERE charged OR turn <= $7
              ORDER BY published DESC, memory_id
              LIMIT $8
         )
         SELECT (SELECT count(*) FROM eligible) AS total,
                (SELECT max(published) FROM eligible)::text AS newest,
                (SELECT min(published) FROM eligible
                  WHERE memory_id NOT IN (SELECT memory_id FROM picked))::text AS floor,
                p.memory_id, p.title, p.summary, p.rule_revision
           FROM (SELECT 1) AS always LEFT JOIN picked p ON true
          ORDER BY p.published DESC, p.memory_id",
        visible("m", "$1"),
        chat_visibility("m", 4)
    ))
    .bind(person_id)
    .bind(session_id)
    .bind(project)
    .bind(chat_key(chat))
    .bind(thread_key(chat))
    .bind(charged)
    .bind(free as i64)
    .bind(CARDS)
    .fetch_all(&mut **tx)
    .await?;
    let mut found = Fresh {
        cards: Vec::new(),
        total: 0,
        newest: None,
        floor: None,
    };
    for row in rows {
        found.total = row.total;
        found.newest = row.newest;
        found.floor = row.floor;
        if let (Some(memory_id), Some(title), Some(summary), Some(revision)) =
            (row.memory_id, row.title, row.summary, row.rule_revision)
        {
            found.cards.push(Card {
                memory_id,
                title,
                summary,
                revision,
            });
        }
    }
    Ok(found)
}

/// Moves the cursor after an update: ten seconds behind the newest eligible rule, because a save
/// that began earlier can commit later with an older time, never past a rule left out, and never
/// back.
async fn advance_cursor(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
    session_id: &str,
    picked: &Fresh,
) -> Result<()> {
    sqlx::query(
        "UPDATE sessions SET rule_recall_after = greatest(rule_recall_after,
                least($3::timestamptz - interval '10 seconds',
                      $4::timestamptz - interval '1 microsecond'))
          WHERE person_id = $1 AND session_id = $2",
    )
    .bind(person_id)
    .bind(session_id)
    .bind(&picked.newest)
    .bind(&picked.floor)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Locks the session row, then the membership it is bound to, so a concurrent capture or removal
/// either commits first and is seen, or waits. Returns the binding and whether the person is still
/// a member.
async fn lock_binding(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
    session_id: &str,
) -> Result<Option<(Binding, bool)>> {
    let Some(binding) = sqlx::query_as::<_, Binding>(
        "SELECT project_id, context->'chat'->>'chat_id_hash' AS chat_hash,
                context->'chat'->>'thread_id_hash' AS thread_hash, rule_recall_after::text AS cursor
           FROM sessions WHERE person_id = $1 AND session_id = $2 FOR NO KEY UPDATE",
    )
    .bind(person_id)
    .bind(session_id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(None);
    };
    let member = match &binding.project_id {
        Some(project) => sqlx::query_scalar::<_, bool>(
            "SELECT true FROM project_members WHERE person_id = $1 AND project_id = $2 FOR SHARE",
        )
        .bind(person_id)
        .bind(project)
        .fetch_optional(&mut **tx)
        .await?
        .is_some(),
        None => true,
    };
    Ok(Some((binding, member)))
}

/// Ends every reserved card that was shown without its receipt, or that the conversation's scope or
/// the memory no longer supports.
async fn reconcile(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
    session_id: &str,
    chat_hash: Option<&str>,
) -> Result<()> {
    // Only a server from before receipts, after a rollback, records a reserved card as shown. It
    // counted it, and may have recorded a use.
    sqlx::query(
        "UPDATE rule_deliveries d SET state = 'confirmed', settled_at = now(), used_at = s.used_at
           FROM session_shown s, memories m
          WHERE d.person_id = $1 AND d.session_id = $2 AND d.state = 'pending'
            AND s.person_id = $1 AND s.session_id = $2 AND s.memory_id = d.memory_id
            AND s.shown_at >= d.offered_at
            AND m.memory_id = d.memory_id AND m.rule_revision = d.revision",
    )
    .bind(person_id)
    .bind(session_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(&format!(
        "UPDATE rule_deliveries d SET state = 'cancelled', settled_at = now()
          WHERE d.person_id = $1 AND d.session_id = $2 AND d.state = 'pending'
            AND NOT EXISTS (
              SELECT 1 FROM sessions s
                JOIN memories m ON m.memory_id = d.memory_id
                LEFT JOIN usage u ON u.memory_id = m.memory_id
               WHERE s.person_id = $1 AND s.session_id = $2
                 AND s.project_id IS NOT DISTINCT FROM d.project_id
                 AND s.context->'chat'->>'chat_id_hash' IS NOT DISTINCT FROM d.chat_hash
                 AND s.context->'chat'->>'thread_id_hash' IS NOT DISTINCT FROM d.thread_hash
                 AND (d.project_id IS NULL OR EXISTS (SELECT 1 FROM project_members pm
                        WHERE pm.person_id = $1 AND pm.project_id = d.project_id))
                 AND m.rule_revision = d.revision AND m.kind = 'rule' AND m.status = 'active'
                 AND {} AND {PUSH_TRUST}
                 AND (m.scope <> 'project' OR m.project_id = d.project_id)
                 AND (m.scope <> 'personal' OR NOT m.applies_here
                      OR m.project_id IS NOT DISTINCT FROM d.project_id)
                 {})",
        visible("m", "$1"),
        chat_visibility("m", 3)
    ))
    .bind(person_id)
    .bind(session_id)
    .bind(chat_hash)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Reconciles the conversation's reserved cards against its authoritative scope.
async fn reconcile_session(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
    session_id: &str,
) -> Result<()> {
    let binding = lock_binding(tx, person_id, session_id).await?;
    let chat_hash = binding.and_then(|(binding, _)| binding.chat_hash);
    reconcile(tx, person_id, session_id, chat_hash.as_deref()).await
}

/// Lets `destination` acknowledge every card of this conversation that `source` could.
pub(crate) async fn move_rule_cards(
    conn: &mut PgConnection,
    person_id: &str,
    session_id: &str,
    source: &str,
    destination: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE rule_deliveries SET device_ids = array_append(device_ids, $4)
          WHERE person_id = $1 AND session_id = $2 AND $3 = ANY(device_ids)
            AND $4 <> ALL(device_ids)",
    )
    .bind(person_id)
    .bind(session_id)
    .bind(source)
    .bind(destination)
    .execute(conn)
    .await?;
    Ok(())
}

impl Store {
    /// The poll of released clients: what it returns counts as shown at once. `context` names
    /// the resolved project.
    pub async fn new_rules(
        &self,
        person_id: &str,
        session_id: &str,
        context: &WorkContext,
    ) -> Result<String> {
        let project = context.project_id.as_deref();
        let mut conn = self.pool.acquire().await?;
        if !may_have_fresh(&mut conn, person_id, session_id, project, false).await? {
            return Ok(String::new());
        }
        drop(conn);
        let mut tx = self.pool.begin().await?;
        let session = Some(session_id);
        let shown = already_shown(&mut tx, person_id, session).await?;
        // A reserved card whose rule moved on must not hold back the new wording. A conversation
        // without receipts has nothing withheld and skips the work.
        if !shown.withheld.is_empty() {
            reconcile_session(&mut tx, person_id, session_id).await?;
        }
        let free = SESSION_PUSH_LIMIT.saturating_sub(shown.recall_count);
        let chat = context.chat.as_ref();
        let picked = fresh(
            &mut tx,
            person_id,
            session_id,
            project,
            chat,
            &shown.charged,
            free,
        )
        .await?;
        if picked.cards.is_empty() {
            return Ok(String::new());
        }
        let text = notes(&picked.cards, picked.total);
        advance_cursor(&mut tx, person_id, session_id, &picked).await?;
        // A card cancelled in this scope stays blocked there until it is delivered there. This
        // delivery is one: record it as confirmed, for no device.
        for card in &picked.cards {
            sqlx::query(
                "INSERT INTO rule_deliveries (receipt_id, person_id, session_id, memory_id,
                        revision, project_id, chat_hash, thread_hash, device_ids, state,
                        settled_at)
                 SELECT $1, $2, $3, $4, $5, $6, $7, $8, '{}', 'confirmed', now()
                  WHERE EXISTS (SELECT 1 FROM rule_deliveries
                         WHERE person_id = $2 AND session_id = $3 AND memory_id = $4
                           AND revision = $5 AND state = 'cancelled'
                           AND project_id IS NOT DISTINCT FROM $6
                           AND chat_hash IS NOT DISTINCT FROM $7
                           AND thread_hash IS NOT DISTINCT FROM $8)",
            )
            .bind(new_id("rcpt"))
            .bind(person_id)
            .bind(session_id)
            .bind(&card.memory_id)
            .bind(card.revision)
            .bind(project)
            .bind(chat_key(chat))
            .bind(thread_key(chat))
            .execute(&mut *tx)
            .await?;
        }
        let ids: Vec<_> = picked
            .cards
            .into_iter()
            .map(|card| card.memory_id)
            .collect();
        finish_push(tx, person_id, session, "new-rules", &ids, &shown.at).await?;
        Ok(text)
    }

    /// The confirmed poll. Offers at most two cards and reserves them under receipts; nothing
    /// counts as shown before `acknowledge_rule_cards`. While an update is outstanding, the same
    /// cards are offered again under the same receipts.
    pub async fn rule_cards(
        &self,
        person_id: &str,
        device_id: &str,
        session_id: &str,
        context: &WorkContext,
    ) -> Result<RuleCards> {
        let mut conn = self.pool.acquire().await?;
        let outstanding: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM rule_deliveries
              WHERE person_id = $1 AND session_id = $2 AND state = 'pending')",
        )
        .bind(person_id)
        .bind(session_id)
        .fetch_one(&mut *conn)
        .await?;
        if !outstanding && !may_have_fresh(&mut conn, person_id, session_id, None, true).await? {
            return Ok(RuleCards::default());
        }
        drop(conn);
        let mut tx = self.pool.begin().await?;
        let shown = already_shown(&mut tx, person_id, Some(session_id)).await?;
        let Some((binding, member)) = lock_binding(&mut tx, person_id, session_id).await? else {
            return Ok(RuleCards::default());
        };
        let chat = context.chat.as_ref();
        if binding.chat_hash.as_deref() != chat_key(chat)
            || binding.thread_hash.as_deref() != thread_key(chat)
        {
            return Err(denied());
        }
        reconcile(&mut tx, person_id, session_id, chat_key(chat)).await?;
        let proposed = match resolve_project_on(&mut *tx, person_id, context).await {
            Ok(resolved) => Some(resolved.project_id),
            Err(StoreError::NotFound(_) | StoreError::Validation(_)) => None,
            Err(error) => return Err(error),
        };
        // A folder without a project names none and resolves to none. Its captures stay in the
        // session's project, so its cards do too.
        let unnamed = context
            .project_id
            .as_deref()
            .is_none_or(|id| id.trim().is_empty());
        let agrees = match &proposed {
            Some(None) if unnamed => true,
            proposed => proposed.as_ref() == Some(&binding.project_id),
        };
        if !member || !agrees {
            // What authoritative state ended stays ended.
            tx.commit().await?;
            return Err(denied());
        }
        let project = binding.project_id.as_deref();

        let pending: Vec<(String, String, String, String, i64)> = sqlx::query_as(
            "SELECT d.receipt_id, m.memory_id, m.title, m.summary, m.rule_revision
               FROM rule_deliveries d JOIN memories m ON m.memory_id = d.memory_id
              WHERE d.person_id = $1 AND d.session_id = $2 AND d.state = 'pending'
              ORDER BY coalesce(m.rule_published_at, m.created_at) DESC, m.memory_id",
        )
        .bind(person_id)
        .bind(session_id)
        .fetch_all(&mut *tx)
        .await?;
        if !pending.is_empty() {
            sqlx::query(
                "UPDATE rule_deliveries SET device_ids = array_append(device_ids, $3)
                  WHERE person_id = $1 AND session_id = $2 AND state = 'pending'
                    AND $3 <> ALL(device_ids)",
            )
            .bind(person_id)
            .bind(session_id)
            .bind(device_id)
            .execute(&mut *tx)
            .await?;
            let others = fresh(&mut tx, person_id, session_id, project, chat, &[], 0).await?;
            let (receipts, cards): (Vec<String>, Vec<Card>) = pending
                .into_iter()
                .map(|(receipt, memory_id, title, summary, revision)| {
                    (
                        receipt,
                        Card {
                            memory_id,
                            title,
                            summary,
                            revision,
                        },
                    )
                })
                .unzip();
            let text = notes(&cards, cards.len() as i64 + others.total);
            tx.commit().await?;
            return Ok(RuleCards { text, receipts });
        }

        let picked = if binding.cursor.is_some() {
            let free = SESSION_PUSH_LIMIT.saturating_sub(shown.recall_count);
            Some(
                fresh(
                    &mut tx,
                    person_id,
                    session_id,
                    project,
                    chat,
                    &shown.charged,
                    free,
                )
                .await?,
            )
        } else {
            None
        };
        let Some(picked) = picked.filter(|picked| !picked.cards.is_empty()) else {
            tx.commit().await?;
            return Ok(RuleCards::default());
        };
        let mut receipts = Vec::with_capacity(picked.cards.len());
        for card in &picked.cards {
            let receipt = new_id("rcpt");
            sqlx::query(
                "INSERT INTO rule_deliveries (receipt_id, person_id, session_id, memory_id,
                        revision, project_id, chat_hash, thread_hash, device_ids, offered_at)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,ARRAY[$9],$10::timestamptz)",
            )
            .bind(&receipt)
            .bind(person_id)
            .bind(session_id)
            .bind(&card.memory_id)
            .bind(card.revision)
            .bind(project)
            .bind(chat_key(chat))
            .bind(thread_key(chat))
            .bind(device_id)
            // Not the transaction's start: a push that held the lock since then is not later.
            .bind(&shown.at)
            .execute(&mut *tx)
            .await?;
            receipts.push(receipt);
        }
        advance_cursor(&mut tx, person_id, session_id, &picked).await?;
        let text = notes(&picked.cards, picked.total);
        tx.commit().await?;
        Ok(RuleCards { text, receipts })
    }

    /// Credits each reserved card the client printed, once. Only a device the card was offered to,
    /// or one that replaced it, gets an answer, for the same session and chat. It never takes a
    /// card over, and the answer carries no text.
    pub async fn acknowledge_rule_cards(
        &self,
        person_id: &str,
        device_id: &str,
        session_id: &str,
        context: &WorkContext,
        receipts: &[String],
    ) -> Result<Vec<Receipt>> {
        let chat = context.chat.as_ref();
        let mut tx = self.pool.begin().await?;
        let read_at = lock_push_ledger(&mut tx, person_id).await?;
        let mine: Vec<String> = sqlx::query_scalar(
            "SELECT receipt_id FROM rule_deliveries
              WHERE person_id = $1 AND session_id = $2 AND receipt_id = ANY($3)
                AND $4 = ANY(device_ids) AND chat_hash IS NOT DISTINCT FROM $5
                AND thread_hash IS NOT DISTINCT FROM $6",
        )
        .bind(person_id)
        .bind(session_id)
        .bind(receipts)
        .bind(device_id)
        .bind(chat_key(chat))
        .bind(thread_key(chat))
        .fetch_all(&mut *tx)
        .await?;
        if mine.is_empty() {
            return Err(denied());
        }
        reconcile_session(&mut tx, person_id, session_id).await?;
        let mut confirmed: Vec<String> = sqlx::query_scalar(
            "UPDATE rule_deliveries SET state = 'confirmed', settled_at = now()
              WHERE receipt_id = ANY($1) AND state = 'pending'
              RETURNING memory_id",
        )
        .bind(&mine)
        .fetch_all(&mut *tx)
        .await?;
        confirmed.sort_unstable();
        confirmed.dedup();
        let states: Vec<(String, String)> = sqlx::query_as(
            "SELECT receipt_id, state FROM rule_deliveries WHERE receipt_id = ANY($1)",
        )
        .bind(&mine)
        .fetch_all(&mut *tx)
        .await?;
        let session = Some(session_id);
        finish_push(tx, person_id, session, "new-rules", &confirmed, &read_at).await?;
        Ok(receipts
            .iter()
            .filter_map(|receipt| {
                states
                    .iter()
                    .find(|(id, _)| id == receipt)
                    .map(|(id, status)| Receipt {
                        id: id.clone(),
                        status: status.clone(),
                    })
            })
            .collect())
    }
}
