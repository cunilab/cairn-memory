//! The move from 0.1. It copies every memory once, in groups, so that a stopped one goes on. The old rows stay
//! as they are, for the way back, and each new one keeps its whole old row in `item_origin`.

use crate::{Result, Store, StoreError};
use cairn_core::v2::code;
use cairn_core::v2::moved::{self, Beside, New, Old, WORK_DAYS};
use serde_json::{Value, json};
use sqlx::postgres::PgRow;
use sqlx::{Connection, PgConnection, Row};
use std::collections::HashMap;

/// One move at a time on a database.
const LOCK: i64 = 0x6361_6972_6e20;
const GROUP: i64 = 200;
/// A memory that isn't copied yet. What the way back wrote into the old table is no old one.
const LEFT: &str = "NOT starts_with(m.memory_id, 'mem_v2_')
    AND NOT EXISTS (SELECT 1 FROM items i WHERE i.old_id = m.memory_id)";
/// All columns of an old row but the two that are made again from its text.
const WHOLE: &str = "- 'embedding' - 'search_tsv'";
/// Where the move stands, in `server_state`: `began` or `done`, and since when.
const STATE: &str = "v2_move";

/// What one move did. All are 0 when nothing was left to copy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Moved {
    pub memories: usize,
    /// Work that goes on, from the newest handoff of a project.
    pub works: usize,
    /// Two that disagreed in 0.1 already, or the same words twice.
    pub pairs: usize,
}

impl Store {
    /// Copies what 0.1 knows and 0.2.0 doesn't yet. Runs as the owner of the tables, before the server answers.
    pub async fn move_from_old(&self) -> Result<Moved> {
        let mut db = self.pool().acquire().await?;
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(LOCK)
            .execute(&mut *db)
            .await?;
        let done = all(&mut db).await;
        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(LOCK)
            .execute(&mut *db)
            .await?;
        done
    }
}

async fn all(db: &mut PgConnection) -> Result<Moved> {
    let left: bool = sqlx::query_scalar(&format!(
        "SELECT EXISTS (SELECT 1 FROM memories m WHERE {LEFT})"
    ))
    .fetch_one(&mut *db)
    .await?;
    let stands: Option<String> =
        sqlx::query_scalar("SELECT value FROM server_state WHERE key = $1")
            .bind(STATE)
            .fetch_optional(&mut *db)
            .await?;
    let done = |stands: &Option<String>| stands.as_deref().is_none_or(|it| it.starts_with("done"));
    if !left && stands.is_some() && done(&stands) {
        return Ok(Moved::default());
    }
    if done(&stands) {
        begin(db).await?;
    }
    let projects = projects(db).await?;
    let mut moved = Moved::default();
    loop {
        match group(db, &projects).await? {
            0 => break,
            copied => moved.memories += copied,
        }
    }
    // These need both memories of a pair, so they come last, and once.
    let mut tx = db.begin().await?;
    follow(&mut tx).await?;
    moved.pairs = pairs(&mut tx).await?;
    moved.works = works(&mut tx).await?;
    complete(&mut tx).await?;
    sqlx::query("UPDATE server_state SET value = 'done ' || now() WHERE key = $1")
        .bind(STATE)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(moved)
}

/// The places that only 0.1 knew: chats, and projects that an empty double hides.
async fn begin(db: &mut PgConnection) -> Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query(
        "INSERT INTO server_state (key, value) VALUES ($1, 'began ' || now())
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
    )
    .bind(STATE)
    .execute(&mut *tx)
    .await?;
    // The same ID as `place_of` gives when an agent comes from there.
    sqlx::query(
        "INSERT INTO spaces (space_id, kind, chat_hash, chat_account, place_kind)
         SELECT DISTINCT 'chat_' || left(encode(sha256(convert_to(owner_id || ' ' || chat_id_hash, 'UTF8')), 'hex'), 24),
                'chat', chat_id_hash, owner_id, 'chat'
           FROM memories WHERE chat_id_hash IS NOT NULL ON CONFLICT DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    // Only when nobody loses a project by it, and only to the one that holds the memories.
    sqlx::query(
        "UPDATE projects e SET same_as = f.project_id FROM projects f
          WHERE f.project_id <> e.project_id AND f.owner_id = e.owner_id AND f.repository = e.repository
            AND lower(f.name) = lower(e.name) AND e.same_as IS NULL AND f.same_as IS NULL
            AND NOT EXISTS (SELECT 1 FROM memories WHERE project_id = e.project_id)
            AND EXISTS (SELECT 1 FROM memories WHERE project_id = f.project_id)
            AND NOT EXISTS (SELECT person_id FROM project_members WHERE project_id = e.project_id
                            EXCEPT SELECT person_id FROM project_members WHERE project_id = f.project_id)",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// ID and name of the projects of each person.
async fn projects(db: &mut PgConnection) -> Result<HashMap<String, Vec<(String, String)>>> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT person_id, project_id, name FROM project_members JOIN projects USING (project_id) WHERE same_as IS NULL
         UNION SELECT owner_id, project_id, name FROM projects WHERE same_as IS NULL ORDER BY 1, 2",
    )
    .fetch_all(db)
    .await?;
    let mut projects: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for (person, project, name) in rows {
        projects.entry(person).or_default().push((project, name));
    }
    Ok(projects)
}

