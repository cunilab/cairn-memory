use crate::embed::vector_text;
use crate::memory::{
    MEMORY_COLUMNS, MEMORY_SELECT, MEMORY_SELECT_WITH_DETAIL, SEARCH_VECTOR, agent_visible,
    collection_memory, memory_from_row, search_matches, searchable, visible,
};
use crate::skill::prompt_skill;
use crate::usage::{
    Lookup, SESSION_PUSH_LIMIT, SESSION_RECALL_BUDGET, SessionShown, already_shown, compact_shown,
    finish_push, repeat_error, unmuted,
};
use crate::view::PinSummary;
use crate::{Result, Store, StoreError};
use cairn_core::capture::{ChatContext, WorkContext, redact_sensitive_content};
use cairn_core::id::sha256_hex;
use cairn_core::memory::{
    Fields, Kind, Memory, PROVEN_HELPFUL, PROVEN_SAVES, Scope, Status, TrustLevel,
};
use cairn_core::process::embed::validate_vector;
use cairn_core::process::entities;
use cairn_core::process::entities::module_of;
use cairn_core::retrieve::brief::{
    BriefBudget, PERSONAL_PIN_QUOTA, PROJECT_PIN_QUOTA, PROMPT_MAX_BYTES, SessionBrief, card_age,
    l0_pin_fit, session_brief, topic_card, topic_notes,
};
use cairn_core::retrieve::command::{error_tail, first_error_line};
use cairn_core::retrieve::filter::{Filter, matches};
use cairn_core::retrieve::gate::{self, GateInput, PROMPT_RELEVANCE_MIN, SharedWords};
use cairn_core::retrieve::graph::{Graph, GraphFilter, build, node_cap};
use cairn_core::retrieve::hybrid::{CANDIDATES_PER_CHANNEL, POOL, fuse};
use cairn_core::retrieve::language::{content_words, is_indonesian};
use cairn_core::retrieve::pack::{Cards, Hit, pack, sort_best_first};
use cairn_core::retrieve::prompt::{named_preference, sentences};
use cairn_core::retrieve::rank::{adjust, adjust_with};
use serde::Serialize;
use sqlx::postgres::PgArguments;
use sqlx::query::Query;
use sqlx::{Postgres, Row, Transaction};
use std::collections::{HashMap, HashSet};

pub(crate) mod code_names;
use code_names::{CodeMatch, CodeQuery};

/// Fused hits whose neighbours are added to the candidate pool.
const NEIGHBOUR_SEEDS: usize = 32;
/// A paraphrase can qualify if both its full-note cosine and its independently embedded title
/// match. The coding gate includes a neighbouring job-scheduling question that passes this
/// full-note threshold but fails the title check.
const PARAPHRASE_COSINE_MIN: f32 = 0.41;
const PARAPHRASE_TITLE_LIMIT: usize = 3;
/// The proven and normal cases of Memory::trust, applied before any SQL limit.
pub(crate) const PUSH_TRUST: &str =
    "m.stale_cause IS NULL AND m.rank <> 'candidate' AND coalesce(u.wrong, 0) = 0";

/// L1 order: kind (rule, then preference, then the rest), then proven, then newest.
fn essential_order() -> String {
    format!(
        "ORDER BY CASE m.kind WHEN 'rule' THEN 0 WHEN 'preference' THEN 1 ELSE 2 END,
                  (m.proof_count >= {PROVEN_SAVES} OR coalesce(u.helpful, 0) >= {PROVEN_HELPFUL}) DESC,
                  m.updated_at DESC, m.memory_id"
    )
}

/// The ledger source of a brief the MCP server delivered at `initialize`.
const BRIEF_MCP_SOURCE: &str = "brief_mcp";

/// Who asks for a brief. The server reads MCP from the client kind of the request; only the
/// retry is a flag from the hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BriefFrom {
    /// A hook. With `compact` it repeats every card the session was shown.
    Hook,
    /// The MCP server: its cards are recorded as `brief_mcp`.
    Mcp,
    /// A hook asking again for a first brief that may not have reached its session: a compact
    /// brief that leaves out the cards MCP delivered.
    HookRetry,
    OrderedHook,
    OrderedHookRetry,
}

/// A candidate with the inputs of the relevance gate.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub memory: Memory,
    /// Cosine to the query vector; `None` without a query vector or a stored embedding.
    pub cosine: Option<f32>,
    /// Share of the query's lexemes the memory's text contains, 0.0..=1.0.
    pub coverage: f32,
    /// The words the query shares with the memory, weighted by rarity for prompt recall.
    shared: SharedWords,
    /// Shared words and cosine against each prompt sentence, in order; empty unless prompt recall
    /// passed sentences.
    sentences: Vec<(SharedWords, Option<f32>)>,
}

/// One word of a query: its stem in the stored English index, or both stems when the query is
/// Indonesian. Either one in a memory is a match.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Term {
    english: Option<String>,
    indonesian: Option<String>,
}

/// The words of a query, then of each prompt sentence. `weights` is empty unless prompt recall
/// asked for them.
#[derive(Default)]
struct QueryWords {
    texts: Vec<Vec<Term>>,
    indonesian: bool,
    weights: HashMap<Term, f32>,
}

impl QueryWords {
    fn shared(
        &self,
        text: usize,
        english: &HashSet<&str>,
        indonesian: &HashSet<&str>,
    ) -> SharedWords {
        let terms = &self.texts[text];
        let weight = |term: &Term| self.weights.get(term).copied().unwrap_or(1.0);
        let (mut count, mut found, mut total) = (0, 0.0, 0.0);
        for term in terms {
            total += weight(term);
            let has = |stem: &Option<String>, words: &HashSet<&str>| {
                stem.as_deref().is_some_and(|stem| words.contains(stem))
            };
            if has(&term.english, english) || has(&term.indonesian, indonesian) {
                count += 1;
                found += weight(term);
            }
        }
        if count == 0 {
            return SharedWords::default();
        }
        SharedWords {
            count,
            coverage: count as f32 / terms.len() as f32,
            weight: found / total,
        }
    }
}

/// One sentence of a prompt with its query vector (`None` without an embedding model).
type Sentence = (String, Option<Vec<f32>>);

/// One fused candidate before the gate: the numbers calibration reads (`bench.py --dump-scores`).
#[derive(Clone, Debug, Serialize)]
pub struct Trace {
    pub id: String,
    pub rrf: f32,
    pub relevance: f32,
    pub cosine: Option<f32>,
    pub coverage: f32,
    pub entity_hit: bool,
    pub kept: bool,
}

/// The Indonesian word stems of a memory; `memories_indonesian_idx` has the same expression.
const INDONESIAN_VECTOR: &str =
    "to_tsvector('indonesian', m.title || ' ' || m.summary || ' ' || m.reason)";
/// Rows counted to weigh one prompt word. A word this common says little either way.
const WORD_COUNT_CAP: i64 = 500;

/// Most rows one lexical leg reads before ranking (see `lexical_sql`).
pub const LEXICAL_MATCH_CAP: i64 = 2000;

/// Web reads use their own owner visibility. Agent reads also apply this chat boundary.
pub(crate) fn chat_visibility(alias: &str, parameter: usize) -> String {
    format!(
        " AND (CASE WHEN ${parameter}::text IS NULL THEN {alias}.chat_id_hash IS NULL
                 ELSE ({alias}.scope <> 'personal' OR {alias}.chat_id_hash = ${parameter})
                  AND ({alias}.scope <> 'project' OR EXISTS (
                    SELECT 1 FROM project_members pm
                     WHERE pm.project_id = {alias}.project_id AND pm.person_id = $1)) END)"
    )
}

pub(crate) fn chat_key(chat: Option<&ChatContext>) -> Option<&str> {
    chat.map(|chat| chat.chat_id_hash.as_str())
}

/// Facts from the current hook event. An absent fact fails a selector dimension that needs it.
/// A null `applies_when` still matches.
#[derive(Clone, Debug, Default)]
pub struct RecallFacts {
    pub path: Option<String>,
    pub command: Option<String>,
    pub agent: Option<String>,
}

/// Whitespace-normalized command fact. Empty input is an absent fact.
fn normalize_command_fact(command: Option<&str>) -> Option<String> {
    let command = command?;
    let normalized = command.split_whitespace().collect::<Vec<_>>().join(" ");
    (!normalized.is_empty()).then_some(normalized)
}

/// The request's project and kind, applied inside every channel's `WHERE` so the candidate pool
/// holds only memories the filter would keep. `cairn_core::retrieve::filter::matches` still runs
/// afterwards and is exact (it also reads a handoff's session, branch and worktree).
#[derive(Clone, Debug, Default)]
pub struct Narrow {
    /// A context or session was given: project memories must belong to `project`.
    pub scoped: bool,
    pub project: Option<String>,
    pub kind: Option<String>,
    prompt_session: Option<String>,
    chat: Option<ChatContext>,
    recorded_from: Option<i64>,
    recorded_to: Option<i64>,
    branch: Option<String>,
    version: Option<String>,
    projects: Vec<String>,
    /// Prompt recall only. Search leaves these empty, and its SQL does not bind them.
    fact_path: Option<String>,
    fact_command: Option<String>,
    fact_agent: Option<String>,
}

impl Narrow {
    pub const NONE: Narrow = Narrow {
        scoped: false,
        project: None,
        kind: None,
        prompt_session: None,
        chat: None,
        recorded_from: None,
        recorded_to: None,
        branch: None,
        version: None,
        projects: Vec::new(),
        fact_path: None,
        fact_command: None,
        fact_agent: None,
    };

    /// ` AND ...` over `alias`, numbering its binds from `$first`; empty when nothing narrows.
    fn chat_sql(&self, alias: &str, parameter: usize) -> String {
        if self.chat.is_none() {
            format!(" AND {alias}.chat_id_hash IS NULL")
        } else {
            chat_visibility(alias, parameter)
        }
    }

    fn sql(&self, alias: &str, person: &str, first: usize) -> String {
        if self.prompt_session.is_some() {
            // The brief lists a rule by its title. A prompt that matches it may still bring the whole
            // lesson, once, if its summary says more. A pin was in the brief with its summary.
            let session = first + 1;
            let fact_path = first + 2 + usize::from(self.chat.is_some());
            let fact_command = fact_path + 1;
            let fact_agent = fact_path + 2;
            return format!(
                " AND ({alias}.scope = 'personal'
                       OR ({alias}.scope = 'project' AND {alias}.project_id = ${first}))
                  AND {alias}.kind NOT IN ('handoff','status')
                  AND {alias}.status = 'active' AND {alias}.stale_cause IS NULL AND {alias}.rank <> 'candidate'
                  AND ({alias}.scope <> 'personal' OR NOT {alias}.applies_here OR {alias}.project_id IS NOT DISTINCT FROM ${first})
                  AND NOT EXISTS (SELECT 1 FROM usage u WHERE u.memory_id = {alias}.memory_id AND u.wrong > 0)
                  AND {}
                  AND NOT EXISTS (SELECT 1 FROM session_shown s
                       WHERE s.person_id = {person} AND s.session_id = ${session}
                         AND s.memory_id = {alias}.memory_id AND s.compacted_at IS NULL
                         AND ({alias}.pinned_at IS NOT NULL OR s.source NOT IN ('brief','brief_mcp')
                              OR rtrim(lower({alias}.summary), '. ') = rtrim(lower({alias}.title), '. '))){}
                  AND ({alias}.kind <> 'rule' OR NOT EXISTS (SELECT 1 FROM memory_sessions ms
                       WHERE ms.person_id = {person} AND ms.session_id = ${session}
                         AND ms.memory_id = {alias}.memory_id AND ms.role = 'saved'))
                  AND cairn_applies_when({alias}.applies_when, ${fact_path}, ${fact_command}, ${fact_agent})",
                unmuted(alias, person), self.chat_sql(alias, session + 1)
            );
        }
        let mut next = first;
        let mut out = String::new();
        if self.scoped {
            if self.projects.is_empty() {
                out += &format!(
                    " AND ({alias}.scope <> 'project' OR {alias}.project_id = ${next}::text)"
                );
                next += 1;
            } else {
                let extras = next + 1;
                out += &format!(
                    " AND ({alias}.scope <> 'project' OR {alias}.project_id = ${next}::text OR {alias}.project_id = ANY(${extras}))"
                );
                next += 2;
            }
        } else if !self.projects.is_empty() {
            out +=
                &format!(" AND ({alias}.scope <> 'project' OR {alias}.project_id = ANY(${next}))");
            next += 1;
        }
        if self.kind.is_some() {
            out += &format!(" AND {alias}.kind = ${next}::text");
            next += 1;
        }
        if self.recorded_from.is_some() {
            out += &format!(" AND EXTRACT(EPOCH FROM {alias}.created_at)::bigint >= ${next}");
            next += 1;
        }
        if self.recorded_to.is_some() {
            out += &format!(" AND EXTRACT(EPOCH FROM {alias}.created_at)::bigint <= ${next}");
            next += 1;
        }
        if self.branch.is_some() {
            out += &format!(" AND {alias}.repo_branch = ${next}");
            next += 1;
        }
        if self.version.is_some() {
            out += &format!(
                " AND position(${next} in lower({alias}.title || ' ' || {alias}.summary || ' ' || {alias}.reason || ' ' || {alias}.fields::text)) > 0"
            );
            next += 1;
        }
        out + &self.chat_sql(alias, next)
    }

    fn bind<'q>(
        &'q self,
        mut q: Query<'q, Postgres, PgArguments>,
    ) -> Query<'q, Postgres, PgArguments> {
        if let Some(session) = &self.prompt_session {
            q = q.bind(self.project.as_deref()).bind(session);
        } else if self.scoped {
            q = q.bind(self.project.as_deref());
            if !self.projects.is_empty() {
                q = q.bind(&self.projects);
            }
        } else if !self.projects.is_empty() {
            q = q.bind(&self.projects);
        }
        if self.prompt_session.is_none()
            && let Some(kind) = &self.kind
        {
            q = q.bind(kind.as_str());
        }
        if self.prompt_session.is_none() {
            if let Some(from) = self.recorded_from {
                q = q.bind(from);
            }
            if let Some(to) = self.recorded_to {
                q = q.bind(to);
            }
            if let Some(branch) = &self.branch {
                q = q.bind(branch);
            }
            if let Some(version) = &self.version {
                q = q.bind(version.to_lowercase());
            }
        }
        if let Some(key) = chat_key(self.chat.as_ref()) {
            q = q.bind(key);
        }
        if self.prompt_session.is_some() {
            q = q
                .bind(self.fact_path.as_deref())
                .bind(normalize_command_fact(self.fact_command.as_deref()))
                .bind(self.fact_agent.as_deref());
        }
        q
    }

    fn for_prompt(&mut self, session_id: &str, facts: &RecallFacts) {
        self.prompt_session = Some(session_id.to_owned());
        self.fact_path.clone_from(&facts.path);
        self.fact_command.clone_from(&facts.command);
        self.fact_agent.clone_from(&facts.agent);
    }
}

impl From<&Filter> for Narrow {
    fn from(f: &Filter) -> Self {
        Self {
            scoped: f.session_id.is_some() || f.context.is_some(),
            project: f.context.as_ref().and_then(|c| c.project_id.clone()),
            kind: f.kind.map(|k| k.as_str().to_owned()),
            prompt_session: None,
            chat: f.context.as_ref().and_then(|work| work.chat.clone()),
            recorded_from: f.recorded_from,
            recorded_to: f.recorded_to,
            branch: f.branch.clone(),
            version: f.version.clone(),
            projects: f.projects.clone(),
            fact_path: None,
            fact_command: None,
            fact_agent: None,
        }
    }
}

/// The fused candidates of one query, loaded with the gate inputs.
struct Pool {
    fused: Vec<(String, f32)>,
    entity_hits: HashSet<String>,
    code: HashMap<String, CodeMatch>,
    /// How many of the lexical, entity and semantic channels listed the id.
    channels: HashMap<String, u8>,
    by_id: HashMap<String, Candidate>,
}

/// One note the hook may inject when a file is first edited.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TopicNote {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub why: String,
    pub age: String,
}

/// The reply to `/session/topic`: notes for one or two memories, or a single card for more.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Topic {
    pub notes: Vec<TopicNote>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    #[serde(skip)]
    pub memory_ids: Vec<String>,
}

/// Candidate channels for hybrid search. Each returns `(memory_id, score)` for memories the
/// person may see; fusion is `cairn_core::retrieve::hybrid::fuse`.
impl Store {
    /// Every memory the person can see, with entities and links, as an `agent` or their console
    /// reads it. Step 5 replaces this for search.
    pub async fn visible_memories(&self, person_id: &str, agent: bool) -> Result<Vec<Memory>> {
        let scope = if agent {
            agent_visible("m", "$1")
        } else {
            visible("m", "$1")
        };
        let rows = sqlx::query(&format!(
            "{MEMORY_SELECT} WHERE {scope} ORDER BY m.updated_at DESC, m.memory_id DESC"
        ))
        .bind(person_id)
        .fetch_all(&self.pool)
        .await?;
        let mut memories = rows
            .iter()
            .map(memory_from_row)
            .collect::<Result<Vec<_>>>()?;
        self.attach(person_id, &mut memories, false, agent).await?;
        Ok(memories)
    }