/// Copies the next ones with everything that hangs on them, or none of them.
async fn group(
    db: &mut PgConnection,
    projects: &HashMap<String, Vec<(String, String)>>,
) -> Result<usize> {
    let mut tx = db.begin().await?;
    let rows = sqlx::query(&format!(
        "SELECT to_jsonb(m) {WHOLE} AS record, m.owner_id,
                coalesce(u.fetched, 0) + coalesce(u.shown, 0) + coalesce(u.seen, 0) > 0 AS seen,
                coalesce(u.wrong, 0) > 0 OR EXISTS (SELECT 1 FROM usage_votes v WHERE v.memory_id = m.memory_id AND v.vote = 'wrong') AS wrong,
                ARRAY(SELECT e.kind FROM entities e WHERE e.memory_id = m.memory_id ORDER BY e.kind, e.name) AS kinds,
                ARRAY(SELECT e.name FROM entities e WHERE e.memory_id = m.memory_id ORDER BY e.kind, e.name) AS names
           FROM memories m LEFT JOIN usage u USING (memory_id) WHERE {LEFT}
          ORDER BY m.created_at, m.memory_id LIMIT {GROUP}"
    ))
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let codes = free_codes(&mut tx, rows.len()).await?;
    let (mut items, mut names) = (Vec::new(), Vec::new());
    for (row, code) in rows.iter().zip(codes) {
        let new = derive(row, projects)?;
        names.extend(
            new.names
                .iter()
                .map(|(kind, name)| json!({"code": code, "kind": kind, "name": name})),
        );
        let mut item = serde_json::to_value(&new).expect("the columns of a memory");
        item["code"] = code.into();
        items.push(item);
    }
    let items = Value::Array(items);
    sqlx::query(
        "INSERT INTO items (code, old_id, space_id, only_project, born_in, rule, for_role, answer, topic, more, instead_of,
                            proof, said_by, heard_from, state, state_reason, counts_from, counts_to, saved_by, device_id,
                            agent, answer_hash, created_at)
         SELECT n.code, m.memory_id,
                CASE WHEN m.chat_id_hash IS NOT NULL THEN (SELECT space_id FROM spaces WHERE chat_account = m.owner_id AND chat_hash = m.chat_id_hash)
                     WHEN m.scope = 'project' THEN 'in_' || m.project_id WHEN m.scope = 'global' THEN 'library' ELSE 'me_' || m.owner_id END,
                n.only_project, coalesce(m.project_id, n.only_project), n.rule, n.for_role, n.answer, n.topic, n.more, n.instead_of, n.proof,
                CASE WHEN n.rule THEN m.owner_id END, CASE WHEN n.rule THEN 'person' ELSE 'work' END, n.state, n.state_reason,
                m.created_at, CASE WHEN m.status IN ('superseded', 'forgotten') THEN greatest(m.status_changed_at, m.created_at)
                                   WHEN n.state = 'retired' THEN now() END,
                m.owner_id, m.device_id, m.save_agent, n.answer_hash, m.created_at
           FROM jsonb_to_recordset($1) AS n (code text, old_id text, only_project text, rule boolean, for_role text, answer text,
                                             topic text, more text, instead_of text[], proof text[], state text, state_reason text, answer_hash text)
           JOIN memories m ON m.memory_id = n.old_id",
    )
    .bind(&items)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO item_names (code, kind, name) SELECT * FROM jsonb_to_recordset($1) AS n (code text, kind text, name text)",
    )
    .bind(Value::Array(names))
    .execute(&mut *tx)
    .await?;
    let copied: Vec<&str> = items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["code"].as_str())
        .collect();
    // What agents wrote as other ways to ask for it. The derived ones are copies of its own text.
    sqlx::query(
        "INSERT INTO item_asks (code, kind, ask)
         SELECT i.code, 'copied', btrim(a.text) FROM items i JOIN memory_aliases a ON a.memory_id = i.old_id
          WHERE i.code = ANY($1) AND a.source = 'agent' AND char_length(btrim(a.text)) BETWEEN 3 AND 120
            AND a.ord IN (SELECT ord FROM memory_aliases WHERE memory_id = i.old_id AND source = 'agent' ORDER BY ord LIMIT 5)
          ORDER BY i.code, a.ord",
    )
    .bind(&copied)
    .execute(&mut *tx)
    .await?;
    sqlx::query(&format!(
        "INSERT INTO item_origin (code, old_id, record, links, aliases, names, votes, usage)
         SELECT i.code, m.memory_id, to_jsonb(m) {WHOLE},
           coalesce((SELECT jsonb_agg(to_jsonb(l) ORDER BY source_id, target_id, relation) FROM links l WHERE m.memory_id IN (l.source_id, l.target_id)), '[]'),
           coalesce((SELECT jsonb_agg(to_jsonb(a) - 'embedding' ORDER BY ord) FROM memory_aliases a WHERE a.memory_id = m.memory_id), '[]'),
           coalesce((SELECT jsonb_agg(to_jsonb(e) ORDER BY kind, name) FROM entities e WHERE e.memory_id = m.memory_id), '[]'),
           coalesce((SELECT jsonb_agg(to_jsonb(v) ORDER BY person_id, vote) FROM usage_votes v WHERE v.memory_id = m.memory_id), '[]'),
           coalesce((SELECT to_jsonb(u) FROM usage u WHERE u.memory_id = m.memory_id), '{{}}')
           FROM items i JOIN memories m ON m.memory_id = i.old_id WHERE i.code = ANY($1)"
    ))
    .bind(&copied)
    .execute(&mut *tx)
    .await?;
    // The old row comes out of its record again, column by column.
    let wrong: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT m.memory_id FROM memories m LEFT JOIN item_origin o ON o.old_id = m.memory_id
          WHERE m.memory_id = ANY($1) AND to_jsonb(jsonb_populate_record(NULL::memories, o.record)) {WHOLE} IS DISTINCT FROM to_jsonb(m) {WHOLE}"
    ))
    .bind(items.as_array().into_iter().flatten().filter_map(|item| item["old_id"].as_str()).collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await?;
    if !wrong.is_empty() {
        return Err(incomplete(&wrong));
    }
    tx.commit().await?;
    Ok(rows.len())
}