    /// The project ids the person belongs to: the `$P` of every search predicate.
    pub async fn member_projects(&self, person_id: &str) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT project_id FROM project_members WHERE person_id = $1 ORDER BY project_id",
        )
        .bind(person_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Full-text channel (`memories_search_idx`): `websearch_to_tsquery('english', q)` with `&`
    /// read as `|` unless the query negates a word, so a partial match is a candidate; the gate
    /// measures its coverage. Score is `ts_rank_cd`.
    pub async fn lexical_candidates(
        &self,
        person_id: &str,
        projects: &[String],
        query: &str,
        limit: i64,
        narrow: &Narrow,
    ) -> Result<Vec<(String, f32)>> {
        self.lexical_candidates_in(person_id, projects, query, limit, narrow, false)
            .await
    }

    /// `expand` adds identifier parts to the any-term leg only. Explicit search uses it.
    /// Hooks do not: prompt recall stays on the original query.
    async fn lexical_candidates_in(
        &self,
        person_id: &str,
        projects: &[String],
        query: &str,
        limit: i64,
        narrow: &Narrow,
        expand: bool,
    ) -> Result<Vec<(String, f32)>> {
        let extra = if expand {
            cairn_core::retrieve::query::lexical_extras(query)
        } else {
            String::new()
        };
        scored(
            narrow
                .bind(
                    sqlx::query(&lexical_sql(narrow))
                        .bind(person_id)
                        .bind(query)
                        .bind(projects)
                        .bind(limit)
                        .bind(&extra),
                )
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// Entity channel: score is the number of matching entity names, via `entities_lookup_idx`.
    pub async fn entity_candidates(
        &self,
        person_id: &str,
        projects: &[String],
        names: &[String],
        limit: i64,
        narrow: &Narrow,
    ) -> Result<Vec<(String, f32)>> {
        scored(
            narrow
                .bind(
                    sqlx::query(&format!(
                        "SELECT e.memory_id, count(*)::float4 AS score
                           FROM entities e JOIN memories m ON m.memory_id = e.memory_id
                          WHERE e.name = ANY($2) AND {}{}
                          GROUP BY e.memory_id, m.created_at
                          ORDER BY score DESC, m.created_at DESC, e.memory_id LIMIT $4",
                        searchable("m", "$1", "$3"),
                        narrow.sql("m", "$1", 5)
                    ))
                    .bind(person_id)
                    .bind(names)
                    .bind(projects)
                    .bind(limit),
                )
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// Semantic channel: the nearest vectors by cosine through `memories_embedding_hnsw`, with the
    /// search rule in the same `WHERE`. pgvector's iterative index scan keeps reading the graph
    /// until `limit` rows pass it (or `max_scan_tuples`), so a person who owns 2 % of the rows
    /// still gets `limit` hits. `relaxed_order` may return near-ties out of order; the outer
    /// `ORDER BY` restores the exact order. Score is cosine similarity.
    pub async fn vector_candidates(
        &self,
        person_id: &str,
        projects: &[String],
        vector: &[f32],
        limit: i64,
        narrow: &Narrow,
    ) -> Result<Vec<(String, f32)>> {
        validate_vector(vector)?;
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "SELECT set_config('hnsw.iterative_scan', 'relaxed_order', true),
                    set_config('hnsw.ef_search', '100', true),
                    set_config('hnsw.max_scan_tuples', '20000', true)",
        )
        .execute(&mut *tx)
        .await?;
        let rows = narrow
            .bind(
                sqlx::query(&vector_sql(narrow))
                    .bind(person_id)
                    .bind(vector_text(vector))
                    .bind(projects)
                    .bind(limit),
            )
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        scored(rows)
    }
}

/// The lexical channel's statement; the plan test explains the same text. Two legs find the
/// matching rows, each capped at `LEXICAL_MATCH_CAP` before anything is ranked: the all-terms
/// leg (so a full match is never crowded out) and the any-term leg (partial matches). A word
/// found in most rows would otherwise make every row be ranked.
// shortcut: a capped leg keeps the first rows the bitmap yields (physical order), not the best;
// upgrade by ranking per rare lexeme if a corpus has >2,000 matches for its rarest term.
pub fn lexical_sql(narrow: &Narrow) -> String {
    let scope = searchable("m", "$1", "$3");
    let narrowed = narrow.sql("m", "$1", 6);
    let all = search_matches("q.all_terms");
    let any = search_matches("q.any_term");
    format!(
        "WITH q AS (
           SELECT w AS all_terms,
                  CASE WHEN $5::text = '' THEN
                         CASE WHEN strpos(w::text, '!') > 0 THEN w
                              ELSE replace(w::text, ' & ', ' | ')::tsquery END
                       ELSE
                         (CASE WHEN strpos(w::text, '!') > 0 THEN w
                               ELSE replace(w::text, ' & ', ' | ')::tsquery END
                          || websearch_to_tsquery('english', $5))
                  END AS any_term
             FROM websearch_to_tsquery('english', $2) AS w),
         hit AS MATERIALIZED (
           (SELECT m.memory_id FROM memories m, q
             WHERE {all} AND {scope}{narrowed} LIMIT {LEXICAL_MATCH_CAP})
           UNION
           (SELECT m.memory_id FROM memories m, q
             WHERE {any} AND {scope}{narrowed} LIMIT {LEXICAL_MATCH_CAP}))
         SELECT m.memory_id, ts_rank_cd({SEARCH_VECTOR}, q.any_term, 32)::float4 AS score
           FROM hit JOIN memories m USING (memory_id), q
          ORDER BY score DESC, m.created_at DESC, m.memory_id LIMIT $4"
    )
}

/// Memories that share an Indonesian stem in `$2` with the query. Same scope, cap and order as
/// `lexical_sql`.
fn indonesian_sql(narrow: &Narrow) -> String {
    let scope = searchable("m", "$1", "$3");
    let narrowed = narrow.sql("m", "$1", 5);
    format!(
        "WITH q AS (
           SELECT string_agg(plainto_tsquery('simple', stem)::text, ' | ')::tsquery AS terms
             FROM unnest($2::text[]) AS stem),
         hit AS MATERIALIZED (
           SELECT m.memory_id FROM memories m, q
            WHERE {INDONESIAN_VECTOR} @@ q.terms AND {scope}{narrowed} LIMIT {LEXICAL_MATCH_CAP})
         SELECT m.memory_id, ts_rank_cd({INDONESIAN_VECTOR}, q.terms, 32)::float4 AS score
           FROM hit JOIN memories m USING (memory_id), q
          ORDER BY score DESC, m.created_at DESC, m.memory_id LIMIT $4"
    )
}

/// Aliases are searched only when the 0.1.9 bench clears the ship rule. It did not (v2 weak 9/14,
/// not 14/14), so alias rows are stored while their embedding and search are paused. See `bench/aliases-0.1.9.md`.
pub const ALIASES_IN_SEARCH: bool = false;

/// The vector channel's statement; the plan test explains the same text.
pub fn vector_sql(narrow: &Narrow) -> String {
    let scope = searchable("m", "$1", "$3");
    let narrowed = narrow.sql("m", "$1", 5);
    let memory = format!(
        "SELECT m.memory_id, m.created_at, m.embedding <=> $2::vector AS dist
           FROM memories m
          WHERE m.embedding IS NOT NULL AND {scope}{narrowed}
          ORDER BY m.embedding <=> $2::vector
          LIMIT $4"
    );
    if !ALIASES_IN_SEARCH {
        return format!(
            "WITH c AS MATERIALIZED ({memory})
             SELECT memory_id, (1 - dist)::float4 AS score FROM c ORDER BY dist, created_at DESC, memory_id"
        );
    }
    format!(
        "WITH mem AS MATERIALIZED ({memory}),
              als AS MATERIALIZED (
                SELECT m.memory_id, m.created_at, a.embedding <=> $2::vector AS dist
                  FROM memory_aliases a
                  JOIN memories m ON m.memory_id = a.memory_id
                 WHERE a.embedding IS NOT NULL AND {scope}{narrowed}
                 ORDER BY a.embedding <=> $2::vector
                 LIMIT $4),
              best AS (
                SELECT memory_id, min(created_at) AS created_at, min(dist) AS dist
                  FROM (SELECT memory_id, created_at, dist FROM mem
                        UNION ALL
                        SELECT memory_id, created_at, dist FROM als) u
                 GROUP BY memory_id)
         SELECT memory_id, (1 - dist)::float4 AS score
           FROM best
          ORDER BY dist, created_at DESC, memory_id
          LIMIT $4"
    )
}

fn scored(rows: Vec<sqlx::postgres::PgRow>) -> Result<Vec<(String, f32)>> {
    rows.iter()
        .map(|r| Ok((r.try_get("memory_id")?, r.try_get("score")?)))
        .collect()
}

impl Store {
    /// The memories an agent reads by id, with entities and links. Unknown and hidden ids are absent.
    pub async fn memories_by_ids(&self, person_id: &str, ids: &[String]) -> Result<Vec<Memory>> {
        let rows = sqlx::query(&format!(
            "{MEMORY_SELECT_WITH_DETAIL} WHERE m.memory_id = ANY($2) AND {} AND m.chat_id_hash IS NULL",
            agent_visible("m", "$1")
        ))
        .bind(person_id)
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        let mut memories = rows
            .iter()
            .map(memory_from_row)
            .collect::<Result<Vec<_>>>()?;
        self.attach(person_id, &mut memories, false, true).await?;
        Ok(memories)
    }

    /// Hybrid search. Every candidate channel, the neighbour expansion and the final load apply
    /// the search rule (`searchable`), so no hit can come from another person's private memory;
    /// the vector channel applies it inside the index scan. Hits pass the relevance gate, are
    /// scored `relevance * (1 + adjust)` and packed under the diversity cap, `budget` tokens and `limit`.
    /// A search hit counts as seen. A get or a supersede counts as a fetch.
    pub async fn search(
        &self,
        person_id: &str,
        query: &str,
        vector: Option<&[f32]>,
        limit: usize,
        budget: usize,
        filter: &Filter,
    ) -> Result<Cards> {
        self.search_weighted(person_id, query, vector, limit, budget, filter, None)
            .await
    }

    /// The live search when `weights` is `None`. `Some((vote, proof))` recomputes that one order
    /// with those coefficients and does not mark the cards seen.
    #[allow(clippy::too_many_arguments)] // weights is the debug pair; a struct would only rename it
    pub async fn search_weighted(
        &self,
        person_id: &str,
        query: &str,
        vector: Option<&[f32]>,
        limit: usize,
        budget: usize,
        filter: &Filter,
        weights: Option<(f32, f32)>,
    ) -> Result<Cards> {
        self.search_ranked(
            person_id,
            query,
            vector,
            limit,
            budget,
            filter,
            weights,
            async |_, _, _| None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)] // title confirmation is provided by the model-owning server
    pub async fn search_ranked(
        &self,
        person_id: &str,
        query: &str,
        vector: Option<&[f32]>,
        limit: usize,
        budget: usize,
        filter: &Filter,
        weights: Option<(f32, f32)>,
        confirm: impl AsyncFnOnce(&str, Option<&str>, &[f32]) -> Option<bool>,
    ) -> Result<Cards> {
        let pool = self
            .candidate_pool(person_id, query, vector, filter, None, true)
            .await?;
        let mut hits = rank(&pool, filter, cairn_core::id::now_seconds(), query, weights);
        if let Some(vector) = vector
            && hits.iter().all(|hit| {
                let input = gate_input(&pool, &hit.memory.id, &pool.by_id[&hit.memory.id]);
                !input.entity_hit && input.coverage == 0.0
            })
            && let Some(candidate) = pool
                .fused
                .iter()
                .filter_map(|(id, _)| pool.by_id.get(id))
                .filter(|c| {
                    c.coverage == 0.0
                        && matches(&c.memory, filter)
                        && cairn_core::retrieve::filter::within_selectors(&c.memory, filter)
                        && c.cosine
                            .is_some_and(|cosine| cosine >= PARAPHRASE_COSINE_MIN)
                })
                .max_by(|a, b| {
                    a.cosine
                        .unwrap_or_default()
                        .total_cmp(&b.cosine.unwrap_or_default())
                })
            && let Some(verified) = confirm(
                &candidate.memory.title,
                candidate
                    .cosine
                    .filter(|&cosine| cosine >= gate::COSINE_STRONG)
                    .map(|_| candidate.memory.summary.as_str()),
                vector,
            )
            .await
        {
            hits.retain(|hit| verified && hit.memory.id == candidate.memory.id);
            if verified && hits.is_empty() {
                hits.push(Hit {
                    score: gate::relevance(&gate_input(&pool, &candidate.memory.id, candidate)),
                    memory: candidate.memory.clone(),
                    why: cairn_core::retrieve::query::match_reason(false, false, true, None),
                });
            }
        }
        if filter.recorded_from.is_none() && filter.recorded_to.is_none() {
            hits = self
                .current_versions(person_id, hits, filter, &pool.code)
                .await?;
        }
        hits = current_project_first(hits, filter);
        if !filter.projects.is_empty() {
            let exact_name = CodeQuery::is_exact(query);
            if exact_name
                || hits
                    .iter()
                    .any(|hit| pool.code.contains_key(&hit.memory.id))
            {
                let anchors = cairn_core::retrieve::query::exact_anchors(query);
                hits.sort_by_key(|hit| {
                    std::cmp::Reverse(code_match_order(&pool, hit, &anchors, exact_name))
                });
            }
        }
        if filter.kind == Some(Kind::Handoff) {
            hits = one_handoff_per_checkout(hits);
            if hits.is_empty() {
                hits.extend(self.newest_handoff(person_id, filter).await?);
            }
        }
        let cards = pack(&hits, limit, budget);
        if weights.is_none() {
            let ids: Vec<String> = cards.results.iter().map(|c| c.id.clone()).collect();
            self.mark_seen(&ids).await?;
        }
        Ok(cards)
    }

    /// Puts the current version in the place of each replaced memory, once. The old one matched the
    /// query, but its text is no longer true, and the new one may use other words. A chain with no
    /// current version the person can search, or whose current version was voted wrong, keeps its old
    /// card, labelled as before. A search by recorded time asks for history and skips this.
    /// What a forgotten newer version keeps away never gets here: see `kept_away`.
    async fn current_versions(
        &self,
        person_id: &str,
        hits: Vec<Hit>,
        filter: &Filter,
        code: &HashMap<String, CodeMatch>,
    ) -> Result<Vec<Hit>> {
        // A handoff is not replaced by the next one: it is the record of its session.
        let old: Vec<&str> = hits
            .iter()
            .filter(|hit| {
                hit.memory.status == Status::Superseded && hit.memory.kind != Kind::Handoff
            })
            .map(|hit| hit.memory.id.as_str())
            .collect();
        if old.is_empty() {
            return Ok(hits);
        }
        let pairs: Vec<(String, String)> = sqlx::query_as(
            "WITH RECURSIVE up(origin, id) AS (
                 SELECT id, id FROM unnest($1::text[]) AS id
                 UNION
                 SELECT up.origin, l.source_id
                   FROM up JOIN links l ON l.target_id = up.id AND l.relation = 'supersedes')
             SELECT DISTINCT ON (up.origin) up.origin, m.memory_id
               FROM up JOIN memories m ON m.memory_id = up.id
              WHERE m.status = 'active' AND m.stale_cause IS DISTINCT FROM 'feedback'
              ORDER BY up.origin, m.created_at DESC, m.memory_id",
        )
        .bind(&old)
        .fetch_all(&self.pool)
        .await?;
        let heads: Vec<String> = pairs.iter().map(|(_, head)| head.clone()).collect();
        // Only what the person may read comes back.
        let current: HashMap<String, Memory> = self
            .memories_by_ids(person_id, &heads)
            .await?
            .into_iter()
            .filter(|memory| {
                matches(memory, filter)
                    && cairn_core::retrieve::filter::within_selectors(memory, filter)
            })
            .map(|memory| (memory.id.clone(), memory))
            .collect();
        let head_of: HashMap<String, String> = pairs.into_iter().collect();
        let mut seen = HashSet::new();
        Ok(hits
            .into_iter()
            .map(|mut hit| {
                if let Some(memory) = head_of
                    .get(&hit.memory.id)
                    .and_then(|head| current.get(head))
                {
                    if code.contains_key(&hit.memory.id) {
                        hit.why = "code matched a previous version".to_owned();
                    }
                    hit.memory = memory.clone();
                }
                hit
            })
            .filter(|hit| seen.insert(hit.memory.id.clone()))
            .collect())
    }

    /// The card of a handoff search that matched nothing: the last useful handoff of this
    /// checkout or chat. A session start no longer lists it, and "where did we stop" shares no
    /// word with it. A handoff voted wrong is skipped. The checkout and every filter of the
    /// search narrow before the newest are read.
    ///
    /// The newest is the one of the latest session, not the latest row: a stopped distill job can
    /// write an old session's handoff late. A row counts by what its session had done when it was
    /// written: the session's end, or else its last capture until then. Work a resumed session
    /// has not handed over yet does not move its old handoff up. Without a known session, or
    /// once those captures are deleted, a row counts by when it was written.
    async fn newest_handoff(&self, person_id: &str, filter: &Filter) -> Result<Option<Hit>> {
        let Some(context) = filter
            .context
            .as_ref()
            .filter(|context| context.repository.is_some() || context.chat.is_some())
        else {
            return Ok(None);
        };
        let narrow = Narrow::from(filter);
        // A missing branch or worktree matches only a handoff that has none.
        let statement = format!(
            "{MEMORY_SELECT}
              WHERE {} AND m.owner_id = $1
                AND (m.chat_id_hash = $2 OR ($2::text IS NULL AND m.chat_id_hash IS NULL
                     AND m.repo = $3 AND m.repo_branch IS NOT DISTINCT FROM $4
                     AND m.repo_worktree IS NOT DISTINCT FROM $5
                     AND m.project_id IS NOT DISTINCT FROM $6))
                AND NOT EXISTS (SELECT 1 FROM usage w WHERE w.memory_id = m.memory_id AND w.wrong > 0){}
              ORDER BY COALESCE((
                  SELECT CASE WHEN s.ended_at <= m.created_at THEN s.ended_at
                              ELSE (SELECT max(o.captured_at) FROM observations o
                                     WHERE o.person_id = s.person_id AND o.session_id = s.session_id
                                       AND o.captured_at <= m.created_at)
                         END
                    FROM memory_sessions ms
                    JOIN sessions s ON s.person_id = ms.person_id AND s.session_id = ms.session_id
                   WHERE ms.memory_id = m.memory_id AND ms.person_id = m.owner_id
              ), m.created_at) DESC, m.created_at DESC, m.memory_id
              LIMIT 50",
            searchable(
                "m",
                "$1",
                "ARRAY(SELECT project_id FROM project_members WHERE person_id = $1)"
            ),
            narrow.sql("m", "$1", 7)
        );
        let query = sqlx::query(&statement)
            .bind(person_id)
            .bind(chat_key(context.chat.as_ref()))
            .bind(&context.repository)
            .bind(&context.branch)
            .bind(&context.worktree)
            .bind(&context.project_id);
        let rows = narrow.bind(query).fetch_all(&self.pool).await?;
        let memories = rows
            .iter()
            .map(memory_from_row)
            .collect::<Result<Vec<_>>>()?;
        // The rows are newest session first: take the first with content, else the newest.
        let useful = memories.iter().find(|memory| !handoff_is_thin(memory));
        Ok(useful.or(memories.first()).map(|memory| Hit {
            memory: memory.clone(),
            score: 0.0,
            why: "no match for the query: the last useful handoff".to_owned(),
        }))
    }

    /// Every fused candidate with its gate inputs and whether the gate keeps it, for calibration.
    pub async fn score_trace(
        &self,
        person_id: &str,
        query: &str,
        vector: Option<&[f32]>,
        filter: &Filter,
    ) -> Result<Vec<Trace>> {
        let pool = self
            .candidate_pool(person_id, query, vector, filter, None, true)
            .await?;
        Ok(pool
            .fused
            .iter()
            .filter_map(|(id, rrf)| {
                let c = pool.by_id.get(id)?;
                let input = gate_input(&pool, id, c);
                Some(Trace {
                    id: id.clone(),
                    rrf: *rrf,
                    relevance: gate::relevance(&input),
                    cosine: c.cosine,
                    coverage: input.coverage,
                    entity_hit: input.entity_hit,
                    kept: gate::keep(&input),
                })
            })
            .collect())
    }

    async fn candidate_pool(
        &self,
        person_id: &str,
        query: &str,
        vector: Option<&[f32]>,
        filter: &Filter,
        prompt_session: Option<(&str, &RecallFacts, &[Sentence])>,
        expand_lexical: bool,
    ) -> Result<Pool> {
        if query.trim().is_empty() {
            return Err(crate::StoreError::Validation(
                "query must not be empty".into(),
            ));
        }
        let projects = self.member_projects(person_id).await?;
        for id in &filter.projects {
            if !projects.iter().any(|have| have == id) {
                return Err(StoreError::Forbidden(format!("not a member of {id}")));
            }
        }
        let per_channel = CANDIDATES_PER_CHANNEL as i64;
        let mut narrow = Narrow::from(filter);
        if let Some((session, facts, _)) = prompt_session {
            narrow.for_prompt(session, facts);
        }
        let sentences = prompt_session.map_or(&[][..], |(_, _, sentences)| sentences);
        let words = self
            .query_words(
                person_id,
                &projects,
                query,
                sentences,
                prompt_session.is_some(),
            )
            .await?;
        // These independent reads use the same scope and statement snapshots as
        // the other channels. Neither keeps a checkout while waiting for the other.
        let (mut lexical, code) = tokio::try_join!(
            self.lexical_candidates_in(
                person_id,
                &projects,
                query,
                per_channel,
                &narrow,
                expand_lexical,
            ),
            async {
                if expand_lexical && !words.indonesian {
                    self.code_name_candidates(person_id, &projects, &narrow, query)
                        .await
                } else {
                    Ok(Vec::new())
                }
            },
        )?;
        if words.indonesian {
            let stems = self
                .indonesian_candidates(person_id, &projects, &words.texts[0], per_channel, &narrow)
                .await?;
            // A stem match says more here than an exact match on an Indonesian function word.
            lexical.retain(|(id, _)| !stems.iter().any(|(stem, _)| stem == id));
            lexical.splice(0..0, stems);
        }
        // Only names the query itself contains can pass the gate; the open files, symbols and
        // commands of the work context are one more ranked channel (closeness), never a pass.
        let names = entity_names(&[query], &WorkContext::default());
        let entity = if names.is_empty() {
            Vec::new()
        } else {
            self.entity_candidates(person_id, &projects, &names, per_channel, &narrow)
                .await?
        };
        let mut context_names = filter
            .context
            .as_ref()
            .map_or_else(Vec::new, |work| entity_names(&[], work));
        context_names.retain(|name| !names.contains(name));
        let near = if context_names.is_empty() {
            Vec::new()
        } else {
            self.entity_candidates(person_id, &projects, &context_names, per_channel, &narrow)
                .await?
        };
        let semantic = match vector {
            Some(vector) => {
                self.vector_candidates(person_id, &projects, vector, per_channel, &narrow)
                    .await?
            }
            None => Vec::new(),
        };
        let entity_hits: HashSet<String> = entity.iter().map(|(id, _)| id.clone()).collect();
        let channels = channel_bits([&lexical, &entity, &semantic]);
        let seeds = fuse(vec![
            lexical.clone(),
            entity.clone(),
            near.clone(),
            semantic.clone(),
        ]);
        let neighbours = self
            .neighbours(person_id, &projects, &seeds, &narrow)
            .await?;
        let mut fused = fuse(vec![lexical, entity, near, semantic, neighbours]);
        fused.truncate(POOL);
        // Add code matches after the usual pool and neighbour seeds are fixed.
        // An extra candidate cannot remove one of those candidates before the gate.
        if !code.is_empty() {
            let present: HashSet<&str> = fused.iter().map(|(id, _)| id.as_str()).collect();
            let extra = code
                .iter()
                .filter(|(id, _)| !present.contains(id.as_str()))
                .map(|(id, _)| (id.clone(), 0.0))
                .collect::<Vec<_>>();
            fused.extend(extra);
        }
        let code: HashMap<_, _> = code.into_iter().collect();
        let ids: Vec<String> = fused.iter().map(|(id, _)| id.clone()).collect();
        let by_id = self
            .load_candidates_inner(
                person_id,
                &projects,
                &ids,
                &words,
                vector,
                sentences,
                prompt_session.is_none(),
            )
            .await?
            .into_iter()
            .map(|c| (c.memory.id.clone(), c))
            .collect();
        Ok(Pool {
            fused,
            entity_hits,
            code,
            channels,
            by_id,
        })
    }

    /// The fused candidates as full memories, each with the relevance-gate inputs: the cosine to
    /// the query vector (`None` without a vector or an embedding) and the share of the query's
    /// lexemes the memory's text contains. Unknown and unsearchable ids are absent.
    pub async fn load_candidates(
        &self,
        person_id: &str,
        projects: &[String],
        ids: &[String],
        query: &str,
        vector: Option<&[f32]>,
    ) -> Result<Vec<Candidate>> {
        let words = self
            .query_words(person_id, projects, query, &[], false)
            .await?;
        self.load_candidates_inner(person_id, projects, ids, &words, vector, &[], true)
            .await
    }

    /// Splits the query and each prompt sentence into terms. With `weigh`, each term also gets a
    /// weight from how many of the person's searchable memories have it.
    async fn query_words(
        &self,
        person_id: &str,
        projects: &[String],
        query: &str,
        sentences: &[Sentence],
        weigh: bool,
    ) -> Result<QueryWords> {
        let indonesian = is_indonesian(query);
        let texts: Vec<String> = std::iter::once(query)
            .chain(sentences.iter().map(|(text, _)| text.as_str()))
            .map(|text| {
                if indonesian {
                    content_words(text)
                } else {
                    text.to_owned()
                }
            })
            .collect();
        let rows: Vec<(i64, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT s.ord, t.english, t.indonesian
               FROM unnest($1::text[]) WITH ORDINALITY AS s(text, ord)
              CROSS JOIN LATERAL (
                SELECT lexeme AS english, NULL::text AS indonesian
                  FROM unnest(to_tsvector('english', s.text)) WHERE NOT $2
                UNION
                SELECT (tsvector_to_array(to_tsvector('english', w)))[1],
                       (tsvector_to_array(to_tsvector('indonesian', w)))[1]
                  FROM unnest(string_to_array(s.text, ' ')) AS w WHERE $2) AS t
              WHERE t.english IS NOT NULL OR t.indonesian IS NOT NULL
              ORDER BY s.ord, t.english, t.indonesian",
        )
        .bind(&texts)
        .bind(indonesian)
        .fetch_all(&self.pool)
        .await?;
        let mut words = QueryWords {
            texts: vec![Vec::new(); texts.len()],
            indonesian,
            weights: HashMap::new(),
        };
        for (ord, english, indonesian) in rows {
            words.texts[ord as usize - 1].push(Term {
                english,
                indonesian,
            });
        }
        if weigh {
            // The sentences hold no word that the whole prompt lacks.
            let terms = &words.texts[0];
            let (total, counts): (i64, Vec<i64>) = sqlx::query_as(&format!(
                "SELECT (SELECT count(*) FROM memories m WHERE {scope}),
                        (SELECT coalesce(array_agg(n ORDER BY t.ord), '{{}}')
                           FROM unnest($3::text[], $4::text[]) WITH ORDINALITY AS t(english, indonesian, ord)
                          CROSS JOIN LATERAL (
                            SELECT count(*) AS n FROM (
                              SELECT 1 FROM memories m
                               WHERE ({english} OR {INDONESIAN_VECTOR} @@ plainto_tsquery('simple', t.indonesian))
                                 AND {scope} LIMIT {WORD_COUNT_CAP}) AS has) AS c)",
                scope = searchable("m", "$1", "$2"),
                english = search_matches("plainto_tsquery('simple', t.english)"),
            ))
            .bind(person_id)
            .bind(projects)
            .bind(terms.iter().map(|term| term.english.as_deref()).collect::<Vec<_>>())
            .bind(terms.iter().map(|term| term.indonesian.as_deref()).collect::<Vec<_>>())
            .fetch_one(&self.pool)
            .await?;
            words.weights = terms
                .iter()
                .cloned()
                .zip(
                    counts
                        .iter()
                        .map(|&with_word| gate::word_weight(total, with_word)),
                )
                .collect();
        }
        Ok(words)
    }

    /// The full-text channel for an Indonesian query, on Indonesian stems.
    async fn indonesian_candidates(
        &self,
        person_id: &str,
        projects: &[String],
        terms: &[Term],
        limit: i64,
        narrow: &Narrow,
    ) -> Result<Vec<(String, f32)>> {
        let stems: Vec<&str> = terms
            .iter()
            .filter_map(|term| term.indonesian.as_deref())
            .collect();
        scored(
            narrow
                .bind(
                    sqlx::query(&indonesian_sql(narrow))
                        .bind(person_id)
                        .bind(&stems)
                        .bind(projects)
                        .bind(limit),
                )
                .fetch_all(&self.pool)
                .await?,
        )
    }

    #[allow(clippy::too_many_arguments)] // the sentences ride the same query; a struct would only rename them
    async fn load_candidates_inner(
        &self,
        person_id: &str,
        projects: &[String],
        ids: &[String],
        words: &QueryWords,
        vector: Option<&[f32]>,
        sentences: &[Sentence],
        with_attachments: bool,
    ) -> Result<Vec<Candidate>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        // The gate sees the best of the memory's own vector and its aliases' (`least` skips NULLs).
        let nearest = |vector: &str| {
            if ALIASES_IN_SEARCH {
                format!(
                    "least(m.embedding <=> {vector},
                       (SELECT min(a.embedding <=> {vector}) FROM memory_aliases a
                         WHERE a.memory_id = m.memory_id AND a.embedding IS NOT NULL))"
                )
            } else {
                format!("(m.embedding <=> {vector})")
            }
        };
        let cosine = format!(
            "CASE WHEN $3::vector IS NULL THEN NULL ELSE (1 - {})::float4 END",
            nearest("$3::vector")
        );
        // The cosine for each prompt sentence ($5 vectors, '' for none), in sentence order.
        let sentence_cosine = nearest("v.t::vector");
        let rows = sqlx::query(&format!(
            "{MEMORY_COLUMNS},
                    {cosine} AS cosine,
                    tsvector_to_array({SEARCH_VECTOR}) AS english_words,
                    CASE WHEN $6 THEN tsvector_to_array({INDONESIAN_VECTOR}) ELSE '{{}}' END AS indonesian_words,
                    (SELECT coalesce(array_agg(CASE WHEN v.t = '' THEN NULL
                              ELSE (1 - {sentence_cosine})::float4 END ORDER BY v.ord), '{{}}')
                       FROM unnest($5::text[]) WITH ORDINALITY AS v(t, ord)) AS sentence_cosine
               FROM memories m LEFT JOIN usage u ON u.memory_id = m.memory_id
              WHERE m.memory_id = ANY($2) AND {}",
            searchable("m", "$1", "$4")
        ))
        .bind(person_id)
        .bind(ids)
        .bind(vector.map(vector_text))
        .bind(projects)
        .bind(
            sentences
                .iter()
                .map(|(_, vector)| vector.as_deref().map(vector_text).unwrap_or_default())
                .collect::<Vec<_>>(),
        )
        .bind(words.indonesian)
        .fetch_all(&self.pool)
        .await?;
        let (sources, mut memories): (Vec<_>, Vec<_>) = rows
            .iter()
            .filter_map(|row| {
                collection_memory(row)
                    .map(|memory| memory.map(|memory| (row, memory)))
                    .transpose()
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .unzip();
        if with_attachments {
            self.attach(person_id, &mut memories, false, true).await?;
        }
        sources
            .into_iter()
            .zip(memories)
            .map(|(row, memory)| {
                let cosine: Vec<Option<f32>> = row.try_get("sentence_cosine")?;
                let english: Vec<String> = row.try_get("english_words")?;
                let indonesian: Vec<String> = row.try_get("indonesian_words")?;
                let english = english.iter().map(String::as_str).collect();
                let indonesian = indonesian.iter().map(String::as_str).collect();
                let shared = words.shared(0, &english, &indonesian);
                Ok(Candidate {
                    memory,
                    cosine: row.try_get("cosine")?,
                    coverage: shared.coverage,
                    shared,
                    sentences: cosine
                        .into_iter()
                        .enumerate()
                        .map(|(i, cosine)| (words.shared(i + 1, &english, &indonesian), cosine))
                        .collect(),
                })
            })
            .collect()
    }

    /// One hop from the fused seeds over `links`: each linked memory the person can search gets
    /// the summed score of its seeds, as a ranked channel. An automatic `relates` link is left
    /// out. Every other relation stays, and so does a `relates` link a person or an agent recorded.
    pub async fn neighbours(
        &self,
        person_id: &str,
        projects: &[String],
        seeds: &[(String, f32)],
        narrow: &Narrow,
    ) -> Result<Vec<(String, f32)>> {
        if seeds.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<String> = seeds
            .iter()
            .take(NEIGHBOUR_SEEDS)
            .map(|(id, _)| id.clone())
            .collect();
        let rows = narrow
            .bind(
                sqlx::query(&format!(
                    "SELECT l.source_id, l.target_id FROM links l
                       JOIN memories n ON n.memory_id = CASE WHEN l.source_id = ANY($2) THEN l.target_id ELSE l.source_id END
                      WHERE (l.source_id = ANY($2) OR l.target_id = ANY($2))
                        AND NOT (l.origin = 'auto' AND l.relation = 'relates') AND {}{}
                      ORDER BY n.created_at DESC, n.memory_id, l.source_id, l.target_id",
                    searchable("n", "$1", "$3"),
                    narrow.sql("n", "$1", 4)
                ))
                .bind(person_id)
                .bind(&ids)
                .bind(projects),
            )
            .fetch_all(&self.pool)
            .await?;
        let score: HashMap<&str, f32> = seeds.iter().map(|(id, s)| (id.as_str(), *s)).collect();
        let mut sum: HashMap<String, f32> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for row in &rows {
            let (source, target): (String, String) =
                (row.try_get("source_id")?, row.try_get("target_id")?);
            for (seed, other) in [(&source, &target), (&target, &source)] {
                if let Some(s) = score.get(seed.as_str())
                    && ids.contains(seed)
                {
                    if !sum.contains_key(other) {
                        order.push(other.clone());
                    }
                    *sum.entry(other.clone()).or_default() += s;
                }
            }
        }
        // First-seen order (newest neighbour first, not link creation time, which depends on job
        // timing), so equal sums keep a stable rank.
        Ok(order
            .into_iter()
            .filter(|id| !ids.contains(id))
            .map(|id| {
                let total = sum[&id];
                (id, total)
            })
            .collect())
    }

    pub async fn push_budget_spent(&self, person_id: &str, session_id: &str) -> Result<bool> {
        let shown: i64 = sqlx::query_scalar(&format!(
            "SELECT count(*) FROM ({SESSION_RECALL_BUDGET}) shown"
        ))
        .bind(person_id)
        .bind(session_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(shown >= SESSION_PUSH_LIMIT as i64)
    }

    /// Automatic prompt recall shares the hybrid candidates and scoring, without marking a fetch.
    /// A prompt event carries the agent only.
    pub async fn prompt_recall(
        &self,
        person_id: &str,
        session_id: &str,
        context: WorkContext,
        prompt: &str,
        vector: Option<&[f32]>,
    ) -> Result<(String, bool)> {
        let sentences = sentences(prompt);
        let sentences: Vec<Sentence> = if sentences.len() > 1 {
            sentences
                .into_iter()
                .map(|s| (s.to_owned(), None))
                .collect()
        } else {
            Vec::new()
        };
        self.prompt_recall_in(
            person_id, session_id, context, prompt, vector, &sentences, None,
        )
        .await
    }

    /// `sentences` are the prompt's scorable sentences with their vectors, or none when the
    /// prompt has fewer than two. A note's relevance is the best of the whole prompt and each
    /// sentence, so an added instruction or a long paste does not dilute a matching question.
    #[allow(clippy::too_many_arguments)] // the route threads the prompt, its vector and its sentences; a struct would only rename them
    pub async fn prompt_recall_in(
        &self,
        person_id: &str,
        session_id: &str,
        context: WorkContext,
        prompt: &str,
        vector: Option<&[f32]>,
        sentences: &[Sentence],
        agent: Option<&str>,
    ) -> Result<(String, bool)> {
        self.prompt_recall_with_semantics(
            person_id,
            session_id,
            context,
            prompt,
            vector,
            sentences,
            agent,
            PROMPT_MAX_BYTES,
            async |titles| Some(vec![false; titles.len()]),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)] // semantic verification is supplied by the model-owning server
    pub async fn prompt_recall_with_semantics(
        &self,
        person_id: &str,
        session_id: &str,
        context: WorkContext,
        prompt: &str,
        vector: Option<&[f32]>,
        sentences: &[Sentence],
        agent: Option<&str>,
        max_bytes: usize,
        verify_titles: impl AsyncFnOnce(&[(&str, &[f32])]) -> Option<Vec<bool>>,
    ) -> Result<(String, bool)> {
        let facts = RecallFacts {
            agent: agent.map(str::to_owned),
            ..RecallFacts::default()
        };
        let filter = Filter {
            context: Some(context.clone()),
            ..Filter::default()
        };
        // The ranking below reads each note's text, before the ledger lock.
        let read_at: String = sqlx::query_scalar("SELECT clock_timestamp()::text")
            .fetch_one(&self.pool)
            .await?;
        let pool = self
            .candidate_pool(
                person_id,
                prompt,
                vector,
                &filter,
                Some((session_id, &facts, sentences)),
                false,
            )
            .await?;
        let now = cairn_core::id::now_seconds();
        let mut ranked = Vec::new();
        let mut paraphrases = Vec::new();
        for (id, _) in &pool.fused {
            let Some(candidate) = pool.by_id.get(id) else {
                continue;
            };
            let memory = &candidate.memory;
            if memory.status != Status::Active
                || memory.stale_cause.is_some()
                || !matches!(memory.trust().0, TrustLevel::Normal | TrustLevel::Proven)
            {
                continue;
            }
            let input = gate_input(&pool, id, candidate);
            let named = (memory.kind == Kind::Preference
                || (memory.kind == Kind::Rule && memory.scope == Scope::Personal))
                .then(|| named_preference(prompt, &memory.title, &memory.summary))
                .flatten();
            // Only a note that fits very well is ranked: a looser one must neither push it out
            // nor stand in the way of a confirmed paraphrase.
            let mut fits = named.is_some();
            let relevance = if named.is_some() {
                Some(gate::relevance(&input).max(gate::ENTITY_RELEVANCE))
            } else {
                let each = candidate.sentences.iter().zip(sentences).map(
                    |(&(shared, cosine), (_, vector))| {
                        let input = GateInput {
                            entity_hit: false,
                            coverage: shared.coverage,
                            cosine,
                        };
                        (input, shared, vector.as_deref())
                    },
                );
                let mut best_paraphrase = None;
                let relevance = std::iter::once((input, candidate.shared, vector))
                    .chain(each)
                    .filter_map(|(input, shared, vector)| {
                        // Whatever the words in common: sharing one must not be worse than none.
                        if let (Some(cosine), Some(vector)) = (input.cosine, vector)
                            && cosine >= PARAPHRASE_COSINE_MIN
                            && best_paraphrase.is_none_or(|(best, _)| cosine > best)
                        {
                            best_paraphrase = Some((cosine, vector));
                        }
                        fits |= gate::prompt_fits_well(&input, shared);
                        gate::prompt_relevance(&input, shared)
                    })
                    .max_by(f32::total_cmp);
                if let Some((cosine, vector)) = best_paraphrase {
                    paraphrases.push((cosine, memory, vector));
                }
                relevance
            };
            if let Some(relevance) = relevance.filter(|_| fits) {
                ranked.push((relevance * (1.0 + adjust(memory, &context, now)), memory));
            }
        }
        if ranked.is_empty() && !paraphrases.is_empty() {
            paraphrases.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
            paraphrases.truncate(PARAPHRASE_TITLE_LIMIT);
            let titles: Vec<_> = paraphrases
                .iter()
                .map(|(_, memory, vector)| (memory.title.as_str(), *vector))
                .collect();
            let index = match verify_titles(&titles).await {
                Some(matches) => matches.into_iter().position(|matched| matched),
                // Whole-note cosine must clear the push floor when the title is unavailable.
                None => (paraphrases[0].0 >= PROMPT_RELEVANCE_MIN).then_some(0),
            };
            if let Some(&(cosine, memory, _)) = index.and_then(|i| paraphrases.get(i)) {
                ranked.push((cosine, memory));
            }
        }
        if ranked.is_empty() && context.chat.is_some() {
            return Ok((String::new(), false));
        }
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));

        // Rank outside the lock, then recheck the session ledger and mute state before committing.
        let mut tx = self.pool.begin().await?;
        let session = Some(session_id);
        let shown = already_shown(&mut tx, person_id, session).await?;
        let remaining = SESSION_PUSH_LIMIT.saturating_sub(shown.recall_count);
        if remaining == 0 {
            return Ok((String::new(), true));
        }
        let ids: Vec<_> = ranked.iter().map(|(_, memory)| &memory.id).collect();
        let mut narrow = Narrow::from(&filter);
        narrow.for_prompt(session_id, &facts);
        let statement = format!(
            "SELECT m.memory_id FROM memories m WHERE m.memory_id = ANY($2) AND {}{}",
            visible("m", "$1"),
            narrow.sql("m", "$1", 3)
        );
        let rows = narrow
            .bind(sqlx::query(&statement).bind(person_id).bind(ids))
            .fetch_all(&mut *tx)
            .await?;
        let eligible: HashSet<String> = rows
            .iter()
            .map(|row| row.try_get("memory_id"))
            .collect::<std::result::Result<_, sqlx::Error>>()?;
        // What this session may see; the best of them is the card, or its equal that was used.
        ranked.retain(|(_, memory)| {
            eligible.contains(&memory.id) && !shown.withheld.contains(&memory.id)
        });
        let chosen = most_used_of_equals(&mut tx, person_id, &ranked).await?;
        // A skill hint takes the place only when no memory fits.
        let skill = if chosen.is_none()
            && context.chat.is_none()
            && !shown.ids.iter().any(|id| id.starts_with("skill_"))
        {
            prompt_skill(&mut tx, prompt, PROMPT_RELEVANCE_MIN).await?
        } else {
            None
        };
        let prompt_note = cairn_core::retrieve::brief::prompt_note;
        let mut ids = Vec::new();
        let text = if let Some(memory) = chosen {
            let age = card_age(memory.created_at, now);
            let note = (
                memory.id.as_str(),
                memory.title.as_str(),
                memory.summary.as_str(),
                "",
                age.as_str(),
            );
            let text = prompt_note(note, max_bytes);
            if !text.is_empty() {
                ids.push(memory.id.clone());
            }
            text
        } else if let Some((id, title, description)) = &skill {
            let title = format!("Skill: {title}");
            let note = (
                "",
                title.as_str(),
                description.as_str(),
                "matches your prompt",
                "",
            );
            let text = prompt_note(note, max_bytes);
            if !text.is_empty() {
                sqlx::query("INSERT INTO session_skill_shown (person_id, session_id, skill_id) VALUES ($1, $2, $3)")
                    .bind(person_id)
                    .bind(session_id)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
            }
            text
        } else {
            return Ok((String::new(), false));
        };
        let last_slot = !text.is_empty() && remaining == 1;
        finish_push(tx, person_id, session, "prompt", &ids, &read_at).await?;
        Ok((text, last_slot))
    }

    /// The session brief reserves only the cards it renders.
    /// Brief cards count for deduplication and usage, not against `SESSION_PUSH_LIMIT`.
    pub async fn brief(
        &self,
        person_id: &str,
        context: &WorkContext,
        session_id: Option<&str>,
        budget: BriefBudget,
    ) -> Result<SessionBrief> {
        self.brief_for(person_id, context, session_id, budget, false)
            .await
    }

    /// `compact` restores eligible cards and prepends this session's work card within its own cap.
    pub async fn brief_for(
        &self,
        person_id: &str,
        context: &WorkContext,
        session_id: Option<&str>,
        budget: BriefBudget,
        compact: bool,
    ) -> Result<SessionBrief> {
        self.brief_from(
            person_id,
            context,
            session_id,
            budget,
            compact,
            BriefFrom::Hook,
        )
        .await
    }

    pub async fn brief_from(
        &self,
        person_id: &str,
        context: &WorkContext,
        session_id: Option<&str>,
        budget: BriefBudget,
        compact: bool,
        from: BriefFrom,
    ) -> Result<SessionBrief> {
        let card = if compact {
            match session_id {
                Some(id) => {
                    let observations = self.session_observations(person_id, id).await?;
                    cairn_core::process::distill::compaction_card(&observations)
                }
                None => None,
            }
        } else {
            None
        };
        let mut tx = self.pool.begin().await?;
        // A retry asks again for a first brief. Only a real compaction drops the earlier cards.
        if compact
            && matches!(from, BriefFrom::Hook | BriefFrom::OrderedHook)
            && let Some(session_id) = session_id
        {
            compact_shown(&mut tx, person_id, session_id).await?;
        }
        let SessionShown {
            ids: shown,
            withheld,
            at,
            ..
        } = already_shown(&mut tx, person_id, session_id).await?;
        if !matches!(from, BriefFrom::OrderedHook | BriefFrom::OrderedHookRetry)
            && let Some(session_id) = session_id
        {
            sqlx::query(
                // Ten seconds back: a rule whose save began before this brief and committed after
                // its query has an older `created_at`. The session ledger drops any repeat.
                "UPDATE sessions SET rule_recall_after = now() - interval '10 seconds'
                 WHERE person_id = $1 AND session_id = $2 AND rule_recall_after IS NULL",
            )
            .bind(person_id)
            .bind(session_id)
            .execute(&mut *tx)
            .await?;
        }
        // A retried first brief repeats what hooks reserved but never showed, not what MCP delivered.
        let delivered_by_mcp: Vec<String> = match session_id {
            Some(id) if matches!(from, BriefFrom::HookRetry | BriefFrom::OrderedHookRetry) => {
                sqlx::query_scalar(
                    "SELECT memory_id FROM session_shown
                      WHERE person_id = $1 AND session_id = $2 AND source = 'brief_mcp'",
                )
                .bind(person_id)
                .bind(id)
                .fetch_all(&mut *tx)
                .await?
            }
            _ => Vec::new(),
        };
        let (mut excluded, previously_shown) = if compact {
            (delivered_by_mcp, shown)
        } else {
            (shown, Vec::new())
        };
        excluded.extend(withheld);

        let visible = visible("m", "$1");
        let project = "(m.scope = 'project' AND m.project_id = $2 AND EXISTS (
            SELECT 1 FROM project_members pm WHERE pm.project_id = $2 AND pm.person_id = $1))";
        let personal = "(m.scope = 'personal' AND m.owner_id = $1
            AND (NOT m.applies_here OR m.project_id IS NOT DISTINCT FROM $2))";
        let pins = fetch_brief_pins(
            &mut *tx,
            person_id,
            context.project_id.as_deref(),
            &excluded,
            context.chat.as_ref(),
        )
        .await?;
        excluded.extend(pins.iter().map(|pin| pin.id.clone()));

        let unmuted = unmuted("m", "$1");
        // The handoff and the re-learned notes below are not listed. They are read so that the
        // brief is never longer than 0.1.24 made it: see `session_brief`.
        let mut handoff = if context.repository.is_some() || context.chat.is_some() {
            let rows = sqlx::query(&format!(
                "{MEMORY_SELECT}
                  WHERE {visible} AND {PUSH_TRUST} AND {unmuted} AND m.kind = 'handoff' AND m.owner_id = $1
                    AND (m.chat_id_hash = $6 OR ($6::text IS NULL AND m.chat_id_hash IS NULL
                         AND m.repo = $3 AND m.repo_branch IS NOT DISTINCT FROM $4 AND m.repo_worktree IS NOT DISTINCT FROM $5))
                    AND ($6::text IS NOT NULL OR m.project_id IS NOT DISTINCT FROM $2)
                  ORDER BY m.created_at DESC, m.memory_id LIMIT 50"
            ))
            .bind(person_id)
            .bind(&context.project_id)
            .bind(&context.repository)
            .bind(&context.branch)
            .bind(&context.worktree)
            .bind(context.chat.as_ref().map(|chat| chat.chat_id_hash.as_str()))
            .fetch_all(&mut *tx)
            .await?;
            let rows = rows
                .iter()
                .map(memory_from_row)
                .collect::<Result<Vec<_>>>()?;
            preferred_handoff(&rows)
                .filter(|row| row.pinned_at.is_none())
                .map(|row| row.id.clone())
        } else {
            None
        };
        // A handoff distilled from this same session is the older copy of the card.
        if compact && let (Some(session_id), Some(id)) = (session_id, handoff.as_deref()) {
            let same: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                    SELECT 1 FROM memory_sessions ms
                    JOIN memories m ON m.memory_id = ms.memory_id
                   WHERE ms.person_id = $1 AND ms.session_id = $2 AND ms.memory_id = $3
                     AND ms.role = 'distilled' AND m.kind = 'handoff')",
            )
            .bind(person_id)
            .bind(session_id)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            if same {
                handoff = None;
            }
        }
        // Every visible rule is loaded so the overflow count includes the ones past the byte cap.
        let essentials = sqlx::query(&format!(
            "{MEMORY_SELECT}
              WHERE {visible} AND {PUSH_TRUST} AND {unmuted} AND m.pinned_at IS NULL AND m.memory_id <> ALL($4)
                {} AND (m.memory_id = $5 OR (m.status = 'active' AND (
                    ({personal} AND m.kind IN ('preference','rule'))
                    OR ({project} AND m.kind = 'rule')
                    OR (({personal} OR {project}) AND m.kind IN ('decision','gotcha','fact','procedure')
                        AND m.proof_count >= {PROVEN_SAVES})
                    OR (({personal} OR {project}) AND m.kind = 'status'
                        AND (m.repo_branch IS NULL OR m.repo_branch = $3
                             OR coalesce(m.repo_branch = (SELECT default_branch FROM projects WHERE project_id = $2),
                                         m.repo_branch IN ('main','master')))))))
              {}",
            chat_visibility("m", 6), essential_order()
        ))
        .bind(person_id)
        .bind(&context.project_id)
        .bind(&context.branch)
        .bind(&excluded)
        .bind(handoff)
        .bind(chat_key(context.chat.as_ref()))
        .fetch_all(&mut *tx)
        .await?;
        let essentials = essentials
            .iter()
            .map(memory_from_row)
            .collect::<Result<Vec<_>>>()?;
        let mut brief = session_brief(
            &pins,
            &essentials,
            cairn_core::id::now_seconds(),
            usize::MAX,
            budget,
        );
        let new_ids;
        let record_ids = if compact {
            brief.text = cairn_core::process::distill::restored_text(&brief.text, card.as_deref());
            new_ids = brief
                .memory_ids
                .iter()
                .filter(|id| !previously_shown.contains(id))
                .cloned()
                .collect();
            &new_ids
        } else {
            &brief.memory_ids
        };
        finish_push(
            tx,
            person_id,
            session_id,
            if from == BriefFrom::Mcp {
                BRIEF_MCP_SOURCE
            } else {
                Lookup::Brief.as_str()
            },
            record_ids,
            &at,
        )
        .await?;
        Ok(brief)
    }

    /// Pin quota usage and how many active/stale pins currently fit in L0 for the console.
    pub async fn pin_summary(
        &self,
        person_id: &str,
        project_id: Option<&str>,
    ) -> Result<PinSummary> {
        if let Some(pid) = project_id
            && !self.is_member(person_id, pid).await?
        {
            return Err(StoreError::NotFound("project".into()));
        }
        let mut conn = self.pool.acquire().await?;
        let pins = fetch_brief_pins(&mut *conn, person_id, project_id, &[], None).await?;
        let fit = l0_pin_fit(&pins, cairn_core::id::now_seconds(), BriefBudget::Extended);
        let personal_quota_used: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM memories
              WHERE pinned_at IS NOT NULL AND scope = 'personal' AND owner_id = $1",
        )
        .bind(person_id)
        .fetch_one(&mut *conn)
        .await?;
        let project_quota_used = if let Some(pid) = project_id {
            Some(
                sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM memories
                      WHERE pinned_at IS NOT NULL AND scope = 'project' AND project_id = $1",
                )
                .bind(pid)
                .fetch_one(&mut *conn)
                .await?,
            )
        } else {
            None
        };
        let shown = fit.shown_ids.len();
        let not_shown = fit.omitted_ids.len();
        Ok(PinSummary {
            personal_quota_used,
            personal_quota_limit: PERSONAL_PIN_QUOTA,
            project_quota_used,
            project_quota_limit: PROJECT_PIN_QUOTA,
            personal_shown: fit.personal_shown,
            personal_total: fit.personal_total,
            project_shown: fit.project_shown,
            project_total: fit.project_total,
            shown,
            total: fit.personal_total + fit.project_total,
            not_shown,
            shown_ids: fit.shown_ids,
            omitted_ids: fit.omitted_ids,
        })
    }

    /// One exact command warning per session, or strict phrase recall on a failed command.
    /// An empty failure tail means the host only supplied a failure status.
    pub async fn command_recall(
        &self,
        person_id: &str,
        session_id: &str,
        project_id: Option<&str>,
        command: &str,
        failure: Option<&str>,
    ) -> Result<String> {
        self.command_recall_in(
            person_id,
            session_id,
            project_id,
            command,
            failure,
            None,
            &RecallFacts::default(),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)] // the recall path threads the event through; a struct would only rename it
    pub async fn command_recall_in(
        &self,
        person_id: &str,
        session_id: &str,
        project_id: Option<&str>,
        command: &str,
        failure: Option<&str>,
        chat: Option<&ChatContext>,
        facts: &RecallFacts,
    ) -> Result<String> {
        // The 0.1.19 hook also sent the original fact alongside its three-word signature.
        let command = facts
            .command
            .as_deref()
            .filter(|fact| {
                entities::normalize_command(fact) == command
                    && redact_sensitive_content(fact) == *fact
            })
            .unwrap_or(command);
        let command = redact_sensitive_content(command);
        let prefixes = entities::command_prefixes(&command);
        let Some(signature) = prefixes.last() else {
            return Ok(String::new());
        };
        let tail = failure.map(error_tail);
        let phrase = match tail.as_deref() {
            Some(tail) if !tail.is_empty() => {
                let Some(line) = first_error_line(tail).filter(|line| !line.contains('\0')) else {
                    return Ok(String::new());
                };
                Some(line)
            }
            _ => None,
        };

        let unmuted = unmuted("m", "$1");
        let mut tx = self.pool.begin().await?;
        let session = Some(session_id);
        let shown = already_shown(&mut tx, person_id, session).await?;
        let error_source = phrase.map(|line| {
            let line = line
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            format!("error:{}", sha256_hex(&[&line]))
        });
        if let Some(source) = &error_source {
            repeat_error(&mut tx, person_id, session_id, source).await?;
        }
        let limit = SESSION_PUSH_LIMIT.saturating_sub(shown.recall_count).min(2);
        if limit == 0 {
            tx.commit().await?;
            return Ok(String::new());
        }
        // The ledger lock covers both the once-per-command check and the card reservation.
        let source = if failure.is_some() {
            error_source.unwrap_or_else(|| "recall".to_owned())
        } else {
            let source = format!("command:{}", sha256_hex(&[signature]));
            let sent: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM session_shown
                  WHERE person_id = $1 AND session_id = $2 AND source = $3)",
            )
            .bind(person_id)
            .bind(session_id)
            .bind(&source)
            .fetch_one(&mut *tx)
            .await?;
            if sent {
                return Ok(String::new());
            }
            source
        };
        // A command warning is the same memory, not a failure card. A failure may show it once.
        let command_warned: HashSet<String> = if failure.is_some() {
            sqlx::query_scalar(
                "SELECT memory_id FROM session_shown
                  WHERE person_id = $1 AND session_id = $2 AND source LIKE 'command:%'",
            )
            .bind(person_id)
            .bind(session_id)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect()
        } else {
            HashSet::new()
        };
        let exclude: Vec<String> = shown
            .blocked()
            .into_iter()
            .filter(|id| !command_warned.contains(id))
            .collect();

        let terms = "phraseto_tsquery('english', $7)";
        // A failure also reaches a memory about a file the command names (`python3 src/a.py`).
        let candidates = if phrase.is_some() {
            "m.memory_id IN (SELECT memory_id FROM entities
                WHERE (kind = 'command' AND name = ANY($3)) OR (kind = 'file' AND name = ANY($8)))"
        } else {
            "m.memory_id IN
            (SELECT memory_id FROM entities WHERE kind = 'command' AND name = ANY($3))"
        };
        // Three adjacent lexemes keep generic failure lines out of automatic recall. Evidence is
        // read only here, on the few rows the command or its files already matched.
        let error_match = phrase.map_or_else(String::new, |_| {
            format!(
                "AND numnode({terms}) >= 5 AND ({}
                     OR to_tsvector('english', array_to_string(m.evidence, ' ')) @@ {terms})",
                search_matches(terms)
            )
        });
        let fact_path = if phrase.is_some() { 9 } else { 7 };
        let fact_command = fact_path + 1;
        let fact_agent = fact_path + 2;
        let pairs = fact_path + 3;
        let names = fact_path + 4;
        let all_shown = fact_path + 5;
        let files = fact_path + 6;
        let session_arg = fact_path + 7;
        let title = "trim(lower(regexp_replace(m.title, '[^[:alnum:]]+', ' ', 'g')))";
        let summary = "trim(lower(regexp_replace(m.summary, '[^[:alnum:]]+', ' ', 'g')))";
        let applies = format!(
            "AND cairn_applies_when(m.applies_when, ${fact_path}, ${fact_command}, ${fact_agent})"
        );
        let rule_matches = format!(
            "(m.kind = 'rule' AND m.memory_id <> ALL(${all_shown}) AND (
                m.applies_when ? 'commands'
                OR m.memory_id IN (SELECT memory_id FROM entities
                    WHERE (kind = 'command' AND name = ANY($3))
                       OR (kind = 'file' AND name = ANY(${files})))
                OR EXISTS (SELECT 1 FROM unnest(${pairs}::text[]) cue
                    WHERE strpos(' ' || {title} || ' ', ' ' || cue || ' ') > 0
                       OR strpos(' ' || {summary} || ' ', ' ' || cue || ' ') > 0)
                OR EXISTS (SELECT 1 FROM unnest(${names}::text[]) cue
                    WHERE starts_with({title} || ' ', cue || ' ')
                       OR strpos(' ' || {title} || ' ', ' with ' || cue || ' ') > 0
                       OR strpos(' ' || {summary} || ' ', ' with ' || cue || ' ') > 0))
                AND NOT EXISTS (SELECT 1 FROM memory_sessions ms
                    WHERE ms.person_id = $1 AND ms.session_id = ${session_arg}
                      AND ms.memory_id = m.memory_id AND ms.role = 'saved'))"
        );
        // The OR below decides, but as it stands the planner reads every visible memory to test it.
        // This top-level conjunct holds only a superset of what the OR can match, so the planner
        // starts from the few entity hits and the rules whose text holds a cue word. On 100,000
        // memories with 10,000 rules it takes the lookup from 75-105 ms to 15-25 ms.
        let narrowed = format!(
            "AND m.memory_id IN (
                SELECT memory_id FROM entities
                 WHERE (kind = 'command' AND name = ANY($3)) OR (kind = 'file' AND name = ANY(${files}))
                UNION ALL
                SELECT r.memory_id FROM memories r
                 WHERE r.kind = 'rule' AND r.status = 'active'
                   AND (r.applies_when ? 'commands'
                        OR EXISTS (SELECT 1 FROM unnest(${pairs}::text[]) cue
                            WHERE strpos(lower(r.title), split_part(cue, ' ', 1)) > 0
                               OR strpos(lower(r.summary), split_part(cue, ' ', 1)) > 0)
                        OR EXISTS (SELECT 1 FROM unnest(${names}::text[]) cue
                            WHERE strpos(lower(r.title), cue) > 0
                               OR strpos(lower(r.summary), cue) > 0)))"
        );
        let sql = format!(
            "SELECT m.memory_id, m.kind, m.title, m.summary, EXTRACT(EPOCH FROM m.created_at)::bigint
               FROM memories m LEFT JOIN usage u ON u.memory_id = m.memory_id
              WHERE {} AND m.status = 'active' AND {PUSH_TRUST} AND {unmuted}
                AND (m.scope <> 'project' OR m.project_id = $2)
                AND (m.scope <> 'personal' OR NOT m.applies_here OR m.project_id IS NOT DISTINCT FROM $2)
                AND ((m.kind IN ('gotcha', 'procedure') AND m.memory_id <> ALL($4)
                      AND {candidates} {error_match}) OR {rule_matches})
                {}
                {narrowed}
                {applies}
              ORDER BY (m.kind = 'rule') DESC, (m.kind = 'gotcha') DESC, coalesce(u.helpful, 0) DESC,
                       m.updated_at DESC, m.memory_id
              LIMIT $5",
            visible("m", "$1"), chat_visibility("m", 6),
        );
        let query = sqlx::query_as(&sql)
            .bind(person_id)
            .bind(project_id)
            .bind(&prefixes)
            .bind(&exclude)
            .bind(limit as i64)
            .bind(chat_key(chat));
        let query = if let Some(phrase) = phrase {
            query.bind(phrase).bind(entities::command_files(&command))
        } else {
            query
        };
        // A command event has no path fact. Never infer one from the command text.
        let fact_command = normalize_command_fact(facts.command.as_deref());
        let (pairs, names) = entities::command_rule_cues(&command);
        let rows: Vec<(String, String, String, String, i64)> = query
            .bind(None::<&str>)
            .bind(fact_command.as_deref())
            .bind(facts.agent.as_deref())
            .bind(pairs)
            .bind(names)
            .bind(shown.blocked())
            .bind(entities::command_files(&command))
            .bind(session_id)
            .fetch_all(&mut *tx)
            .await?;

        let now = cairn_core::id::now_seconds();
        let notes: Vec<_> = rows
            .iter()
            .map(|(id, _, title, summary, created_at)| {
                (
                    id.as_str(),
                    title.as_str(),
                    summary.as_str(),
                    card_age(*created_at, now),
                )
            })
            .collect();
        let notes: Vec<_> = notes
            .iter()
            .map(|(id, t, s, age)| (*id, *t, *s, "", age.as_str()))
            .collect();
        let label = if failure.is_some() {
            "failed command"
        } else {
            "command"
        };
        let (text, count) = topic_notes(label, &notes);
        let ids: Vec<String> = rows.into_iter().take(count).map(|(id, ..)| id).collect();
        let (retry, fresh): (Vec<String>, Vec<String>) =
            ids.into_iter().partition(|id| command_warned.contains(id));
        if !retry.is_empty() {
            // One ledger row per memory. The failure replaces the warning's source.
            sqlx::query(
                "UPDATE session_shown SET source = $4
                  WHERE person_id = $1 AND session_id = $2
                    AND memory_id IN (SELECT id FROM unnest($3::text[]) AS id)
                    AND source LIKE 'command:%'",
            )
            .bind(person_id)
            .bind(session_id)
            .bind(&retry)
            .bind(&source)
            .execute(&mut *tx)
            .await?;
        }
        finish_push(tx, person_id, session, &source, &fresh, &shown.at).await?;
        Ok(text)
    }

    /// Up to two memories matching a file, its module or a symbol in the tool input.
    /// Render a compact topic card when more than two match.
    pub async fn topic(
        &self,
        person_id: &str,
        path: &str,
        context: &WorkContext,
        session_id: Option<&str>,
    ) -> Result<Topic> {
        self.topic_in(person_id, path, context, session_id, None)
            .await
    }

    /// `path` is the repo-relative topic path. A topic event has no command fact.
    pub async fn topic_in(
        &self,
        person_id: &str,
        path: &str,
        context: &WorkContext,
        session_id: Option<&str>,
        agent: Option<&str>,
    ) -> Result<Topic> {
        let unmuted = unmuted("m", "$1");
        let mut tx = self.pool.begin().await?;
        let shown = already_shown(&mut tx, person_id, session_id).await?;
        let limit = SESSION_PUSH_LIMIT.saturating_sub(shown.recall_count).min(2);
        if limit == 0 {
            tx.commit().await?;
            return Ok(Topic::default());
        }
        let symbols: Vec<_> = context
            .symbols
            .iter()
            .take(entities::ENTITY_CAP)
            .filter(|s| s.len() <= 200 && entities::is_symbol(s))
            .map(String::as_str)
            .collect();
        let rows = sqlx::query(&format!(
            "SELECT m.memory_id, m.kind, m.title, m.summary, count(*) OVER () AS total,
                    EXTRACT(EPOCH FROM m.created_at)::bigint AS created_at,
                    CASE WHEN bool_or(e.kind = 'file') THEN 'file ' || $2
                         WHEN bool_or(e.kind = 'symbol') THEN 'symbol ' || min(e.name) FILTER (WHERE e.kind = 'symbol')
                         ELSE 'module ' || $4 END AS why
               FROM memories m
               JOIN entities e ON e.memory_id = m.memory_id
               LEFT JOIN usage u ON u.memory_id = m.memory_id
              WHERE {} AND m.status = 'active' AND {PUSH_TRUST} AND m.kind NOT IN ('handoff','status')
                AND m.memory_id <> ALL($6){}
                AND ($8::text IS NULL OR m.scope <> 'project' OR m.project_id = $3)
                AND (m.scope <> 'personal' OR NOT m.applies_here OR m.project_id IS NOT DISTINCT FROM $3)
                AND ((e.kind = 'file' AND e.name = $2) OR (e.kind = 'module' AND e.name = $4)
                     OR (e.kind = 'symbol' AND e.name = ANY($5)
                         AND (m.scope <> 'project' OR m.project_id = $3)))
                AND cairn_applies_when(m.applies_when, $9, $10, $11)
              GROUP BY m.memory_id
              HAVING (bool_or(e.kind = 'file' AND e.name = $2) AND (m.project_id IS NULL OR m.project_id = $3))
                  OR {unmuted}
              ORDER BY (m.project_id IS NOT NULL AND m.project_id IS DISTINCT FROM $3) ASC,
                       CASE WHEN bool_or(e.kind = 'file') THEN 0
                            WHEN bool_or(e.kind = 'symbol') THEN 1
                            ELSE 2 END,
                       CASE WHEN m.kind IN ('rule', 'gotcha') THEN 0
                            WHEN m.kind = 'decision' THEN 1
                            WHEN m.kind IN ('fact', 'procedure') THEN 2 ELSE 3 END,
                       coalesce(max(u.helpful), 0) DESC, m.updated_at DESC,
                       (m.project_id IS NOT NULL AND m.project_id = $3) DESC,
                       m.memory_id
              LIMIT $7",
            visible("m", "$1"), chat_visibility("m", 8)
        ))
        .bind(person_id)
        .bind(path)
        .bind(&context.project_id)
        .bind(module_of(path))
        .bind(&symbols)
        .bind(shown.blocked())
        .bind(limit as i64)
        .bind(chat_key(context.chat.as_ref()))
        .bind(path)
        .bind(None::<&str>)
        .bind(agent)
        .fetch_all(&mut *tx)
        .await?;

        let now = cairn_core::id::now_seconds();
        let mut notes = Vec::new();
        let mut kinds = Vec::new();
        for row in &rows {
            kinds.push(
                row.try_get::<String, _>("kind")?
                    .parse::<Kind>()
                    .map_err(StoreError::Validation)?,
            );
            notes.push(TopicNote {
                id: row.try_get("memory_id")?,
                title: row.try_get("title")?,
                summary: row.try_get("summary")?,
                why: row.try_get("why")?,
                age: card_age(row.try_get("created_at")?, now),
            });
        }
        let total = rows
            .first()
            .map(|row| row.try_get::<i64, _>("total"))
            .transpose()?
            .unwrap_or(0);
        let (card, count) = if total >= 3 {
            let first: Vec<_> = kinds
                .into_iter()
                .zip(&notes)
                .map(|(kind, note)| {
                    (
                        kind,
                        note.id.as_str(),
                        note.title.as_str(),
                        note.age.as_str(),
                    )
                })
                .collect();
            let (card, count) = topic_card(path, total as usize, &first);
            (Some(card), count)
        } else {
            let text: Vec<_> = notes
                .iter()
                .map(|note| {
                    (
                        note.id.as_str(),
                        note.title.as_str(),
                        note.summary.as_str(),
                        "",
                        note.age.as_str(),
                    )
                })
                .collect();
            (None, topic_notes(path, &text).1)
        };
        notes.truncate(count);
        let memory_ids: Vec<_> = notes.iter().map(|note| note.id.clone()).collect();
        finish_push(
            tx,
            person_id,
            session_id,
            Lookup::Topic.as_str(),
            &memory_ids,
            &shown.at,
        )
        .await?;
        if card.is_some() {
            notes.clear();
        }
        Ok(Topic {
            notes,
            card,
            memory_ids,
        })
    }

    /// Nodes are the memories the person can see; edges are the links between them.
    pub async fn graph(
        &self,
        person_id: &str,
        filter: &GraphFilter,
        cap: Option<usize>,
        agent: bool,
    ) -> Result<Graph> {
        let cap = node_cap(cap)?;
        let mut memories = self.visible_memories(person_id, agent).await?;
        memories.retain(|memory| memory.status != Status::Held);
        if agent {
            memories.retain(|memory| memory.chat_id_hash.is_none());
        }
        let links: Vec<_> = memories.iter().flat_map(|m| m.links.clone()).collect();
        Ok(build(&memories, &links, filter, cap))
    }
}

async fn fetch_brief_pins<'e>(
    db: impl sqlx::PgExecutor<'e>,
    person_id: &str,
    project_id: Option<&str>,
    shown: &[String],
    chat: Option<&ChatContext>,
) -> Result<Vec<Memory>> {
    let visible = visible("m", "$1");
    let project = "(m.scope = 'project' AND m.project_id = $2 AND EXISTS (
        SELECT 1 FROM project_members pm WHERE pm.project_id = $2 AND pm.person_id = $1))";
    let personal = "(m.scope = 'personal' AND m.owner_id = $1)";
    let rows = sqlx::query(&format!(
        "{MEMORY_SELECT}
          WHERE {visible} AND ({personal} OR {project})
            AND m.status = 'active' AND m.pinned_at IS NOT NULL
            AND m.memory_id <> ALL($3){}
          ORDER BY m.pin_position, m.memory_id",
        chat_visibility("m", 4)
    ))
    .bind(person_id)
    .bind(project_id)
    .bind(shown)
    .bind(chat_key(chat))
    .fetch_all(db)
    .await?;
    rows.iter().map(memory_from_row).collect()
}

fn handoff_is_thin(memory: &Memory) -> bool {
    match &memory.fields {
        Fields::Handoff(handoff) => handoff.files.is_empty() && handoff.open_questions.is_empty(),
        _ => false,
    }
}