fn derive(row: &PgRow, projects: &HashMap<String, Vec<(String, String)>>) -> Result<New> {
    let old: Old = serde_json::from_value(row.get("record"))
        .map_err(|error| StoreError::Conflict(format!("a memory of 0.1 can't be read: {error}")))?;
    let kinds: Vec<String> = row.get("kinds");
    let names: Vec<String> = row.get("names");
    let none = Vec::new();
    let beside = Beside {
        names: kinds.into_iter().zip(names).collect(),
        seen: row.get("seen"),
        wrong: row.get("wrong"),
        projects: projects
            .get(row.get::<&str, _>("owner_id"))
            .unwrap_or(&none),
    };
    Ok(moved::item(&old, &beside))
}

async fn free_codes(db: &mut PgConnection, wanted: usize) -> Result<Vec<String>> {
    let mut free: Vec<String> = Vec::new();
    for length in [4, 4, 5, 5] {
        let names: Vec<String> = (0..wanted * 2).map(|_| code::new_code(length)).collect();
        let found: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT c FROM unnest($1::text[]) c
              WHERE NOT EXISTS (SELECT 1 FROM items WHERE code = c) AND NOT EXISTS (SELECT 1 FROM works WHERE code = c)",
        )
        .bind(&names)
        .fetch_all(&mut *db)
        .await?;
        free.extend(found);
        free.sort_unstable();
        free.dedup();
        if free.len() >= wanted {
            return Ok(free);
        }
    }
    Err(StoreError::Conflict(
        "the server has no free codes left for its memories".into(),
    ))
}

fn incomplete(memories: &[String]) -> StoreError {
    let first = memories.iter().take(3).cloned().collect::<Vec<_>>();
    StoreError::Conflict(format!(
        "{} memories of 0.1 weren't copied completely, such as {}",
        memories.len(),
        first.join(", ")
    ))
}