fn newest_first(a: &&Memory, b: &&Memory) -> std::cmp::Ordering {
    a.created_us.cmp(&b.created_us).then(b.id.cmp(&a.id))
}

/// Newest handoff of the slice. When that one is thin, the newest that is not.
fn preferred_handoff(memories: &[Memory]) -> Option<&Memory> {
    let newest = memories.iter().max_by(newest_first)?;
    if !handoff_is_thin(newest) {
        return Some(newest);
    }
    memories
        .iter()
        .filter(|memory| !handoff_is_thin(memory))
        .max_by(newest_first)
        .or(Some(newest))
}

fn checkout_of(memory: &Memory) -> (String, String, String, String, String) {
    (
        memory.owner.clone(),
        memory.project_id.clone().unwrap_or_default(),
        memory.context.repo.clone().unwrap_or_default(),
        memory.context.branch.clone().unwrap_or_default(),
        memory.context.worktree.clone().unwrap_or_default(),
    )
}

/// `kind=handoff` returns one card per checkout: the newest, or the newest non-thin one when the
/// newest is thin.
fn one_handoff_per_checkout(hits: Vec<Hit>) -> Vec<Hit> {
    let mut groups: HashMap<(String, String, String, String, String), Vec<Hit>> = HashMap::new();
    let mut order = Vec::new();
    for hit in hits {
        let key = checkout_of(&hit.memory);
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(hit);
    }
    let mut out = Vec::new();
    for key in order {
        let group = groups.remove(&key).unwrap_or_default();
        let memories: Vec<Memory> = group.iter().map(|hit| hit.memory.clone()).collect();
        let Some(chosen) = preferred_handoff(&memories) else {
            continue;
        };
        if let Some(hit) = group.into_iter().find(|hit| hit.memory.id == chosen.id) {
            out.push(hit);
        }
    }
    sort_best_first(&mut out);
    out
}

/// The first of the candidates, which are sorted by score, unless another fits equally well and
/// has been used more: a used card, an open by an agent or a helpful vote. Being shown does not
/// count, and a note nobody used stays a candidate.
async fn most_used_of_equals<'a>(
    tx: &mut Transaction<'_, Postgres>,
    person_id: &str,
    ranked: &[(f32, &'a Memory)],
) -> Result<Option<&'a Memory>> {
    let Some(&(best, first)) = ranked.first() else {
        return Ok(None);
    };
    let equals: Vec<&Memory> = ranked
        .iter()
        .filter(|(score, _)| *score >= best * gate::PROMPT_TIE)
        .map(|&(_, memory)| memory)
        .collect();
    if equals.len() < 2 {
        return Ok(Some(first));
    }
    let ids: Vec<&str> = equals.iter().map(|memory| memory.id.as_str()).collect();
    let used: Vec<(String, i32)> = sqlx::query_as(
        "SELECT memory_id, used FROM push_usage WHERE person_id = $1 AND memory_id = ANY($2)",
    )
    .bind(person_id)
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?;
    let uses = |memory: &Memory| {
        let cards = used.iter().find(|(id, _)| *id == memory.id);
        i64::from(cards.map_or(0, |&(_, used)| used))
            + i64::from(memory.usage.fetched)
            + i64::from(memory.usage.helpful)
    };
    let mut chosen = first;
    for &memory in &equals[1..] {
        if uses(memory) > uses(chosen) {
            chosen = memory;
        }
    }
    Ok(Some(chosen))
}