/// Each replaced one leads to the newest that took its place, unless that one is more private.
async fn follow(db: &mut PgConnection) -> Result<()> {
    sqlx::query(
        "WITH wide (kind, w) AS (VALUES ('me', 1), ('chat', 1), ('project', 2), ('team', 3), ('library', 4)),
              newest AS (SELECT DISTINCT ON (o.code) o.code, n.code AS next
                FROM links l JOIN items n ON n.old_id = l.source_id JOIN items o ON o.old_id = l.target_id
                JOIN spaces ns ON ns.space_id = n.space_id JOIN spaces os ON os.space_id = o.space_id
                JOIN wide nw ON nw.kind = ns.kind JOIN wide ow ON ow.kind = os.kind
               WHERE l.relation = 'supersedes' AND o.state = 'replaced' AND o.replaced_by IS NULL
                 AND (n.created_at, n.code) > (o.created_at, o.code) AND (n.space_id = o.space_id OR nw.w > ow.w)
               ORDER BY o.code, n.created_at DESC, n.code)
         UPDATE items i SET replaced_by = newest.next FROM newest WHERE i.code = newest.code",
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Only what somebody said in 0.1, and the same words twice. Near memories are never compared here.
async fn pairs(db: &mut PgConnection) -> Result<usize> {
    let found = sqlx::query(
        "WITH known AS (SELECT i.*, m.title, m.summary FROM items i JOIN memories m ON m.memory_id = i.old_id
                         WHERE i.state IN ('current', 'waiting', 'disputed')),
              said AS (SELECT CASE WHEN (a.created_at, a.code) < (b.created_at, b.code) THEN a.code ELSE b.code END AS older,
                              CASE WHEN (a.created_at, a.code) < (b.created_at, b.code) THEN b.code ELSE a.code END AS newer, 'said so in 0.1' AS sign
                         FROM links l JOIN known a ON a.old_id = l.source_id JOIN known b ON b.old_id = l.target_id
                        WHERE l.relation = 'contradicts' AND l.origin = 'agent'),
              same AS (SELECT lag(code) OVER (PARTITION BY space_id, only_project, lower(btrim(title)), lower(btrim(summary))
                                              ORDER BY created_at, code) AS older, code AS newer, 'same words' AS sign FROM known
                        WHERE state <> 'disputed'),
              both_ AS (SELECT older, newer, array_agg(DISTINCT sign) AS signs
                          FROM (SELECT * FROM said UNION ALL SELECT * FROM same WHERE older IS NOT NULL) x GROUP BY 1, 2)
         INSERT INTO pairs (pair_id, older, newer, signs) SELECT 'pair_' || md5(older || newer), older, newer, signs FROM both_
         ON CONFLICT DO NOTHING",
    )
    .execute(db)
    .await?;
    Ok(found.rows_affected() as usize)
}

/// The newest handoff of each project goes on as work, when it says what it is about.
async fn works(db: &mut PgConnection) -> Result<usize> {
    let rows = sqlx::query(&format!(
        "SELECT DISTINCT ON (m.owner_id, m.project_id) to_jsonb(m) {WHOLE} AS record, m.memory_id, m.owner_id
           FROM memories m JOIN items i ON i.old_id = m.memory_id JOIN item_log l ON l.code = i.code AND l.from_state IS NULL
          WHERE m.kind = 'handoff' AND m.status = 'active' AND l.reason = 'moved'
            AND l.at >= (SELECT substr(value, 7)::timestamptz FROM server_state WHERE key = '{STATE}')
          ORDER BY m.owner_id, m.project_id, m.updated_at DESC, m.memory_id"
    ))
    .fetch_all(&mut *db)
    .await?;
    let mut made = 0;
    for row in rows {
        let old: Old = serde_json::from_value(row.get("record")).unwrap_or_default();
        let Some(work) = moved::work(&old) else {
            continue;
        };
        let code = free_codes(db, 1).await?.remove(0);
        let done = sqlx::query(&format!(
            "INSERT INTO works (code, person_id, project_id, checkout, goal, next, open, dead_end, by_itself, began_at, updated_at)
             SELECT $2, m.owner_id, m.project_id,
                    CASE WHEN m.repo_branch <> '' THEN m.repo_branch || '@' || coalesce(nullif(m.repo_worktree, ''), 'before') ELSE m.memory_id END,
                    $3, $4, $5, $6, true, m.created_at, m.updated_at
               FROM memories m WHERE m.memory_id = $1 AND m.updated_at > now() - interval '{WORK_DAYS} days'
                AND NOT EXISTS (SELECT 1 FROM works w WHERE w.person_id = m.owner_id AND w.project_id IS NOT DISTINCT FROM m.project_id
                                   AND w.updated_at > m.updated_at)"
        ))
        .bind(row.get::<&str, _>("memory_id"))
        .bind(code)
        .bind(&work.goal)
        .bind(&work.next)
        .bind(&work.open)
        .bind(&work.dead_end)
        .execute(&mut *db)
        .await?;
        made += done.rows_affected() as usize;
    }
    Ok(made)
}

/// No old memory is missing. Else the server doesn't start, and `cairn up` goes back.
async fn complete(db: &mut PgConnection) -> Result<()> {
    let missing: Vec<String> = sqlx::query_scalar(
        "SELECT m.memory_id FROM memories m WHERE NOT starts_with(m.memory_id, 'mem_v2_')
            AND NOT EXISTS (SELECT 1 FROM items i JOIN item_origin o ON o.code = i.code WHERE i.old_id = m.memory_id) ORDER BY 1",
    )
    .fetch_all(db)
    .await?;
    if missing.is_empty() {
        Ok(())
    } else {
        Err(incomplete(&missing))
    }
}