fn gate_input(pool: &Pool, id: &str, c: &Candidate) -> GateInput {
    GateInput {
        // A whole, bounded name in the text is as specific as a saved entity name.
        entity_hit: pool.entity_hits.contains(id) || pool.code.get(id) == Some(&CodeMatch::Exact),
        // The index lookup verifies every requested part on one name or every
        // word in the text. Let that evidence take the ordinary lexical path.
        coverage: if pool.code.contains_key(id) {
            1.0
        } else {
            c.coverage
        },
        cosine: c.cosine,
    }
}

fn code_match_order(
    pool: &Pool,
    hit: &Hit,
    anchors: &[String],
    exact_name: bool,
) -> Option<CodeMatch> {
    let id = &hit.memory.id;
    if pool.code.get(id) == Some(&CodeMatch::Exact) || (exact_name && exact_hit(hit, anchors)) {
        Some(CodeMatch::Exact)
    } else if pool.code.get(id) == Some(&CodeMatch::AllWords)
        || pool
            .by_id
            .get(id)
            .is_some_and(|candidate| candidate.coverage == 1.0)
    {
        Some(CodeMatch::AllWords)
    } else {
        pool.code.get(id).copied()
    }
}

/// The hits that pass the request filter and the gate, best first: score descending, then newest,
/// then id. The score is the absolute relevance (`gate::relevance`) times `1 + adjust`, so it says
/// how good the match is, not where it ranks among the others. The fused rank only chose which
/// candidates are loaded.
/// Lexical, entity, then semantic. A bit is set when that channel listed the id.
fn channel_bits(lists: [&Vec<(String, f32)>; 3]) -> HashMap<String, u8> {
    let mut bits: HashMap<String, u8> = HashMap::new();
    for (bit, list) in [1_u8, 2, 4].into_iter().zip(lists) {
        let mut seen = HashSet::new();
        for (id, score) in list {
            if *score > 0.0 && seen.insert(id.clone()) {
                *bits.entry(id.clone()).or_default() |= bit;
            }
        }
    }
    bits
}

/// When extra projects were requested, the checkout's memories stay ahead of the others.
/// Score order is kept inside each group. The default search does not reorder.
fn current_project_first(hits: Vec<Hit>, filter: &Filter) -> Vec<Hit> {
    if filter.projects.is_empty() {
        return hits;
    }
    let Some(current) = filter
        .context
        .as_ref()
        .and_then(|c| c.project_id.as_deref())
    else {
        return hits;
    };
    let (mut here, mut there) = (Vec::new(), Vec::new());
    for hit in hits {
        if hit.memory.scope != Scope::Project || hit.memory.project_id.as_deref() == Some(current) {
            here.push(hit);
        } else {
            there.push(hit);
        }
    }
    here.append(&mut there);
    here
}

fn rank(
    pool: &Pool,
    filter: &Filter,
    now: i64,
    query: &str,
    weights: Option<(f32, f32)>,
) -> Vec<Hit> {
    let ctx = filter.context.clone().unwrap_or_default();
    let anchors = cairn_core::retrieve::query::exact_anchors(query);
    let exact_name = CodeQuery::is_exact(query);
    let mut hits: Vec<Hit> = pool
        .fused
        .iter()
        .filter_map(|(id, _)| {
            let c = pool.by_id.get(id)?;
            let input = gate_input(pool, id, c);
            let eligible = matches(&c.memory, filter)
                && cairn_core::retrieve::filter::within_selectors(&c.memory, filter)
                && gate::keep(&input);
            eligible.then(|| {
                let memory = c.memory.clone();
                let code = pool.code.get(id).map(|kind| kind.label());
                let anchor = anchor_label(&memory, &anchors);
                let why = cairn_core::retrieve::query::match_reason(
                    pool.channels
                        .get(&memory.id)
                        .is_some_and(|bits| bits & 1 != 0)
                        || code.is_some(),
                    pool.entity_hits.contains(&memory.id),
                    pool.channels
                        .get(&memory.id)
                        .is_some_and(|bits| bits & 4 != 0),
                    code.or(anchor.as_deref()),
                );
                let adjusted = match weights {
                    Some((vote, proof)) => adjust_with(&memory, &ctx, now, vote, proof),
                    None => adjust(&memory, &ctx, now),
                };
                Hit {
                    score: gate::relevance(&input) * (1.0 + adjusted),
                    memory,
                    why,
                }
            })
        })
        .collect();
    let prioritize_code = exact_name
        || hits
            .iter()
            .any(|hit| pool.code.contains_key(&hit.memory.id));
    hits.sort_by(|a, b| {
        let code_order = if prioritize_code {
            code_match_order(pool, b, &anchors, exact_name)
                .cmp(&code_match_order(pool, a, &anchors, exact_name))
        } else {
            std::cmp::Ordering::Equal
        };
        code_order
            .then_with(|| b.score.total_cmp(&a.score))
            .then_with(|| exact_hit(b, &anchors).cmp(&exact_hit(a, &anchors)))
            .then_with(|| {
                let bits = |id: &str| pool.channels.get(id).copied().unwrap_or(0).count_ones();
                bits(&b.memory.id).cmp(&bits(&a.memory.id))
            })
            .then_with(|| b.memory.created_us.cmp(&a.memory.created_us))
            .then_with(|| a.memory.id.cmp(&b.memory.id))
    });
    // One card per memory. Channels already fuse an id once; this keeps the best if they do not.
    let mut seen = HashSet::new();
    hits.retain(|hit| seen.insert(hit.memory.id.clone()));
    hits
}

fn anchor_label(memory: &cairn_core::memory::Memory, anchors: &[String]) -> Option<String> {
    for entity in &memory.entities {
        let kind = match entity.kind {
            cairn_core::memory::EntityKind::File => "file",
            cairn_core::memory::EntityKind::Symbol => "symbol",
            cairn_core::memory::EntityKind::Command => "command",
            _ => continue,
        };
        if anchors
            .iter()
            .any(|anchor| anchor.eq_ignore_ascii_case(&entity.name))
        {
            return Some(format!("{kind} {}", entity.name));
        }
    }
    let text = format!("{} {} {}", memory.title, memory.summary, memory.reason);
    anchors.iter().find_map(|anchor| {
        let lower = anchor.to_ascii_lowercase();
        (lower.contains("error:") || lower.contains("error["))
            .then(|| text.contains(anchor))
            .filter(|found| *found)
            .map(|_| format!("error {anchor}"))
    })
}

fn exact_hit(hit: &Hit, anchors: &[String]) -> bool {
    if anchors.is_empty() {
        return false;
    }
    let names: Vec<&str> = hit
        .memory
        .entities
        .iter()
        .map(|entity| entity.name.as_str())
        .collect();
    let text = format!(
        "{} {} {}",
        hit.memory.title, hit.memory.summary, hit.memory.reason
    );
    cairn_core::retrieve::query::anchor_matches(anchors, &names, &text)
}

/// Entity names in `texts` (paths and code spans) and in the work context's files, symbols,
/// commands, tests and services. Plain words are not entity names; the lexical channel has them.
fn entity_names(texts: &[&str], work: &WorkContext) -> Vec<String> {
    let mut names: Vec<String> = entities::derive(texts, work)
        .into_iter()
        .map(|e| e.name)
        .collect();
    for text in texts {
        names.extend(entities::acronym_terms(text));
    }
    names.sort();
    names.dedup();
    names
}

#[cfg(test)]
mod tests;
