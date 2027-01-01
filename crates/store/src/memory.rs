use crate::jobs::enqueue_tx;
use crate::project::join_member;
use crate::{Result, Store, StoreError};
use cairn_core::capture::WorkContext;
use cairn_core::id::{new_id, now_seconds};
use cairn_core::memory::coaching::{Hint, save_hints};
use cairn_core::memory::model::Rank;
use cairn_core::memory::{
    AppliesWhen, AppliesWhenField, Context, Entity, EntityKind, Fields, Kind, Link, Memory,
    Relation, SaveInput, Scope, Status, TrustLevel, Usage,
};
use cairn_core::process::consolidate::SIMILAR_AT;
use cairn_core::process::jobs::JobKind;
use cairn_core::process::prepare::prepare_coached_save;
use cairn_core::process::{NewMemory, Origin, prepare_save};
use cairn_core::retrieve::brief::pin_limit;
use cairn_core::retrieve::rank::cause_after_votes;
use sqlx::postgres::PgRow;
use sqlx::{Executor, PgConnection, PgExecutor, Postgres, Row};
use std::collections::{HashMap, HashSet};

pub(crate) async fn context_project_on(
    conn: &mut PgConnection,
    person_id: &str,
    work: &WorkContext,
    device_id: Option<&str>,
) -> Result<ProjectResolution> {
    if work.chat.is_none()
        && let Some(project_id) = work
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
    {
        let (exists, inserted) = join_member(conn, person_id, project_id).await?;
        if inserted {
            crate::account::audit_tx(conn, person_id, device_id, "project_auto_joined", Some(project_id), serde_json::json!({"project_id":project_id,"person":person_id,"device":device_id,"source":"project_file"})).await?;
        }
        return Ok(ProjectResolution {
            project_id: exists.then(|| project_id.to_owned()),
            by_repository: false,
        });
    }
    resolve_project_on(conn, person_id, work).await
}

pub(crate) async fn resolve_project_on<'e>(
    executor: impl PgExecutor<'e>,
    person_id: &str,
    work: &WorkContext,
) -> Result<ProjectResolution> {
    if work.chat.is_some() {
        return Ok(ProjectResolution {
            project_id: resolve_chat_project(executor, person_id, work.project_id.as_deref())
                .await?,
            by_repository: false,
        });
    }
    if let Some(project_id) = work
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        let project_id = sqlx::query_scalar(
            "SELECT project_id FROM project_members WHERE person_id = $1 AND project_id = $2 FOR SHARE",
        ).bind(person_id).bind(project_id).fetch_optional(executor).await?;
        return Ok(ProjectResolution {
            project_id,
            by_repository: false,
        });
    }
    let Some(repository) = work
        .repository
        .as_deref()
        .map(str::trim)
        .filter(|repository| !repository.is_empty() && !repository.starts_with("local:"))
    else {
        return Ok(ProjectResolution::personal());
    };
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT p.project_id FROM projects p
          JOIN project_members m ON m.project_id = p.project_id
         WHERE p.repository = $1 AND m.person_id = $2
         LIMIT 2 FOR SHARE OF m",
    )
    .bind(repository)
    .bind(person_id)
    .fetch_all(executor)
    .await?;
    Ok(match ids.as_slice() {
        [id] => ProjectResolution {
            project_id: Some(id.clone()),
            by_repository: true,
        },
        _ => ProjectResolution::personal(),
    })
}

async fn resolve_chat_project<'e>(
    db: impl PgExecutor<'e>,
    person_id: &str,
    project: Option<&str>,
) -> Result<Option<String>> {
    let Some(project) = project.map(str::trim) else {
        return Ok(None);
    };
    cairn_core::project::validate_project_text(project, "project")?;
    let matches: Vec<String> = sqlx::query_scalar(
        "SELECT p.project_id FROM projects p
          JOIN project_members m USING (project_id)
         WHERE m.person_id = $1 AND (p.project_id = $2 OR p.name = $2)
         ORDER BY (p.project_id = $2) DESC, p.project_id LIMIT 2 FOR SHARE OF m",
    )
    .bind(person_id)
    .bind(project)
    .fetch_all(db)
    .await?;
    match matches.as_slice() {
        [id] => Ok(Some(id.clone())),
        [id, ..] if id == project => Ok(Some(id.clone())),
        [] => Err(StoreError::NotFound("member project".into())),
        _ => Err(StoreError::Validation(
            "more than one member project has that name; use the project ID".into(),
        )),
    }
}

pub(crate) fn owned(alias: &str, me: &str) -> String {
    format!(
        "({a}.owner_id = {me} OR {a}.scope = 'global'
          OR ({a}.scope = 'project' AND {a}.project_id IN
               (SELECT project_id FROM project_members WHERE person_id = {me})))",
        a = alias
    )
}

/// Archive applies only to project scope, even when the reader owns the memory.
pub(crate) fn active_project_memory(alias: &str) -> String {
    format!(
        "({alias}.scope <> 'project' OR NOT EXISTS
            (SELECT 1 FROM projects p WHERE p.project_id = {alias}.project_id AND p.archived_at IS NOT NULL))"
    )
}

pub(crate) fn visible(alias: &str, me: &str) -> String {
    visible_with_archive(alias, me, false)
}

pub(crate) fn visible_with_archive(alias: &str, me: &str, include_archived: bool) -> String {
    let owned = owned(alias, me);
    let active = if include_archived {
        "TRUE".to_owned()
    } else {
        active_project_memory(alias)
    };
    format!("({alias}.status <> 'forgotten' AND {owned} AND {active})")
}

/// True for a replaced memory whose newer version was forgotten, with no current version above
/// it. For agents it is the same as a forgotten one, on every way they read. The owner still sees
/// it in the console and can bring it back. Handoffs are not versions of each other, so this never
/// holds for one.
///
/// The set does not depend on the row, so it is worked out once for each place a statement uses
/// this (lexical search and word weighting hold two), and only when a replaced row is met there:
/// `under` is what a forgotten version replaced, `above` everything on top of
/// that, `held` what a current one among those still stands on. Its cost grows with the
/// forgotten chains, not with the rows read.
pub(crate) fn kept_away(alias: &str) -> String {
    format!(
        "({a}.status = 'superseded' AND {a}.kind <> 'handoff' AND {a}.memory_id IN (
            WITH RECURSIVE under(id) AS (
                SELECT l.target_id FROM memories f
                  JOIN links l ON l.source_id = f.memory_id AND l.relation = 'supersedes'
                  JOIN memories t ON t.memory_id = l.target_id AND t.kind <> 'handoff'
                 WHERE f.status = 'forgotten'
                UNION
                SELECT l.target_id FROM under
                  JOIN links l ON l.source_id = under.id AND l.relation = 'supersedes'),
            above(id) AS (
                SELECT id FROM under
                UNION
                SELECT l.source_id FROM above
                  JOIN links l ON l.target_id = above.id AND l.relation = 'supersedes'),
            held(id) AS (
                SELECT l.target_id FROM above
                  JOIN memories current ON current.memory_id = above.id AND current.status = 'active'
                  JOIN links l ON l.source_id = above.id AND l.relation = 'supersedes'
                UNION
                SELECT l.target_id FROM held
                  JOIN links l ON l.source_id = held.id AND l.relation = 'supersedes')
            SELECT id FROM under EXCEPT SELECT id FROM held))",
        a = alias
    )
}

/// What an agent may read by id or through a link: [`visible`], without what is [`kept_away`].
pub(crate) fn agent_visible(alias: &str, me: &str) -> String {
    format!("({} AND NOT {})", visible(alias, me), kept_away(alias))
}

/// Search uses the caller's project ids loaded once and the shared archive predicate. Search is an
/// agent read, so what is [`kept_away`] is out too.
pub(crate) fn searchable(alias: &str, me: &str, projects: &str) -> String {
    let active = active_project_memory(alias);
    let kept_away = kept_away(alias);
    format!(
        "({a}.status IN ('active','superseded')
          AND {active}
          AND ({a}.owner_id = {me} OR {a}.scope = 'global'
               OR ({a}.scope = 'project' AND {a}.project_id = ANY({projects})))
          AND NOT {kept_away})",
        a = alias
    )
}

/// Same as `visible`. The name stays so callers that used to include expired rows keep compiling.
pub(crate) fn visible_even_if_expired(alias: &str, me: &str) -> String {
    visible(alias, me)
}

macro_rules! memory_columns {
    ($detail:literal) => {
        concat!(
            "SELECT m.memory_id, m.owner_id, m.project_id, m.scope, m.kind,
    m.title, m.summary, m.reason, ", $detail, " AS detail, m.fields, m.evidence, m.evidence_count, m.evidence_hash,
    m.identity_hash, m.chat_id_hash, m.applies_here, m.applies_when, m.repo, m.repo_branch, m.repo_worktree, m.repo_commit, m.status, m.rank,
    m.proof_count, EXTRACT(EPOCH FROM m.faded_at)::bigint AS faded_at, (m.edited_by IS NOT NULL) AS edited_by,
    m.origin, m.stale_cause,
    EXTRACT(EPOCH FROM m.pinned_at)::bigint AS pinned_at, m.pin_position,
    EXTRACT(EPOCH FROM m.expires_at)::bigint AS expires_at,
    EXTRACT(EPOCH FROM m.created_at)::bigint AS created_at,
    (EXTRACT(EPOCH FROM m.created_at) * 1000000)::bigint AS created_us,
    EXTRACT(EPOCH FROM m.updated_at)::bigint AS updated_at,
    (EXTRACT(EPOCH FROM m.updated_at) * 1000000)::bigint AS updated_us,
    to_char(m.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS cursor_ts,
    COALESCE(u.fetched, 0) AS fetched, COALESCE(u.helpful, 0) AS helpful,
    COALESCE(u.wrong, 0) AS wrong, EXTRACT(EPOCH FROM u.last_used_at)::bigint AS last_used_at,
    COALESCE(u.shown, 0) AS shown, COALESCE(u.detail_opened, 0) AS detail_opened,
    EXTRACT(EPOCH FROM u.last_shown_at)::bigint AS last_shown_at")
    };
}

/// The columns of `memory_from_row`, for a caller that adds its own columns and joins.
pub(crate) const MEMORY_COLUMNS: &str = memory_columns!("''");
/// Matches `Memory::trust` before pagination and counting.
pub(crate) const TRUST_SQL: &str = "CASE
    WHEN m.status = 'held' THEN 'new'
    WHEN (m.status = 'active' AND m.stale_cause IS NOT NULL) OR u.wrong > 0 THEN 'doubted'
    WHEN m.rank = 'candidate' THEN 'new'
    WHEN u.helpful >= 2 OR m.proof_count >= 3 THEN 'proven'
    ELSE 'normal'
END";

pub(crate) const MEMORY_SELECT: &str = concat!(
    memory_columns!("''"),
    " FROM memories m LEFT JOIN usage u ON u.memory_id = m.memory_id"
);
pub(crate) const MEMORY_SELECT_WITH_DETAIL: &str = concat!(
    memory_columns!("m.detail"),
    " FROM memories m LEFT JOIN usage u ON u.memory_id = m.memory_id"
);

pub(crate) const SEARCH_VECTOR: &str = "(m.search_tsv || to_tsvector('english', m.detail))";

/// Uses the original GIN for old rows and the partial GIN for detail-bearing rows.
pub(crate) fn search_matches(terms: &str) -> String {
    format!(
        "((m.detail = '' AND m.search_tsv @@ {terms})
           OR (m.detail <> '' AND {SEARCH_VECTOR} @@ {terms}))"
    )
}

pub(crate) async fn entities_for<'e>(
    executor: impl Executor<'e, Database = Postgres>,
    ids: &[String],
) -> Result<HashMap<String, Vec<Entity>>> {
    let mut entities: HashMap<String, Vec<Entity>> = HashMap::new();
    for row in sqlx::query(
        "SELECT memory_id, kind, name FROM entities WHERE memory_id = ANY($1) ORDER BY kind, name",
    )
    .bind(ids)
    .fetch_all(executor)
    .await?
    {
        let kind: EntityKind = parse(&row, "kind")?;
        entities
            .entry(row.try_get("memory_id")?)
            .or_default()
            .push(Entity {
                kind,
                name: row.try_get("name")?,
            });
    }
    Ok(entities)
}

fn parse<T: std::str::FromStr<Err = String>>(row: &PgRow, column: &str) -> Result<T> {
    row.try_get::<String, _>(column)?
        .parse()
        .map_err(StoreError::Validation)
}

/// Entities and links are attached separately by `attach`.
pub(crate) fn memory_from_row(row: &PgRow) -> Result<Memory> {
    let kind: Kind = parse(row, "kind")?;
    let fields = Fields::parse(kind, Some(row.try_get("fields")?))?;
    Ok(Memory {
        id: row.try_get("memory_id")?,
        owner: row.try_get("owner_id")?,
        project_id: row.try_get("project_id")?,
        scope: parse(row, "scope")?,
        kind,
        title: row.try_get("title")?,
        summary: row.try_get("summary")?,
        reason: row.try_get("reason")?,
        detail: row.try_get("detail")?,
        fields,
        evidence: row.try_get("evidence")?,
        evidence_count: row.try_get::<i32, _>("evidence_count")?.max(0) as u32,
        context: Context {
            repo: row.try_get("repo")?,
            branch: row.try_get("repo_branch")?,
            worktree: row.try_get("repo_worktree")?,
            commit: row.try_get("repo_commit")?,
        },
        entities: Vec::new(),
        links: Vec::new(),
        status: parse(row, "status")?,
        rank: parse(row, "rank")?,
        faded_at: row.try_get("faded_at")?,
        pinned_at: row.try_get("pinned_at")?,
        pin_position: row.try_get("pin_position")?,
        edited_by: row.try_get("edited_by")?,
        proof_count: row.try_get::<i32, _>("proof_count")?.max(0) as u32,
        stale_cause: row.try_get("stale_cause")?,
        origin: parse(row, "origin")?,
        expires_at: row.try_get("expires_at")?,
        created_at: row.try_get("created_at")?,
        created_us: row.try_get("created_us")?,
        updated_at: row.try_get("updated_at")?,
        updated_us: row.try_get("updated_us")?,
        evidence_hash: row.try_get("evidence_hash")?,
        identity_hash: row.try_get("identity_hash")?,
        chat_id_hash: row
            .try_get::<Option<String>, _>("chat_id_hash")?
            .map(cairn_core::capture::ChatHash::try_from)
            .transpose()
            .map_err(|error| StoreError::Validation(error.into()))?,
        applies_here: row.try_get("applies_here")?,
        applies_when: applies_when_from_row(row)?,
        usage: Usage {
            fetched: row.try_get::<i32, _>("fetched")?.max(0) as u32,
            shown: row.try_get::<i32, _>("shown")?.max(0) as u32,
            detail_opened: row.try_get::<i32, _>("detail_opened")?.max(0) as u32,
            helpful: row.try_get::<i32, _>("helpful")?.max(0) as u32,
            wrong: row.try_get::<i32, _>("wrong")?.max(0) as u32,
            last_used_at: row.try_get("last_used_at")?,
            last_shown_at: row.try_get("last_shown_at")?,
        },
    })
}

pub(crate) fn collection_memory(row: &PgRow) -> Result<Option<Memory>> {
    match memory_from_row(row) {
        Ok(memory) => Ok(Some(memory)),
        Err(StoreError::Validation(_)) => {
            let id: &str = row.try_get("memory_id")?;
            eprintln!("cairn: skipped malformed memory {id}");
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Which project a request attaches to, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectResolution {
    pub project_id: Option<String>,
    /// Set only for the repository fallback (no project id, exactly one membership).
    pub by_repository: bool,
}

impl ProjectResolution {
    fn personal() -> Self {
        Self {
            project_id: None,
            by_repository: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub id: String,
    pub status: Status,
    /// True when an identical memory already existed; nothing new was written.
    pub deduplicated: bool,
    pub hints: Vec<String>,
    /// Up to two existing rules or decisions close to a new save, to check for conflicts.
    pub related: Vec<String>,
    /// One optional hint to share a new memory more widely; never affects rank.
    pub suggest: Option<String>,
    /// Why this agent save will not be pushed on its own, when it will not. Never affects rank.
    pub not_shown: Option<String>,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PinSlot {
    pub id: String,
    pub position: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinOrder {
    Applied(Vec<PinSlot>),
    Stale(Vec<PinSlot>),
}

/// Personal pins are the owner's. Project pins are the memory owner (while a member), the project
/// owner, or the server admin. Archived projects are read-only for everyone.
pub(crate) fn may_edit_pin(
    person_id: &str,
    is_admin: bool,
    scope: Scope,
    owner_id: &str,
    project_owner: Option<&str>,
    archived: bool,
    is_member: bool,
) -> bool {
    if archived {
        return false;
    }
    match scope {
        Scope::Personal => owner_id == person_id,
        Scope::Project => {
            is_admin || project_owner == Some(person_id) || (owner_id == person_id && is_member)
        }
        Scope::Global => false,
    }
}

pub(crate) async fn account_is_admin<'e>(db: impl PgExecutor<'e>, person_id: &str) -> Result<bool> {
    Ok(
        sqlx::query_scalar("SELECT is_admin FROM accounts WHERE person_id = $1")
            .bind(person_id)
            .fetch_optional(db)
            .await?
            .unwrap_or(false),
    )
}

#[derive(Clone)]
pub(crate) enum SaveSource {
    Agent,
    Request(Option<cairn_core::account::ClientInfo>),
    StrictAgent,
    ImportedChat(cairn_core::capture::ChatHash),
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vote {
    Helpful,
    Wrong,
}

/// A list or console status token. `Stale` is the label `active` plus a cause, not a lifecycle status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusFilter {
    Active,
    Stale,
    Superseded,
    Forgotten,
    Held,
}

impl StatusFilter {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Stale => "stale",
            Self::Superseded => "superseded",
            Self::Forgotten => "forgotten",
            Self::Held => "held",
        }
    }
}

impl std::str::FromStr for StatusFilter {
    type Err = String;
    fn from_str(value: &str) -> std::result::Result<Self, String> {
        match value {
            "active" => Ok(Self::Active),
            "stale" => Ok(Self::Stale),
            "superseded" => Ok(Self::Superseded),
            "forgotten" => Ok(Self::Forgotten),
            "held" => Ok(Self::Held),
            other => Err(format!("unknown status `{other}`")),
        }
    }
}

/// Empty status list: every visible status except held. A chosen status, including held, matches
/// that token. Stale is the label on an active row.
pub(crate) fn status_match_sql(param: &str) -> String {
    format!(
        "(CASE WHEN cardinality({param}::text[]) = 0 THEN m.status <> 'held' ELSE (CASE WHEN m.status = 'active' AND m.stale_cause IS NOT NULL THEN 'stale' ELSE m.status END) = ANY({param}) END)"
    )
}

#[derive(Clone, Debug, Default)]
pub struct ListFilter {
    pub project_id: Option<String>,
    pub scope: Option<Scope>,
    pub kind: Option<Kind>,
    /// Empty means every visible status except held. Held is included only when chosen.
    pub statuses: Vec<StatusFilter>,
    pub trust: Option<TrustLevel>,
    /// 1..=500, default 100.
    pub limit: Option<i64>,
    pub cursor: Option<String>,
    /// The branch the memory was saved on.
    pub branch: Option<String>,
    /// A web search over title, summary, reason, fields and detail. Never counts a fetch.
    pub q: Option<String>,
    /// An admin listing `forgotten` rows. Everyone else stays on `visible`.
    pub see_forgotten: bool,
    /// A console list filtered to an explicitly selected project.
    pub include_archived: bool,
    /// A device is reading: no chat-tagged personal memories, and nothing [`kept_away`].
    pub agent: bool,
}

#[derive(Clone, Debug)]
pub struct Page {
    pub memories: Vec<Memory>,
    pub next_cursor: Option<String>,
}

impl Store {
    /// A strictly validated agent save. Project membership comes from the work context.
    pub async fn save(
        &self,
        person_id: &str,
        input: SaveInput,
        work: &WorkContext,
    ) -> Result<Saved> {
        self.save_as(
            person_id,
            input,
            work,
            SaveSource::StrictAgent,
            None,
            None,
            None,
        )
        .await
    }

    /// Explicit agent save with advisory coaching and optional device provenance.
    pub async fn save_from(
        &self,
        person_id: &str,
        input: SaveInput,
        work: &WorkContext,
        device_id: Option<&str>,
    ) -> Result<Saved> {
        self.save_as(
            person_id,
            input,
            work,
            SaveSource::Agent,
            device_id,
            None,
            None,
        )
        .await
    }

    /// An agent save that records provenance when `session_id` is an existing session.
    /// A missing session still saves the memory and stores no link.
    pub async fn save_from_session(
        &self,
        person_id: &str,
        input: SaveInput,
        work: &WorkContext,
        device_id: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<Saved> {
        self.save_as(
            person_id,
            input,
            work,
            SaveSource::Agent,
            device_id,
            session_id,
            None,
        )
        .await
    }

    /// An authenticated save, with the parsed request client and optional embedding.
    #[allow(clippy::too_many_arguments)]
    pub async fn save_from_session_with_embedding(
        &self,
        person_id: &str,
        input: SaveInput,
        work: &WorkContext,
        device_id: Option<&str>,
        session_id: Option<&str>,
        client: Option<cairn_core::account::ClientInfo>,
        embedding: Option<Vec<f32>>,
    ) -> Result<Saved> {
        self.save_as(
            person_id,
            input,
            work,
            SaveSource::Request(client),
            device_id,
            session_id,
            embedding,
        )
        .await
    }

    /// A system save with an optional vector. Tests use it for the related list.
    #[cfg(feature = "testing")]
    pub async fn save_system_with_embedding(
        &self,
        person_id: &str,
        input: SaveInput,
        work: &WorkContext,
        embedding: Option<Vec<f32>>,
    ) -> Result<Saved> {
        self.save_as(
            person_id,
            input,
            work,
            SaveSource::System,
            None,
            None,
            embedding,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)] // the save path threads its context through; a struct would only rename it
    pub(crate) async fn save_as(
        &self,
        person_id: &str,
        input: SaveInput,
        work: &WorkContext,
        source: SaveSource,
        device_id: Option<&str>,
        session_id: Option<&str>,
        embedding: Option<Vec<f32>>,
    ) -> Result<Saved> {
        let mut project_id = if work.chat.is_none() {
            self.context_project(person_id, work, device_id).await?
        } else {
            None
        };
        let mut tx = self.pool.begin().await?;
        if work.chat.is_some() {
            project_id =
                resolve_chat_project(&mut *tx, person_id, work.project_id.as_deref()).await?;
        }
        let hold = if input.hold {
            true
        } else if let Some(session_id) = session_id.map(str::trim) {
            sqlx::query_scalar(
                "SELECT COALESCE(context->>'origin' = 'automation', false)
                 FROM sessions WHERE person_id = $1 AND session_id = $2",
            )
            .bind(person_id)
            .bind(session_id)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(false)
        } else {
            false
        };
        let count_supersede = !hold
            && matches!(
                source,
                SaveSource::Request(_) | SaveSource::Agent | SaveSource::StrictAgent
            );
        let superseded = input.supersedes.clone();
        let saved = save_in_tx(
            &mut tx,
            person_id,
            input,
            work,
            &source,
            device_id,
            project_id.as_deref(),
            embedding.as_deref(),
            hold,
        )
        .await?;
        if !saved.deduplicated
            && let SaveSource::Request(client) = source
        {
            let agent = client.as_ref().and_then(|client| client.agent.as_deref());
            let kind = if device_id.is_none() {
                Some("web")
            } else {
                client
                    .as_ref()
                    .and_then(|client| client.kind)
                    .map(|kind| kind.as_str())
            };
            let chat = match work.chat.as_ref().map(|chat| chat.kind) {
                Some(cairn_core::capture::ChatKind::Group) => "group",
                Some(cairn_core::capture::ChatKind::Dm) => "dm",
                None => "none",
            };
            sqlx::query(
                "UPDATE memories SET save_agent = $2, save_client_kind = $3, save_chat_kind = $4
                 WHERE memory_id = $1",
            )
            .bind(&saved.id)
            .bind(agent)
            .bind(kind)
            .bind(chat)
            .execute(&mut *tx)
            .await?;
        }
        if !saved.deduplicated
            && let Some(session_id) = session_id.map(str::trim).filter(|id| !id.is_empty())
        {
            crate::provenance::record_output(&mut tx, person_id, session_id, &saved.id, "saved")
                .await?;
        }
        tx.commit().await?;
        if count_supersede
            && saved.status != Status::Held
            && let Some(target) = superseded.filter(|target| target != &saved.id)
        {
            self.mark_fetched(std::slice::from_ref(&target)).await?;
            self.record_push_use(person_id, session_id, std::slice::from_ref(&target), true)
                .await?;
        }
        Ok(saved)
    }

    /// The request's project when the person is (or by the committed file becomes) a member.
    /// With no project id, exactly one membership for a non-`local:` repository is that project.
    pub(crate) async fn context_project(
        &self,
        person_id: &str,
        work: &WorkContext,
        device_id: Option<&str>,
    ) -> Result<Option<String>> {
        let mut tx = self.pool.begin().await?;
        let resolution = context_project_on(&mut tx, person_id, work, device_id).await?;
        tx.commit().await?;
        Ok(resolution.project_id)
    }

    /// How a request attaches. An explicit project id counts only when the person is already a
    /// member (capture joins first). `by_repository` is the single-membership fallback.
    /// The project of this folder. Whoever works in it is a member from then on.
    pub async fn project_of_work(
        &self,
        person_id: &str,
        work: &WorkContext,
        device_id: Option<&str>,
    ) -> Result<Option<String>> {
        let mut tx = self.pool.begin().await?;
        let found = context_project_on(&mut tx, person_id, work, device_id).await?;
        tx.commit().await?;
        Ok(found.project_id)
    }

    pub async fn resolve_project(
        &self,
        person_id: &str,
        work: &WorkContext,
    ) -> Result<ProjectResolution> {
        resolve_project_on(&self.pool, person_id, work).await
    }

    pub async fn get(&self, person_id: &str, memory_id: &str) -> Result<Memory> {
        self.get_visible(person_id, memory_id, false).await
    }

    /// `console` is the signed-in owner: archived project rows and replaced versions show.
    /// Otherwise an agent reads, see [`agent_visible`].
    pub async fn get_visible(
        &self,
        person_id: &str,
        memory_id: &str,
        console: bool,
    ) -> Result<Memory> {
        let scope = if console {
            visible_with_archive("m", "$1", true)
        } else {
            agent_visible("m", "$1")
        };
        let row = sqlx::query(&format!(
            "{MEMORY_SELECT_WITH_DETAIL} WHERE m.memory_id = $2 AND {scope}"
        ))
        .bind(person_id)
        .bind(memory_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound("memory".into()))?;
        let mut memories = vec![memory_from_row(&row)?];
        self.attach(person_id, &mut memories, console, !console)
            .await?;
        Ok(memories.remove(0))
    }

    /// Counts an explicit use (`get`, or an agent save that supersedes this memory).
    pub async fn mark_fetched(&self, memory_ids: &[String]) -> Result<()> {
        self.mark_agent_read(memory_ids, false).await
    }

    /// Counts a search hit. A hit is seen, not used.
    pub async fn mark_seen(&self, memory_ids: &[String]) -> Result<()> {
        if memory_ids.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        let ids: Vec<&str> = memory_ids.iter().map(String::as_str).collect();
        match crate::project::lock_memory_projects(&mut tx, &ids).await {
            Err(StoreError::Conflict(_)) => return Ok(()),
            result => result?,
        }
        sqlx::query(
            "INSERT INTO usage (memory_id, seen)
             SELECT memory_id, 1 FROM memories WHERE memory_id = ANY($1) ORDER BY memory_id
             ON CONFLICT (memory_id) DO UPDATE SET seen = usage.seen + 1",
        )
        .bind(memory_ids)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// A full-detail get is also a fetch. Count both in the same transaction.
    pub async fn mark_agent_read(&self, memory_ids: &[String], detail: bool) -> Result<()> {
        if memory_ids.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        let ids: Vec<&str> = memory_ids.iter().map(String::as_str).collect();
        match crate::project::lock_memory_projects(&mut tx, &ids).await {
            Err(StoreError::Conflict(_)) => return Ok(()),
            result => result?,
        }
        sqlx::query("UPDATE memories SET faded_at = NULL WHERE memory_id = ANY($1) AND faded_at IS NOT NULL")
            .bind(memory_ids)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO usage (memory_id, fetched, last_used_at, detail_opened)
             SELECT memory_id, 1, now(), $2 FROM memories WHERE memory_id = ANY($1) ORDER BY memory_id
             ON CONFLICT (memory_id) DO UPDATE SET fetched = usage.fetched + 1, last_used_at = now(),
                 detail_opened = usage.detail_opened + EXCLUDED.detail_opened",
        )
        .bind(memory_ids)
        .bind(i32::from(detail))
        .execute(&mut *tx)
        .await?;
        promote_candidates(&mut *tx, memory_ids, false).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Newest update first, paged by an opaque cursor. Only memories visible to the person.
    pub async fn list(&self, person_id: &str, filter: &ListFilter) -> Result<Page> {
        let limit = filter.limit.unwrap_or(100).clamp(1, 500);
        let (cursor_ts, cursor_id) = match filter.cursor.as_deref() {
            Some(cursor) => {
                let (ts, id) = cursor
                    .split_once('|')
                    .ok_or_else(|| StoreError::Validation("invalid cursor".into()))?;
                (Some(ts.to_owned()), Some(id.to_owned()))
            }
            None => (None, None),
        };
        let statuses: Vec<String> = filter
            .statuses
            .iter()
            .map(|s| s.as_str().to_owned())
            .collect();
        let include_archived = filter.include_archived && filter.project_id.is_some();
        let mut scope = if filter.see_forgotten {
            let owned = owned("m", "$1");
            if include_archived {
                owned
            } else {
                format!("{owned} AND {}", active_project_memory("m"))
            }
        } else {
            visible_with_archive("m", "$1", include_archived)
        };
        let q = filter.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
        let matches = search_matches("websearch_to_tsquery('english', $10)");
        let mut status_sql = status_match_sql("$5");
        // For an agent, what is kept away is a forgotten memory: listed only where those are.
        if filter.agent {
            if filter.see_forgotten {
                status_sql = format!("({status_sql} OR {})", kept_away("m"));
            } else {
                scope = format!("{scope} AND NOT {}", kept_away("m"));
            }
        }
        let rows = sqlx::query(&format!(
            "{MEMORY_SELECT}
             WHERE {scope} AND ($2::text IS NULL OR m.project_id = $2)
               AND ($3::text IS NULL OR m.scope = $3) AND ($4::text IS NULL OR m.kind = $4)
               AND {status_sql}
               AND ($6::text IS NULL OR (m.updated_at, m.memory_id) < ($6::timestamptz, $7::text))
               AND ($9::text IS NULL OR m.repo_branch = $9)
               AND ($10::text IS NULL OR {matches})
               AND ($11::text IS NULL OR ({TRUST_SQL}) = $11)
               AND (NOT $12 OR m.chat_id_hash IS NULL)
             ORDER BY m.updated_at DESC, m.memory_id DESC LIMIT $8"
        ))
        .bind(person_id)
        .bind(&filter.project_id)
        .bind(filter.scope.map(Scope::as_str))
        .bind(filter.kind.map(Kind::as_str))
        .bind(&statuses)
        .bind(cursor_ts)
        .bind(cursor_id)
        .bind(limit + 1)
        .bind(&filter.branch)
        .bind(q)
        .bind(filter.trust.map(TrustLevel::as_str))
        .bind(filter.agent)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| match &error {
            // 22007/22008/22P02: the cursor's timestamp does not parse.
            sqlx::Error::Database(e)
                if matches!(e.code().as_deref(), Some("22007" | "22008" | "22P02")) =>
            {
                StoreError::Validation("invalid cursor".into())
            }
            _ => error.into(),
        })?;
        let more = rows.len() as i64 > limit;
        let rows = &rows[..rows.len().min(limit as usize)];
        let next_cursor = match (more, rows.last()) {
            (true, Some(last)) => Some(format!(
                "{}|{}",
                last.try_get::<String, _>("cursor_ts")?,
                last.try_get::<String, _>("memory_id")?
            )),
            _ => None,
        };
        let mut memories = rows
            .iter()
            .filter_map(|row| collection_memory(row).transpose())
            .collect::<Result<Vec<_>>>()?;
        self.attach(person_id, &mut memories, include_archived, filter.agent)
            .await?;
        Ok(Page {
            memories,
            next_cursor,
        })
    }

    /// Fills `entities` and `links` (outgoing and incoming). A link whose other end the reader
    /// cannot see is left out, so links never reveal a hidden memory. For an `agent` that
    /// includes what is [`kept_away`].
    pub(crate) async fn attach(
        &self,
        person_id: &str,
        memories: &mut [Memory],
        include_archived: bool,
        agent: bool,
    ) -> Result<()> {
        if memories.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = memories.iter().map(|m| m.id.clone()).collect();
        let mut entities = entities_for(&self.pool, &ids).await?;
        let link_rows = sqlx::query(
            "SELECT source_id, target_id, relation, origin FROM links
              WHERE source_id = ANY($1) OR target_id = ANY($1) ORDER BY created_at, source_id, target_id",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await?;
        let own: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let others: Vec<String> = link_rows
            .iter()
            .flat_map(|r| {
                [
                    r.get::<String, _>("source_id"),
                    r.get::<String, _>("target_id"),
                ]
            })
            .filter(|id| !own.contains(id.as_str()))
            .collect();
        let mut scope = visible_with_archive("m", "$1", include_archived);
        if agent {
            scope = format!("{scope} AND NOT {}", kept_away("m"));
        }
        let readable: HashSet<String> = if others.is_empty() {
            HashSet::new()
        } else {
            sqlx::query_scalar(&format!(
                "SELECT m.memory_id FROM memories m WHERE m.memory_id = ANY($2) AND {scope}"
            ))
            .bind(person_id)
            .bind(&others)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .collect()
        };
        let mut links: HashMap<String, Vec<Link>> = HashMap::new();
        for row in &link_rows {
            let (source, target): (String, String) =
                (row.try_get("source_id")?, row.try_get("target_id")?);
            let link = Link {
                relation: parse(row, "relation")?,
                auto: row.try_get::<String, _>("origin")? == "auto",
                source: source.clone(),
                target: target.clone(),
            };
            for end in [&source, &target] {
                let other = if *end == source { &target } else { &source };
                if own.contains(end.as_str())
                    && (own.contains(other.as_str()) || readable.contains(other))
                {
                    links.entry(end.clone()).or_default().push(link.clone());
                }
            }
        }
        for memory in memories {
            memory.entities = entities.remove(&memory.id).unwrap_or_default();
            memory.links = links.remove(&memory.id).unwrap_or_default();
            // A local path is the owner's business; members and global readers do not get it.
            if memory.owner != person_id {
                memory.context.worktree = None;
            }
        }
        Ok(())
    }

    /// `helpful` or `wrong`. Feeds ranking and the stale label. A person has one vote per memory: a
    /// new vote replaces their earlier one, so a `helpful` after a `wrong` takes the `wrong` back
    /// (and clears a feedback label). Returns the lifecycle status and the cause from this transaction.
    pub async fn feedback(
        &self,
        person_id: &str,
        memory_id: &str,
        vote: Vote,
    ) -> Result<(Status, Option<String>)> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(&format!(
            "SELECT m.owner_id, m.status, m.stale_cause, m.scope, m.project_id FROM memories m WHERE m.memory_id = $2 AND {} FOR UPDATE OF m",
            agent_visible("m", "$1")
        ))
        .bind(person_id)
        .bind(memory_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("memory".into()))?;
        lock_project_memory(&mut tx, parse(&row, "scope")?, row.try_get("project_id")?).await?;
        let owner: String = row.try_get("owner_id")?;
        let status: Status = parse(&row, "status")?;
        let prior: Option<String> = row.try_get("stale_cause")?;
        let vote_text = if vote == Vote::Helpful {
            "helpful"
        } else {
            "wrong"
        };
        sqlx::query(
            "DELETE FROM usage_votes WHERE memory_id = $1 AND person_id = $2 AND vote <> $3",
        )
        .bind(memory_id)
        .bind(person_id)
        .bind(vote_text)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO usage_votes (memory_id, person_id, vote) VALUES ($1, $2, $3)
             ON CONFLICT DO NOTHING",
        )
        .bind(memory_id)
        .bind(person_id)
        .bind(vote_text)
        .execute(&mut *tx)
        .await?;
        let counts = sqlx::query(
            "INSERT INTO usage (memory_id, helpful, wrong)
             SELECT $1, count(*) FILTER (WHERE vote = 'helpful'), count(*) FILTER (WHERE vote = 'wrong')
               FROM usage_votes WHERE memory_id = $1
             ON CONFLICT (memory_id) DO UPDATE SET helpful = EXCLUDED.helpful, wrong = EXCLUDED.wrong
             RETURNING wrong, EXISTS (SELECT 1 FROM usage_votes
                                       WHERE memory_id = $1 AND person_id = $2 AND vote = 'wrong') AS owner_wrong",
        )
        .bind(memory_id)
        .bind(&owner)
        .fetch_one(&mut *tx)
        .await?;
        let wrong = counts.try_get::<i32, _>("wrong")?.max(0) as u32;
        let next = cause_after_votes(
            status,
            prior.as_deref(),
            wrong,
            counts.try_get("owner_wrong")?,
        )
        .map(str::to_owned);
        if next.as_deref() != prior.as_deref() {
            sqlx::query(
                "UPDATE memories SET stale_cause = $2, status_changed_at = now(), updated_at = now()
                  WHERE memory_id = $1",
            )
            .bind(memory_id)
            .bind(next.as_deref())
            .execute(&mut *tx)
            .await?;
        }
        if vote == Vote::Helpful {
            let ids = [memory_id.to_owned()];
            promote_candidates(&mut *tx, &ids, true).await?;
        }
        tx.commit().await?;
        Ok((status, next))
    }

    /// Pin or unpin. Personal pins are owner-only. A project pin may be changed by the memory
    /// owner, the project owner, or the server admin. The bucket advisory lock covers quota and order.
    pub async fn set_pinned(
        &self,
        person_id: &str,
        memory_id: &str,
        pinned: bool,
    ) -> Result<Option<i64>> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT m.owner_id, m.scope, m.project_id, m.status,
                    EXTRACT(EPOCH FROM m.pinned_at)::bigint AS pinned_at,
                    p.owner_id AS project_owner, (p.archived_at IS NOT NULL) AS archived
               FROM memories m
               LEFT JOIN projects p ON p.project_id = m.project_id
              WHERE m.memory_id = $1 AND m.status <> 'forgotten'
              FOR UPDATE OF m",
        )
        .bind(memory_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("memory".into()))?;
        let owner_id: String = row.try_get("owner_id")?;
        let project_id: Option<String> = row.try_get("project_id")?;
        let scope = parse(&row, "scope")?;
        let project_owner: Option<String> = row.try_get("project_owner")?;
        let archived: Option<bool> = row.try_get("archived")?;
        let is_admin = account_is_admin(&mut *tx, person_id).await?;
        let is_member = match project_id.as_deref() {
            Some(project) if scope == Scope::Project => {
                sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM project_members WHERE project_id = $1 AND person_id = $2)",
                )
                .bind(project)
                .bind(person_id)
                .fetch_one(&mut *tx)
                .await?
            }
            _ => false,
        };
        if scope == Scope::Global && owner_id == person_id {
            return Err(StoreError::Validation(
                "only personal and project memories can be pinned".into(),
            ));
        }
        if !may_edit_pin(
            person_id,
            is_admin,
            scope,
            &owner_id,
            project_owner.as_deref(),
            false,
            is_member,
        ) {
            return Err(StoreError::NotFound("memory".into()));
        }
        if archived == Some(true) {
            return Err(StoreError::Validation(
                "archived project memories are read-only".into(),
            ));
        }
        let limit = pin_limit(scope).ok_or_else(|| {
            StoreError::Validation("only personal and project memories can be pinned".into())
        })?;
        let bucket = match scope {
            Scope::Project => project_id
                .as_deref()
                .ok_or_else(|| StoreError::Validation("project memory has no project".into()))?,
            _ => person_id,
        };
        lock_project_memory(&mut tx, scope, project_id.as_deref()).await?;
        if pinned && parse::<Status>(&row, "status")? == Status::Superseded {
            return Err(StoreError::Validation(
                "superseded memories cannot be pinned".into(),
            ));
        }
        let old: Option<i64> = row.try_get("pinned_at")?;
        if old.is_some() == pinned {
            return Ok(old);
        }

        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtext(current_schema() || ':pins:' || $1), hashtext($2))",
        )
        .bind(scope.as_str())
        .bind(bucket)
        .execute(&mut *tx)
        .await?;
        if pinned {
            // Keep superseded pins in the quota so restoring a correction cannot exceed it.
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM memories WHERE pinned_at IS NOT NULL AND scope = $1
                   AND CASE WHEN $1 = 'project' THEN project_id = $2 ELSE owner_id = $2 END",
            )
            .bind(scope.as_str())
            .bind(bucket)
            .fetch_one(&mut *tx)
            .await?;
            if count >= limit {
                return Err(StoreError::Conflict(format!(
                    "{} pin limit of {limit} memories reached",
                    scope.as_str()
                )));
            }
        }
        let timestamp = sqlx::query_scalar(
            "UPDATE memories SET pinned_at = CASE WHEN $2 THEN now() END,
                    pin_position = CASE WHEN $2 THEN (
                        SELECT COALESCE(MAX(pin_position), 0) + 1 FROM memories
                         WHERE pin_position IS NOT NULL AND scope = $3
                           AND CASE WHEN $3 = 'project' THEN project_id = $4 ELSE owner_id = $4 END
                    ) END
               WHERE memory_id = $1 RETURNING EXTRACT(EPOCH FROM pinned_at)::bigint",
        )
        .bind(memory_id)
        .bind(pinned)
        .bind(scope.as_str())
        .bind(bucket)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(timestamp)
    }

    /// Replace the bucket order. `order` is the full set the caller last saw, in the new sequence.
    /// A mismatched set or position returns the current order and writes nothing.
    pub async fn reorder_pins(
        &self,
        person_id: &str,
        scope: Scope,
        project_id: Option<&str>,
        order: &[(String, i32)],
    ) -> Result<PinOrder> {
        if order.is_empty() || order.len() > 32 {
            return Err(StoreError::Validation(
                "pin order must list the bucket".into(),
            ));
        }
        if order
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<HashSet<_>>()
            .len()
            != order.len()
        {
            return Err(StoreError::Validation("pin order repeats a memory".into()));
        }
        let bucket = match scope {
            Scope::Personal => person_id.to_owned(),
            Scope::Project => project_id
                .filter(|id| !id.is_empty())
                .ok_or_else(|| StoreError::Validation("project pin order needs a project".into()))?
                .to_owned(),
            Scope::Global => {
                return Err(StoreError::Validation(
                    "only personal and project memories can be pinned".into(),
                ));
            }
        };
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtext(current_schema() || ':pins:' || $1), hashtext($2))",
        )
        .bind(scope.as_str())
        .bind(&bucket)
        .execute(&mut *tx)
        .await?;
        let rows = sqlx::query(
            "SELECT m.memory_id, m.owner_id, m.pin_position, p.owner_id AS project_owner,
                    (p.archived_at IS NOT NULL) AS archived
               FROM memories m
               LEFT JOIN projects p ON p.project_id = m.project_id
              WHERE m.pinned_at IS NOT NULL AND m.pin_position IS NOT NULL AND m.scope = $1
                AND CASE WHEN $1 = 'project' THEN m.project_id = $2 ELSE m.owner_id = $2 END
              ORDER BY m.pin_position, m.memory_id
              FOR UPDATE OF m",
        )
        .bind(scope.as_str())
        .bind(&bucket)
        .fetch_all(&mut *tx)
        .await?;
        let current: Vec<PinSlot> = rows
            .iter()
            .map(|row| {
                Ok(PinSlot {
                    id: row.try_get("memory_id")?,
                    position: row.try_get("pin_position")?,
                })
            })
            .collect::<Result<_>>()?;
        let is_admin = account_is_admin(&mut *tx, person_id).await?;
        let is_member = scope != Scope::Project
            || sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM project_members WHERE project_id = $1 AND person_id = $2)",
            )
            .bind(&bucket)
            .bind(person_id)
            .fetch_one(&mut *tx)
            .await?;
        let allowed = !rows.is_empty()
            && rows.iter().all(|row| {
                let owner: String = row.get("owner_id");
                let project_owner: Option<String> = row.get("project_owner");
                may_edit_pin(
                    person_id,
                    is_admin,
                    scope,
                    &owner,
                    project_owner.as_deref(),
                    false,
                    is_member,
                )
            });
        if !allowed {
            return Err(StoreError::NotFound("pin order".into()));
        }
        if rows
            .iter()
            .any(|row| row.get::<Option<bool>, _>("archived") == Some(true))
        {
            return Err(StoreError::Validation(
                "archived project memories are read-only".into(),
            ));
        }
        let seen: HashSet<(&str, i32)> =
            order.iter().map(|(id, pos)| (id.as_str(), *pos)).collect();
        let have: HashSet<(&str, i32)> = current
            .iter()
            .map(|slot| (slot.id.as_str(), slot.position))
            .collect();
        if seen != have {
            return Ok(PinOrder::Stale(current));
        }
        let ids: Vec<&str> = order.iter().map(|(id, _)| id.as_str()).collect();
        let positions: Vec<i32> = (1..=ids.len() as i32).collect();
        // Clear first so two rows can trade positions without tripping the unique index.
        sqlx::query("UPDATE memories SET pin_position = NULL WHERE memory_id = ANY($1)")
            .bind(&ids)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE memories AS m SET pin_position = u.pos
               FROM unnest($1::text[], $2::int[]) AS u(id, pos)
              WHERE m.memory_id = u.id",
        )
        .bind(&ids)
        .bind(&positions)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(PinOrder::Applied(
            ids.into_iter()
                .zip(positions)
                .map(|(id, position)| PinSlot {
                    id: id.to_owned(),
                    position,
                })
                .collect(),
        ))
    }

    /// Owner only. The row stays `forgotten` with its text, fields, embedding, entities and
    /// links kept, so saving the same thing again is a 409. Pending jobs are cancelled.
    /// The versions it replaced stay replaced, and agents no longer see them: see
    /// [`kept_away`]. The owner can bring one back with [`Store::restore`]. A handoff is not a
    /// version: forgetting one hides only that one, and the one before it is current again.
    /// True when this call forgot it, false when it already was forgotten.
    pub async fn forget(&self, person_id: &str, memory_id: &str) -> Result<bool> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT kind, status, scope, project_id FROM memories WHERE memory_id = $1 AND owner_id = $2 FOR UPDATE",
        )
        .bind(memory_id)
        .bind(person_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("memory".into()))?;
        lock_project_memory(&mut tx, parse(&row, "scope")?, row.try_get("project_id")?).await?;
        if row.try_get::<String, _>("status")? == "forgotten" {
            return Ok(false);
        }
        sqlx::query(
            "UPDATE memories SET status = 'forgotten', stale_cause = NULL, pinned_at = NULL, pin_position = NULL, status_changed_at = now(), updated_at = now()
              WHERE memory_id = $1",
        )
        .bind(memory_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM jobs WHERE kind IN ('embed','consolidate','link') AND job_key = $1 AND status = 'pending'")
            .bind(memory_id)
            .execute(&mut *tx)
            .await?;
        if row.try_get::<String, _>("kind")? == Kind::Handoff.as_str() {
            restore_previous_handoffs(&mut tx, person_id, memory_id).await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    /// Owner only. Makes an older version current again, after the person forgot the newer one.
    /// Which versions may come back is [`restorable`], the same check the console button uses.
    pub async fn restore(&self, person_id: &str, memory_id: &str) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT kind, scope, project_id, chat_id_hash, identity_hash FROM memories
              WHERE memory_id = $1 AND owner_id = $2",
        )
        .bind(memory_id)
        .bind(person_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("memory".into()))?;
        let scope: Scope = parse(&row, "scope")?;
        let project_id: Option<String> = row.try_get("project_id")?;
        // Lock order, as for a save: the status place, projects, then memory rows. A new status
        // of the same place waits, or is already current when the check below runs.
        if parse::<Kind>(&row, "kind")? == Kind::Status {
            lock_status_place(
                &mut tx,
                scope,
                project_id.as_deref(),
                row.try_get("chat_id_hash")?,
                person_id,
            )
            .await?;
        }
        lock_project_memory(&mut tx, scope, project_id.as_deref()).await?;
        // Every version connected to this one is locked, so no other restore or correction
        // changes one meanwhile. Projects come before rows, as for archive and save.
        let chain: Vec<String> = sqlx::query_scalar(
            "WITH RECURSIVE chain(id) AS (
                 SELECT $1::text
                 UNION
                 SELECT CASE WHEN l.source_id = chain.id THEN l.target_id ELSE l.source_id END
                   FROM chain JOIN links l ON (l.source_id = chain.id OR l.target_id = chain.id)
                        AND l.relation = 'supersedes')
             SELECT id FROM chain",
        )
        .bind(memory_id)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query(
            "SELECT 1 FROM projects WHERE project_id IN
                   (SELECT project_id FROM memories WHERE memory_id = ANY($1) AND scope = 'project')
              ORDER BY project_id FOR SHARE",
        )
        .bind(&chain)
        .fetch_all(&mut *tx)
        .await?;
        // Current rows first: a correction locks the version it replaces before any other.
        sqlx::query(
            "SELECT 1 FROM memories WHERE memory_id = ANY($1)
              ORDER BY (status <> 'active'), memory_id FOR UPDATE",
        )
        .bind(&chain)
        .fetch_all(&mut *tx)
        .await?;
        if restorable(&mut *tx, person_id, &[memory_id])
            .await?
            .is_empty()
        {
            return Err(StoreError::Conflict(
                "this version cannot be brought back: only an older version of a memory you forgot can, while no newer version is current"
                    .into(),
            ));
        }
        // One version is current: the ones this one replaced are replaced again.
        sqlx::query(
            "WITH RECURSIVE older(id) AS (
                 SELECT target_id FROM links WHERE source_id = $1 AND relation = 'supersedes'
                 UNION
                 SELECT l.target_id
                   FROM older JOIN links l ON l.source_id = older.id AND l.relation = 'supersedes')
             UPDATE memories SET status = 'superseded', stale_cause = NULL, status_changed_at = now(), updated_at = now()
              WHERE memory_id IN (SELECT id FROM older) AND memory_id <> $1 AND status = 'active'",
        )
        .bind(memory_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE memories SET status = 'active', stale_cause = NULL, status_changed_at = now(), updated_at = now()
              WHERE memory_id = $1",
        )
        .bind(memory_id)
        .execute(&mut *tx)
        .await?;
        take_back_identity(
            &mut tx,
            person_id,
            scope,
            project_id.as_deref(),
            memory_id,
            row.try_get("identity_hash")?,
            &chain,
        )
        .await?;
        crate::account::audit_tx(
            &mut tx,
            person_id,
            None,
            "memory_restored",
            Some(memory_id),
            serde_json::json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// A newer version with the same text took the identity of the restored one. It takes it back,
/// so saving that text again finds the restored version and not the forgotten one.
async fn take_back_identity(
    tx: &mut PgConnection,
    owner: &str,
    scope: Scope,
    project_id: Option<&str>,
    memory_id: &str,
    current: &str,
    chain: &[String],
) -> Result<()> {
    let others: Vec<(String, String)> = sqlx::query_as(
        "SELECT memory_id, identity_hash FROM memories WHERE memory_id = ANY($1) AND memory_id <> $2",
    )
    .bind(chain)
    .bind(memory_id)
    .fetch_all(&mut *tx)
    .await?;
    for (holder, hash) in others {
        if cairn_core::id::sha256_hex(&["superseded", memory_id, &hash]) == current
            && retire_identity_holder(tx, owner, scope.as_str(), project_id, &hash, &holder).await?
        {
            sqlx::query("UPDATE memories SET identity_hash = $2 WHERE memory_id = $1")
                .bind(memory_id)
                .bind(&hash)
                .execute(&mut *tx)
                .await?;
            break;
        }
    }
    Ok(())
}

/// Of the memories `ids`, those `person_id` may bring back: an older version of a memory they
/// forgot, with no current version above it or beside it, where every row read or changed is
/// theirs. A row beside it is current and shares an older version with it, which would leave two
/// current versions. The console button and the restore route both ask this.
pub(crate) async fn restorable<'e>(
    db: impl sqlx::PgExecutor<'e>,
    person_id: &str,
    ids: &[&str],
) -> Result<Vec<String>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(sqlx::query_scalar(
        "WITH RECURSIVE newer(origin, id) AS (
             SELECT id, id FROM unnest($1::text[]) AS id
             UNION
             SELECT newer.origin, l.source_id
               FROM newer JOIN links l ON l.target_id = newer.id AND l.relation = 'supersedes'),
         asked AS (
             SELECT newer.origin FROM newer
               JOIN memories m ON m.memory_id = newer.id
               LEFT JOIN project_members pm
                    ON m.scope = 'project' AND pm.project_id = m.project_id AND pm.person_id = $2
              GROUP BY newer.origin
             HAVING bool_or(m.status = 'forgotten') AND NOT bool_or(m.status = 'active')
                AND bool_and(m.owner_id = $2 OR pm.person_id IS NOT NULL)),
         older(origin, id) AS (
             SELECT origin, origin FROM asked
             UNION
             SELECT older.origin, l.target_id
               FROM older JOIN links l ON l.source_id = older.id AND l.relation = 'supersedes'),
         beside(origin, id) AS (
             SELECT origin, id FROM older
             UNION
             SELECT beside.origin, l.source_id
               FROM beside JOIN links l ON l.target_id = beside.id AND l.relation = 'supersedes'),
         blocked AS (
             SELECT beside.origin FROM beside
               JOIN memories m ON m.memory_id = beside.id AND m.status = 'active'
              WHERE NOT EXISTS (SELECT 1 FROM older
                     WHERE older.origin = beside.origin AND older.id = beside.id)
             UNION
             -- One status is current in a place, whether or not a link joins the two.
             SELECT asked.origin FROM asked
               JOIN memories m ON m.memory_id = asked.origin AND m.kind = 'status'
               JOIN memories other ON other.kind = 'status' AND other.status = 'active'
                    AND other.scope = m.scope AND other.project_id IS NOT DISTINCT FROM m.project_id
                    AND other.chat_id_hash IS NOT DISTINCT FROM m.chat_id_hash
                    AND (m.scope = 'project' OR other.owner_id = m.owner_id)
              WHERE NOT EXISTS (SELECT 1 FROM older
                     WHERE older.origin = asked.origin AND older.id = other.memory_id)
             UNION
             SELECT older.origin FROM older
               JOIN memories m ON m.memory_id = older.id
               LEFT JOIN projects p ON p.project_id = m.project_id
              WHERE (older.id = older.origin OR m.status = 'active')
                AND (m.owner_id <> $2 OR (m.scope = 'project' AND (p.archived_at IS NOT NULL
                     OR NOT EXISTS (SELECT 1 FROM project_members pm
                          WHERE pm.project_id = m.project_id AND pm.person_id = $2)))))
         SELECT asked.origin FROM asked JOIN memories m ON m.memory_id = asked.origin
          WHERE m.status = 'superseded' AND m.kind <> 'handoff'
            AND asked.origin NOT IN (SELECT origin FROM blocked)",
    )
    .bind(ids)
    .bind(person_id)
    .fetch_all(db)
    .await?)
}

/// Each handoff is the record of its own session. Forgetting one hides only that one, and the one
/// it replaced is current again, as in 0.1.24: from a forgotten one the walk continues to the one
/// before it.
async fn restore_previous_handoffs(
    tx: &mut PgConnection,
    person_id: &str,
    memory_id: &str,
) -> Result<()> {
    let ids: Vec<String> = sqlx::query_scalar(
        "WITH RECURSIVE down(id) AS (
             SELECT target_id FROM links WHERE source_id = $1 AND relation = 'supersedes'
             UNION
             SELECT l.target_id
               FROM down
               JOIN memories cur ON cur.memory_id = down.id AND cur.status = 'forgotten'
               JOIN links l ON l.source_id = down.id AND l.relation = 'supersedes')
         SELECT id FROM down",
    )
    .bind(memory_id)
    .fetch_all(&mut *tx)
    .await?;
    if ids.is_empty() {
        return Ok(());
    }
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    crate::project::lock_memory_projects(tx, &refs).await?;
    // Active and superseded versions above count as not forgotten.
    sqlx::query(
        "WITH RECURSIVE newer(origin, id) AS (
             SELECT id, id FROM unnest($1::text[]) AS id
             UNION
             SELECT newer.origin, l.source_id
               FROM newer JOIN links l ON l.target_id = newer.id AND l.relation = 'supersedes')
         UPDATE memories AS m
            SET status = 'active', stale_cause = NULL, status_changed_at = now(), updated_at = now()
          WHERE m.memory_id = ANY($1) AND m.kind = 'handoff' AND m.owner_id = $2
            AND m.status = 'superseded'
            AND NOT EXISTS (
                  SELECT 1 FROM newer JOIN memories s ON s.memory_id = newer.id
                   WHERE newer.origin = m.memory_id AND newer.id <> newer.origin
                     AND s.status <> 'forgotten')",
    )
    .bind(&ids)
    .bind(person_id)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// After a wrong automatic merge is split, the replaced note is current again, unless another
/// version still replaces it.
pub(crate) async fn restore_if_unsuperseded(tx: &mut PgConnection, memory_id: &str) -> Result<()> {
    sqlx::query(
        "UPDATE memories
            SET status = 'active', stale_cause = NULL, status_changed_at = now(), updated_at = now()
          WHERE memory_id = $1 AND status = 'superseded'
            AND NOT EXISTS (SELECT 1 FROM links
                 WHERE target_id = $1 AND relation = 'supersedes')",
    )
    .bind(memory_id)
    .execute(tx)
    .await?;
    Ok(())
}

/// Writes one agent link. `supersedes` needs a target the person may replace: their own memory, or
/// another project memory when the new one is project-scoped in the same project.
pub(crate) async fn link_tx(
    tx: &mut PgConnection,
    person_id: &str,
    source: &str,
    source_scope: Scope,
    source_project: Option<&str>,
    target: &str,
    relation: Relation,
) -> Result<()> {
    if source == target {
        return Err(StoreError::Validation(
            "a memory cannot link to itself".into(),
        ));
    }
    let row = sqlx::query(&format!(
        "SELECT m.owner_id, m.scope, m.project_id FROM memories m WHERE m.memory_id = $2 AND {}
           AND m.chat_id_hash IS NOT DISTINCT FROM (SELECT chat_id_hash FROM memories WHERE memory_id = $3)",
        agent_visible("m", "$1")
    ))
    .bind(person_id)
    .bind(target)
    .bind(source)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| StoreError::NotFound(format!("memory {target}")))?;
    lock_project_memory(tx, parse(&row, "scope")?, row.try_get("project_id")?).await?;
    if relation == Relation::Supersedes {
        let owner: String = row.try_get("owner_id")?;
        let same_project = parse::<Scope>(&row, "scope")? == Scope::Project
            && source_scope == Scope::Project
            && row.try_get::<Option<String>, _>("project_id")?.as_deref() == source_project;
        if owner != person_id && !same_project {
            return Err(StoreError::Forbidden(
                "cannot supersede another person's memory".into(),
            ));
        }
        let reverse: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM links WHERE source_id = $1 AND target_id = $2 AND relation = 'supersedes')",
        )
        .bind(target)
        .bind(source)
        .fetch_one(&mut *tx)
        .await?;
        if reverse {
            return Err(StoreError::Validation(format!(
                "{target} already replaces {source}; change the text to save it as a new version."
            )));
        }
    }
    sqlx::query(
        "INSERT INTO links (source_id, target_id, relation, origin) VALUES ($1, $2, $3, 'agent')
         ON CONFLICT (source_id, target_id, relation) DO NOTHING",
    )
    .bind(source)
    .bind(target)
    .bind(relation.as_str())
    .execute(&mut *tx)
    .await?;
    if relation == Relation::Supersedes {
        sqlx::query("UPDATE memories SET status = 'superseded', stale_cause = NULL, status_changed_at = now(), updated_at = now() WHERE memory_id = $1 AND status = 'active'")
            .bind(target)
            .execute(tx)
            .await?;
    }
    Ok(())
}

fn applies_when_from_row(row: &PgRow) -> Result<Option<AppliesWhen>> {
    row.try_get::<Option<serde_json::Value>, _>("applies_when")?
        .map(serde_json::from_value)
        .transpose()
        .map_err(|error| StoreError::Validation(error.to_string()))
}

struct Target {
    scope: Scope,
    project_id: Option<String>,
    status: Status,
    identity_hash: String,
    detail: String,
    applies_when: Option<AppliesWhen>,
}

/// One correction-target read. `for_update` holds the row until the transaction ends.
async fn correction_row(
    tx: &mut PgConnection,
    person_id: &str,
    target: &str,
    chat_hash: Option<&str>,
    for_update: bool,
) -> Result<Option<PgRow>> {
    let lock = if for_update { " FOR UPDATE" } else { "" };
    Ok(sqlx::query(&format!(
        "SELECT m.owner_id, m.scope, m.project_id, m.status, m.identity_hash, m.detail, m.applies_when
           FROM memories m WHERE m.memory_id = $2 AND {}
            AND m.chat_id_hash IS NOT DISTINCT FROM $3{lock}",
        agent_visible("m", "$1")
    ))
    .bind(person_id)
    .bind(target)
    .bind(chat_hash)
    .fetch_optional(&mut *tx)
    .await?)
}

/// Authorizes a correction target, then locks it. Missing and hidden targets share one
/// not-found error, so the caller learns nothing about a row they cannot see.
async fn correction_target(
    tx: &mut PgConnection,
    person_id: &str,
    target: Option<&str>,
    source_scope: Scope,
    project_id: Option<&str>,
    chat_hash: Option<&str>,
) -> Result<Option<Target>> {
    let Some(target) = target else {
        return Ok(None);
    };
    // The project being written is refused before a hidden target looks missing.
    // No row lock here: project locks are taken below, in id order, after this read.
    if source_scope == Scope::Project
        && let Some(id) = project_id
    {
        crate::project::reject_archived_project(tx, id).await?;
    }
    let row = correction_row(tx, person_id, target, chat_hash, false)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("memory {target}")))?;
    let owner: String = row.try_get("owner_id")?;
    let scope: Scope = parse(&row, "scope")?;
    let target_project: Option<String> = row.try_get("project_id")?;
    let same_project = scope == Scope::Project
        && source_scope == Scope::Project
        && target_project.as_deref() == project_id;
    if owner != person_id && !same_project {
        return Err(StoreError::Forbidden(
            "cannot supersede another person's memory".into(),
        ));
    }
    // Lock order: status place, projects, then memory rows, the same order archive uses.
    let mut project_ids: Vec<&str> = Vec::new();
    if source_scope == Scope::Project
        && let Some(id) = project_id
    {
        project_ids.push(id);
    }
    if scope == Scope::Project
        && let Some(id) = target_project.as_deref()
        && !project_ids.contains(&id)
    {
        project_ids.push(id);
    }
    project_ids.sort_unstable();
    for id in project_ids {
        lock_project_memory(tx, Scope::Project, Some(id)).await?;
    }
    let row = correction_row(tx, person_id, target, chat_hash, true)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("memory {target}")))?;
    let status: Status = parse(&row, "status")?;
    if status != Status::Active {
        return Err(StoreError::Conflict(format!(
            "{target} is no longer the current version; get its current version and save again with supersedes set to it."
        )));
    }
    Ok(Some(Target {
        scope: parse(&row, "scope")?,
        project_id: row.try_get("project_id")?,
        status,
        identity_hash: row.try_get("identity_hash")?,
        detail: row.try_get("detail")?,
        applies_when: applies_when_from_row(&row)?,
    }))
}

/// A read confirms system candidates. Agent candidates need a correction or a helpful vote.
pub(crate) async fn promote_candidates<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    memory_ids: &[String],
    include_agent: bool,
) -> Result<()> {
    if memory_ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "UPDATE memories SET rank = 'normal'
          WHERE memory_id = ANY($1) AND rank = 'candidate' AND ($2 OR origin = 'system')",
    )
    .bind(memory_ids)
    .bind(include_agent)
    .execute(db)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)] // the save path threads its context through; a struct would only rename it
pub(crate) async fn save_in_tx(
    tx: &mut PgConnection,
    person_id: &str,
    mut input: SaveInput,
    work: &WorkContext,
    source: &SaveSource,
    device_id: Option<&str>,
    project_id: Option<&str>,
    embedding: Option<&[f32]>,
    hold: bool,
) -> Result<Saved> {
    let aliases: Vec<String> = input
        .aliases
        .iter()
        .map(|alias| cairn_core::capture::redact_sensitive_content(alias.trim()))
        .collect();
    input.aliases = aliases.clone();
    let mut new = match source {
        SaveSource::Agent | SaveSource::Request(_) => {
            if input.kind == Kind::Preference {
                return Err(StoreError::Validation(
                    "Use kind=rule and scope=personal. Put an example in detail.".into(),
                ));
            }
            if input.kind == Kind::Note {
                return Err(StoreError::Validation(
                    "Choose a specific kind, for example fact, and provide a reason.".into(),
                ));
            }
            prepare_coached_save(input, work, project_id.is_some(), now_seconds())?
        }
        SaveSource::StrictAgent | SaveSource::ImportedChat(_) => prepare_save(
            input,
            work,
            project_id.is_some(),
            Origin::Agent,
            now_seconds(),
        )?,
        SaveSource::System => prepare_save(
            input,
            work,
            project_id.is_some(),
            Origin::System,
            now_seconds(),
        )?,
    };
    if let SaveSource::ImportedChat(hash) = source {
        new.tag_chat(hash.clone(), true);
    }
    let effective_project = if new.scope == Scope::Global || new.chat_id_hash.is_some() {
        None
    } else {
        project_id
    };
    if new.kind == Kind::Status {
        lock_status_place(
            tx,
            new.scope,
            effective_project,
            new.chat_id_hash.as_ref().map(|hash| hash.as_str()),
            person_id,
        )
        .await?;
    }
    let chat_hash = new.chat_id_hash.as_ref().map(|hash| hash.as_str());
    let pending = if !hold && new.origin == Origin::Agent && new.supersedes.is_some() {
        sqlx::query_scalar::<_, String>(
            "SELECT memory_id FROM memories WHERE owner_id = $1 AND scope = $2
               AND coalesce(project_id, '') = coalesce($3, '') AND identity_hash = $4 AND status = 'held'
               AND reason = $5 AND detail = $6
               AND held_supersedes IS NOT DISTINCT FROM $7 AND held_contradicts IS NOT DISTINCT FROM $8",
        )
        .bind(person_id)
        .bind(new.scope.as_str())
        .bind(effective_project)
        .bind(held_correction_identity(&new.identity_hash))
        .bind(&new.reason)
        .bind(new.detail.as_deref().unwrap_or_default())
        .bind(new.supersedes.as_deref())
        .bind(new.contradicts.as_deref())
        .fetch_optional(&mut *tx)
        .await?
    } else {
        None
    };
    if pending.is_none()
        && let Some(target) = correction_target(
            tx,
            person_id,
            new.supersedes.as_deref(),
            new.scope,
            effective_project,
            chat_hash,
        )
        .await?
    {
        // A reason-only correction keeps the detail, but never carries it into a wider scope.
        if new.detail.is_none()
            && target.status == Status::Active
            && target.identity_hash == new.identity_hash
            && target.scope == new.scope
            && target.project_id.as_deref() == effective_project
            && !target.detail.is_empty()
        {
            new.detail = Some(target.detail);
        }
        if new.applies_when.is_missing() {
            new.applies_when = AppliesWhenField::inherited(target.applies_when);
        }
    }
    if new.scope == Scope::Global
        && new.origin == Origin::Agent
        && let Err(reason) = library_check(tx, person_id, &new, &aliases).await?
    {
        return Err(StoreError::Validation(format!(
            "Library entries must not name projects, repo files or memory ids ({reason}); save it with scope project instead."
        )));
    }
    if let Some(id) = pending {
        accept_held_in_tx(
            tx,
            person_id,
            &id,
            new.supersedes.as_deref(),
            new.applies_when
                .is_explicit()
                .then(|| new.applies_when.stored()),
        )
        .await?;
        return Ok(duplicate_receipt(id, Status::Active));
    }
    let saved = insert_memory(
        tx,
        person_id,
        project_id,
        &new,
        None,
        device_id,
        matches!(source, SaveSource::Agent | SaveSource::Request(_)),
        embedding,
        hold,
    )
    .await?;
    if !saved.deduplicated {
        insert_agent_aliases(tx, &saved.id, &aliases).await?;
    }
    Ok(saved)
}

async fn lock_project_memory(
    tx: &mut PgConnection,
    scope: Scope,
    project_id: Option<&str>,
) -> Result<()> {
    if scope == Scope::Project
        && let Some(id) = project_id
    {
        crate::project::lock_active_project(tx, id).await?;
    }
    Ok(())
}

/// Frees the identity slot so a successor with the same kind, title, summary and fields can
/// insert. Retires this version, or a superseded row still holding the hash. Returns whether a
/// row was retired.
async fn retire_identity_holder(
    tx: &mut PgConnection,
    owner_id: &str,
    scope: &str,
    project_id: Option<&str>,
    identity_hash: &str,
    version_id: &str,
) -> Result<bool> {
    let holder: Option<(String, String)> = sqlx::query_as(
        "SELECT memory_id, status FROM memories
          WHERE owner_id = $1 AND scope = $2 AND coalesce(project_id, '') = coalesce($3, '')
            AND identity_hash = $4 FOR UPDATE",
    )
    .bind(owner_id)
    .bind(scope)
    .bind(project_id)
    .bind(identity_hash)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some((holder, status)) = holder
        && (holder == version_id || status == Status::Superseded.as_str())
    {
        let retired = cairn_core::id::sha256_hex(&["superseded", &holder, identity_hash]);
        sqlx::query("UPDATE memories SET identity_hash=$2 WHERE memory_id=$1")
            .bind(&holder)
            .bind(retired)
            .execute(&mut *tx)
            .await?;
        return Ok(true);
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
async fn insert_memory_row(
    tx: &mut PgConnection,
    id: &str,
    person_id: &str,
    project_id: Option<&str>,
    new: &NewMemory,
    device_id: Option<&str>,
    rank: &str,
    hold: bool,
) -> Result<Option<String>> {
    let pending = new.supersedes.as_deref().filter(|_| hold);
    let identity = if pending.is_some() {
        held_correction_identity(&new.identity_hash)
    } else {
        new.identity_hash.clone()
    };
    Ok(sqlx::query_scalar(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary, reason, fields,
                               evidence, evidence_count, evidence_hash, identity_hash,
                               repo, repo_branch, repo_worktree, repo_commit, expires_at, origin, device_id, rank, detail, chat_id_hash, applies_here, applies_when,
                               status, held_supersedes, held_identity_hash, held_contradicts)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17, to_timestamp($18), $19, $20, $21, $22, $23, $24, $25,
                 CASE WHEN $26 THEN 'held' ELSE 'active' END, $27, $28, $29)
         ON CONFLICT (owner_id, scope, (coalesce(project_id, '')), identity_hash) DO NOTHING
         RETURNING memory_id",
    )
    .bind(id)
    .bind(person_id)
    .bind(project_id)
    .bind(new.scope.as_str())
    .bind(new.kind.as_str())
    .bind(&new.title)
    .bind(&new.summary)
    .bind(&new.reason)
    .bind(new.fields.to_json())
    .bind(&new.evidence)
    .bind(new.evidence.len() as i32)
    .bind(&new.evidence_hash)
    .bind(identity)
    .bind(&new.context.repo)
    .bind(&new.context.branch)
    .bind(&new.context.worktree)
    .bind(&new.context.commit)
    .bind(new.expires_at.map(|t| t as f64))
    .bind(new.origin.as_str())
    .bind(device_id)
    .bind(rank)
    .bind(new.detail.as_deref().unwrap_or_default())
    .bind(new.chat_id_hash.as_ref().map(|hash| hash.as_str()))
    .bind(new.applies_here)
    .bind(new.applies_when.stored_value())
    .bind(hold)
    .bind(pending)
    .bind(pending.map(|_| new.identity_hash.as_str()))
    .bind(new.contradicts.as_deref().filter(|_| hold))
    .fetch_optional(&mut *tx)
    .await?)
}

/// A new save lists existing rules and decisions at least this close as related.
const RELATED_AT: f32 = 0.60;

/// The closest active neighbour at cosine >= `SIMILAR_AT` in this save's cohort, if the caller
/// supplied a vector. Exact-identity rows are left for the conflict path. Global, system, handoff,
/// status, `supersedes` and `contradicts` saves get no similar hint.
/// An eligible vector lookup can append an advisory ID and title. On its own it never merges,
/// supersedes, or changes rank.
async fn nearest_similar(
    tx: &mut PgConnection,
    person_id: &str,
    project_id: Option<&str>,
    new: &NewMemory,
    vector: &[f32],
) -> Result<Option<(String, String)>> {
    if new.origin != Origin::Agent
        || new.kind == Kind::Handoff
        || new.kind == Kind::Status
        || new.supersedes.is_some()
        || new.contradicts.is_some()
        || new.scope == Scope::Global
    {
        return Ok(None);
    }
    let vector = crate::embed::vector_text(vector);
    let threshold = f64::from(SIMILAR_AT);
    let similar: Vec<(String, String, String)> = match new.scope {
        Scope::Personal => {
            sqlx::query_as(
                "WITH cohort AS MATERIALIZED (
                    SELECT m.memory_id, m.title, m.summary, m.embedding FROM memories m
                     WHERE m.embedding IS NOT NULL AND m.status = 'active' AND m.stale_cause IS NULL
                       AND m.kind = $4 AND m.scope = 'personal' AND m.owner_id = $2
                       AND m.chat_id_hash IS NOT DISTINCT FROM $7
                       -- rules and preferences apply everywhere; other personal kinds stay in the place they were saved
                       AND (m.kind IN ('rule','preference') OR coalesce(m.project_id, '') = coalesce($3, ''))
                       AND NOT (m.identity_hash = $5 AND coalesce(m.project_id, '') = coalesce($3, ''))
                 )
                 SELECT memory_id, title, summary FROM cohort
                  WHERE 1 - (embedding <=> $1::vector) >= $6
                  ORDER BY embedding <=> $1::vector, memory_id
                  LIMIT $8",
            )
            .bind(&vector)
            .bind(person_id)
            .bind(project_id)
            .bind(new.kind.as_str())
            .bind(&new.identity_hash)
            .bind(threshold)
            .bind(new.chat_id_hash.as_ref().map(|hash| hash.as_str()))
            .bind(cairn_core::process::consolidate::CANDIDATES as i64)
            .fetch_all(&mut *tx)
            .await?
        }
        Scope::Project => {
            let Some(project_id) = project_id else {
                return Ok(None);
            };
            sqlx::query_as(
                "WITH cohort AS MATERIALIZED (
                    SELECT m.memory_id, m.title, m.summary, m.embedding FROM memories m
                     WHERE m.embedding IS NOT NULL AND m.status = 'active' AND m.stale_cause IS NULL
                       AND m.kind = $4 AND m.scope = 'project' AND m.project_id = $3
                       AND EXISTS (SELECT 1 FROM project_members pm
                                    WHERE pm.project_id = m.project_id AND pm.person_id = m.owner_id)
                       AND NOT (m.owner_id = $2 AND m.identity_hash = $5
                                AND coalesce(m.project_id, '') = coalesce($3, ''))
                 )
                 SELECT memory_id, title, summary FROM cohort
                  WHERE 1 - (embedding <=> $1::vector) >= $6
                  ORDER BY embedding <=> $1::vector, memory_id
                  LIMIT $7",
            )
            .bind(&vector)
            .bind(person_id)
            .bind(project_id)
            .bind(new.kind.as_str())
            .bind(&new.identity_hash)
            .bind(threshold)
            .bind(cairn_core::process::consolidate::CANDIDATES as i64)
            .fetch_all(&mut *tx)
            .await?
        }
        Scope::Global => Vec::new(),
    };
    let claim = format!("{} {}", new.title, new.summary);
    Ok(similar
        .into_iter()
        .find(|(_, title, summary)| {
            cairn_core::process::consolidate::duplicate_claim(&claim, &format!("{title} {summary}"))
        })
        .map(|(id, title, _)| (id, title)))
}

/// Up to two active rules or decisions in this save's personal (not chat) or project cohort, closest first. Chat saves get none.
async fn related_lines(
    tx: &mut PgConnection,
    id: &str,
    person_id: &str,
    project_id: Option<&str>,
    vector: &[f32],
) -> Result<Vec<String>> {
    let vector = crate::embed::vector_text(vector);
    let rows = sqlx::query(
        "SELECT m.memory_id, m.kind, m.title
           FROM memories m
          WHERE m.status = 'active' AND m.stale_cause IS NULL AND m.kind IN ('rule','decision') AND m.memory_id <> $1
            AND m.embedding IS NOT NULL
            AND ((m.scope = 'personal' AND m.owner_id = $2 AND m.chat_id_hash IS NULL
                  AND (NOT m.applies_here OR m.project_id IS NOT DISTINCT FROM $3))
                 OR (m.scope = 'project' AND m.project_id IS NOT DISTINCT FROM $3 AND $3 IS NOT NULL))
            AND 1 - (m.embedding <=> $4::vector) >= $5
          ORDER BY m.embedding <=> $4::vector
          LIMIT 2",
    )
    .bind(id)
    .bind(person_id)
    .bind(project_id)
    .bind(&vector)
    .bind(f64::from(RELATED_AT))
    .fetch_all(&mut *tx)
    .await?;
    let mut lines = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.try_get("memory_id")?;
        let kind: String = row.try_get("kind")?;
        let title: String = row.try_get("title")?;
        let title: String = title.chars().take(60).collect();
        lines.push(format!(
            "Related {kind} {id} '{title}': check it still agrees."
        ));
    }
    Ok(lines)
}

/// The advisory-lock key for one status place.
/// Scope, effective project, chat hash, and the owner for non-project scopes.
fn status_place_key(
    scope: Scope,
    project_id: Option<&str>,
    chat_hash: Option<&str>,
    owner: &str,
) -> String {
    let owner = if scope == Scope::Project { "" } else { owner };
    format!(
        "status:{}:{}:{}:{}",
        scope.as_str(),
        project_id.unwrap_or(""),
        chat_hash.unwrap_or(""),
        owner
    )
}

/// Serializes status saves of one place, so two first statuses cannot both stay active.
async fn lock_status_place(
    tx: &mut PgConnection,
    scope: Scope,
    project_id: Option<&str>,
    chat_hash: Option<&str>,
    owner: &str,
) -> Result<()> {
    let place = status_place_key(scope, project_id, chat_hash, owner);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(&place)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// Inserts a derived memory with its entities, usage row, agent links and embed job. An identical
/// memory (same owner, scope, project and identity hash) returns as a duplicate. A forgotten one
/// is a 409. `fixed_id` is for a caller that already chose the id.
#[allow(clippy::too_many_arguments)] // the save path threads its context through; a struct would only rename it
pub(crate) async fn insert_memory(
    tx: &mut PgConnection,
    person_id: &str,
    project_id: Option<&str>,
    new: &NewMemory,
    fixed_id: Option<&str>,
    device_id: Option<&str>,
    coach: bool,
    embedding: Option<&[f32]>,
    hold: bool,
) -> Result<Saved> {
    lock_project_memory(tx, new.scope, project_id).await?;
    let project_id = if new.scope == Scope::Global || new.chat_id_hash.is_some() {
        None
    } else {
        project_id
    };
    if new.kind == Kind::Status {
        lock_status_place(
            tx,
            new.scope,
            project_id,
            new.chat_id_hash.as_ref().map(|hash| hash.as_str()),
            person_id,
        )
        .await?;
    }
    let id = fixed_id.map_or_else(|| new_id("mem"), str::to_owned);
    let (mut hints, gates) = if coach && new.kind != Kind::Handoff {
        let duplicate = crate::consolidate::save_duplicate(tx, person_id, project_id, new).await?;
        split_gates(save_hints(
            &new.title,
            &new.summary,
            &new.reason,
            &new.fields,
            duplicate
                .as_ref()
                .map(|(id, title)| (id.as_str(), title.as_str())),
        ))
    } else {
        (Vec::new(), Vec::new())
    };
    // Only the hints about what a pushed card shows hide a note. The rest is advice.
    let rank = if new.chat_candidate
        || !gates.is_empty()
        || (new.origin == Origin::System && new.kind != Kind::Handoff && new.scope != Scope::Global)
        || (new.scope == Scope::Global && new.origin == Origin::Agent)
    {
        Rank::Candidate
    } else {
        Rank::Normal
    };
    if insert_memory_row(
        tx,
        &id,
        person_id,
        project_id,
        new,
        device_id,
        rank.as_str(),
        hold,
    )
    .await?
    .is_none()
        && let Some(saved) = resolve_identity_conflict(
            tx,
            &id,
            person_id,
            project_id,
            new,
            device_id,
            rank.as_str(),
            coach,
            &mut hints,
            &gates,
            hold,
        )
        .await?
    {
        return Ok(saved);
    }
    let (kinds, names): (Vec<&str>, Vec<&str>) = new
        .entities
        .iter()
        .map(|e| (e.kind.as_str(), e.name.as_str()))
        .unzip();
    sqlx::query("INSERT INTO entities (memory_id, kind, name) SELECT $1, k, n FROM unnest($2::text[], $3::text[]) AS t(k, n) ON CONFLICT DO NOTHING")
        .bind(&id)
        .bind(&kinds)
        .bind(&names)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO usage (memory_id) VALUES ($1)")
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    if !hold {
        save_links(tx, person_id, &id, project_id, new).await?;
    }
    enqueue_tx(tx, JobKind::Embed, &id).await?;
    if !hold && new.kind != Kind::Handoff {
        enqueue_tx(tx, JobKind::Link, &id).await?;
    }
    if !hold && new.kind == Kind::Status {
        supersede_older_statuses(
            tx,
            &id,
            new.scope,
            project_id,
            new.chat_id_hash.as_ref().map(|hash| hash.as_str()),
            person_id,
        )
        .await?;
    }
    if let Some(vector) = embedding
        && let Some((similar_id, title)) =
            nearest_similar(tx, person_id, project_id, new, vector).await?
        && similar_id != id
    {
        let title: String = title.chars().take(60).collect();
        hints.push(format!(
            "Similar to {similar_id} '{title}': if this is the same lesson, save again with supersedes={similar_id}; otherwise keep both."
        ));
    }
    let related = match embedding {
        Some(vector)
            if new.origin == Origin::Agent
                && new.kind != Kind::Handoff
                && !new.from_chat
                && new.chat_id_hash.is_none() =>
        {
            related_lines(tx, &id, person_id, project_id, vector).await?
        }
        _ => Vec::new(),
    };
    let suggest = if hold {
        None
    } else {
        share_suggestion(tx, person_id, &id, new).await?
    };
    Ok(Saved {
        id,
        status: if hold { Status::Held } else { Status::Active },
        deduplicated: false,
        hints,
        related,
        suggest,
        not_shown: not_shown_reason(new, new.applies_when.stored().as_ref(), &gates, true),
    })
}

/// Split coaching into the reply texts and the reasons of the hints that hide a note.
pub(crate) fn split_gates(hints: Vec<Hint>) -> (Vec<String>, Vec<&'static str>) {
    let gates = hints.iter().filter_map(|hint| hint.gate).collect();
    (hints.into_iter().map(|hint| hint.text).collect(), gates)
}

/// Why an agent save will not be pushed on its own: a hint about its card, a group chat, the
/// Library, or an `applies_when` that no entity of the note can answer. The group-chat reason holds
/// only while the row is a candidate; the other reasons hold whatever its rank.
fn not_shown_reason(
    new: &NewMemory,
    applies_when: Option<&AppliesWhen>,
    gates: &[&str],
    candidate: bool,
) -> Option<String> {
    if new.origin != Origin::Agent || new.kind == Kind::Handoff {
        return None;
    }
    if new.chat_candidate && candidate {
        return Some("it came from a group chat and waits for a helpful vote".into());
    }
    if new.scope == Scope::Global {
        return Some(if new.kind == Kind::Rule {
            "a Library rule can arrive as a new-rule or command card once it leaves candidate rank; other Library entries are found by search".into()
        } else {
            "a Library entry is found by search".into()
        });
    }
    if !gates.is_empty() {
        return Some(gates.join(" and "));
    }
    applies_when
        .filter(|selector| selector.matches_no_entity(&new.entities))
        .map(|_| {
            "its applies_when matches none of the note's own files or commands, and applies_when adds none: name them in the text or evidence".into()
        })
}

impl Store {
    /// The owner can accept a held save, including one distilled by the system.
    pub async fn accept_held(&self, person_id: &str, id: &str) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        accept_held_in_tx(&mut tx, person_id, id, None, None).await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn accept_held_in_tx(
    tx: &mut PgConnection,
    owner: &str,
    id: &str,
    supplied_target: Option<&str>,
    supplied_selector: Option<Option<AppliesWhen>>,
) -> Result<()> {
    let row = sqlx::query(&format!(
        "SELECT m.scope, m.kind, m.project_id, m.chat_id_hash, m.held_supersedes,
                m.held_identity_hash, m.held_contradicts, m.applies_when, m.status
         FROM memories m WHERE m.memory_id = $1 AND m.owner_id = $2 AND {}
           AND (m.scope <> 'project' OR EXISTS (SELECT 1 FROM project_members
                WHERE project_id = m.project_id AND person_id = $2))",
        visible("m", "$2")
    ))
    .bind(id)
    .bind(owner)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| StoreError::NotFound("memory".into()))?;
    if parse::<Status>(&row, "status")? != Status::Held {
        return Err(StoreError::Conflict("the memory is no longer held".into()));
    }
    let scope: Scope = parse(&row, "scope")?;
    let kind: Kind = parse(&row, "kind")?;
    let project: Option<&str> = row.try_get("project_id")?;
    let chat: Option<&str> = row.try_get("chat_id_hash")?;
    let target: Option<&str> = row.try_get("held_supersedes")?;
    let contradicts: Option<&str> = row.try_get("held_contradicts")?;
    if supplied_target.is_some_and(|supplied| Some(supplied) != target) {
        return Err(StoreError::Conflict(
            "the held note proposes a different correction".into(),
        ));
    }
    if let Some(selector) = supplied_selector
        && selector != applies_when_from_row(&row)?
    {
        return Err(StoreError::Conflict(
            "applies_when differs from the stored memory".into(),
        ));
    }
    if kind == Kind::Status {
        lock_status_place(tx, scope, project, chat, owner).await?;
    }
    if let (Some(target), Some(identity)) = (
        target,
        row.try_get::<Option<&str>, _>("held_identity_hash")?,
    ) {
        let current = correction_target(tx, owner, Some(target), scope, project, chat).await?;
        if let Some(project) = current
            .as_ref()
            .filter(|target| target.scope == Scope::Project)
            .and_then(|target| target.project_id.as_deref())
        {
            sqlx::query(
                "SELECT 1 FROM project_members WHERE project_id = $1 AND person_id = $2 FOR SHARE",
            )
            .bind(project)
            .bind(owner)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("memory {target}")))?;
        }
        let occupant: Option<String> = sqlx::query_scalar(
            "SELECT memory_id FROM memories WHERE owner_id = $1 AND scope = $2
              AND coalesce(project_id, '') = coalesce($3, '') AND identity_hash = $4 FOR UPDATE",
        )
        .bind(owner)
        .bind(scope.as_str())
        .bind(project)
        .bind(identity)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(occupant) = occupant {
            if occupant != target {
                return Err(StoreError::Conflict(
                    "the held correction matches another memory".into(),
                ));
            }
            retire_identity_holder(tx, owner, scope.as_str(), project, identity, target).await?;
        }
    } else {
        lock_project_memory(tx, scope, project).await?;
    }
    let done = sqlx::query(
        "UPDATE memories SET status = 'active', status_changed_at = now(), updated_at = now(),
                identity_hash = COALESCE(held_identity_hash, identity_hash),
                held_identity_hash = NULL, held_supersedes = NULL, held_contradicts = NULL
         WHERE memory_id = $1 AND status = 'held'",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Err(StoreError::Conflict("the memory is no longer held".into()));
    }
    for (target, relation) in [
        (target, Relation::Supersedes),
        (contradicts, Relation::Contradicts),
    ] {
        if let Some(target) = target {
            link_tx(tx, owner, id, scope, project, target, relation).await?;
        }
    }
    if kind != Kind::Handoff {
        enqueue_tx(tx, JobKind::Link, id).await?;
        enqueue_tx(tx, JobKind::Consolidate, id).await?;
    }
    if kind == Kind::Status {
        supersede_older_statuses(tx, id, scope, project, chat, owner).await?;
    }
    Ok(())
}

fn held_correction_identity(identity: &str) -> String {
    cairn_core::id::sha256_hex(&["held-correction", identity])
}

fn duplicate_receipt(id: String, status: Status) -> Saved {
    Saved {
        id,
        status,
        deduplicated: true,
        hints: Vec::new(),
        related: Vec::new(),
        suggest: None,
        not_shown: None,
    }
}

/// The same owner, scope, effective project, and chat-hash identity returns the original ID.
/// Forgotten rows conflict. No new row and no new job.
///
/// `None` means a successor was re-inserted and the caller finishes that row.
#[allow(clippy::too_many_arguments)] // the save path threads its context through; a struct would only rename it
async fn resolve_identity_conflict(
    tx: &mut PgConnection,
    id: &str,
    person_id: &str,
    project_id: Option<&str>,
    new: &NewMemory,
    device_id: Option<&str>,
    rank: &str,
    coach: bool,
    hints: &mut Vec<String>,
    gates: &[&'static str],
    hold: bool,
) -> Result<Option<Saved>> {
    let identity = if hold && new.supersedes.is_some() {
        held_correction_identity(&new.identity_hash)
    } else {
        new.identity_hash.clone()
    };
    let existing = sqlx::query(
        "SELECT memory_id, status, origin, rank, reason, detail, applies_when, held_supersedes, held_contradicts FROM memories
          WHERE owner_id = $1 AND scope = $2 AND coalesce(project_id, '') = coalesce($3, '') AND identity_hash = $4
          FOR UPDATE",
    )
    .bind(person_id)
    .bind(new.scope.as_str())
    .bind(project_id)
    .bind(identity)
    .fetch_one(&mut *tx)
    .await?;
    let mut status: Status = parse(&existing, "status")?;
    let kept = status == Status::Superseded
        && sqlx::query_scalar::<_, bool>(&format!(
            "SELECT {} FROM memories m WHERE m.memory_id = $1",
            kept_away("m")
        ))
        .bind(existing.try_get::<&str, _>("memory_id")?)
        .fetch_one(&mut *tx)
        .await?;
    if status == Status::Forgotten || kept {
        return Err(StoreError::Conflict("forgotten".into()));
    }
    let accepting_held = !hold && status == Status::Held && new.origin != Origin::System;
    if accepting_held
        && (existing.try_get::<&str, _>("reason")? != new.reason
            || existing.try_get::<&str, _>("detail")? != new.detail.as_deref().unwrap_or_default()
            || existing.try_get::<Option<&str>, _>("held_supersedes")? != new.supersedes.as_deref()
            || existing.try_get::<Option<&str>, _>("held_contradicts")?
                != new.contradicts.as_deref())
    {
        let mut saved = duplicate_receipt(existing.try_get("memory_id")?, status);
        saved.hints.push("This matches a held note from an automated session. Accept it in the web console, or save it again exactly with the same reason, detail and links.".into());
        return Ok(Some(saved));
    }
    if new.applies_when.is_explicit() {
        let stored = applies_when_from_row(&existing)?;
        if stored != new.applies_when.stored() {
            return Err(StoreError::Conflict(
                "applies_when differs from the stored memory".into(),
            ));
        }
    }
    let existing_id: String = existing.try_get("memory_id")?;
    if hold {
        let pending: Option<&str> = existing.try_get("held_supersedes")?;
        let contradicts: Option<&str> = existing.try_get("held_contradicts")?;
        if pending != new.supersedes.as_deref()
            || (status == Status::Held && contradicts != new.contradicts.as_deref())
        {
            return Err(StoreError::Conflict(
                "the held note proposes a different correction".into(),
            ));
        }
        return Ok(Some(duplicate_receipt(existing_id, status)));
    }
    if accepting_held {
        accept_held_in_tx(tx, person_id, &existing_id, None, None).await?;
        status = Status::Active;
    }
    let coached = parse::<Origin>(&existing, "origin")? == Origin::Agent
        && parse::<Rank>(&existing, "rank")? == Rank::Candidate;
    if status == Status::Superseded && new.supersedes.is_some() {
        return Err(StoreError::Validation(format!(
            "This text matches {existing_id}, an older version that was already replaced; change the text to save a new version."
        )));
    }
    let self_correction = new.supersedes.as_deref() == Some(existing_id.as_str());
    let reinserted = if self_correction {
        let old_reason: String = existing.try_get("reason")?;
        let old_detail: String = existing.try_get("detail")?;
        reinsert_changed_correction(
            tx,
            id,
            person_id,
            project_id,
            new,
            device_id,
            rank,
            &existing_id,
            &old_reason,
            &old_detail,
        )
        .await?
    } else {
        None
    };
    if reinserted.is_some() {
        return Ok(None);
    }
    if !new.chat_candidate
        && new.origin != Origin::System
        && (!coached || (self_correction && coach && gates.is_empty()))
    {
        promote_candidates(&mut *tx, std::slice::from_ref(&existing_id), true).await?;
        sqlx::query("UPDATE memories SET proof_count = proof_count + 1 WHERE memory_id = $1")
            .bind(&existing_id)
            .execute(&mut *tx)
            .await?;
    }
    // Same reason and detail: the named row already is this save.
    if self_correction {
        sqlx::query("UPDATE memories SET reason = $2, detail = coalesce($3, detail), updated_at = now() WHERE memory_id = $1")
            .bind(&existing_id)
            .bind(&new.reason)
            .bind(&new.detail)
            .execute(&mut *tx)
            .await?;
    } else if let Some(detail) = new.detail.as_deref().filter(|detail| !detail.is_empty()) {
        sqlx::query("UPDATE memories SET detail = $2 WHERE memory_id = $1 AND detail = ''")
            .bind(&existing_id)
            .bind(detail)
            .execute(&mut *tx)
            .await?;
    }
    if !coached {
        hints.clear();
    }
    if !accepting_held {
        save_links(tx, person_id, &existing_id, project_id, new).await?;
    }
    // The reason the first save would get, from the row as it is stored now.
    let still_candidate: bool =
        sqlx::query_scalar("SELECT rank = 'candidate' FROM memories WHERE memory_id = $1")
            .bind(&existing_id)
            .fetch_one(&mut *tx)
            .await?;
    let stored_selector = applies_when_from_row(&existing)?;
    let not_shown = not_shown_reason(
        new,
        stored_selector.as_ref(),
        if still_candidate { gates } else { &[] },
        still_candidate,
    )
    .or_else(|| {
        (still_candidate && new.origin == Origin::Agent && new.kind != Kind::Handoff)
            .then(|| "it is new and waits for a helpful vote".into())
    });
    Ok(Some(Saved {
        id: existing_id,
        status,
        deduplicated: true,
        hints: std::mem::take(hints),
        related: Vec::new(),
        suggest: None,
        not_shown,
    }))
}

/// An explicit `supersedes` follows the permission, target, and link rules.
/// An identical self-correction can return the original.
/// A changed reason or detail creates a successor and keeps any old detail that was omitted.
/// The retired holder and the links change atomically.
#[allow(clippy::too_many_arguments)] // the save path threads its context through; a struct would only rename it
async fn reinsert_changed_correction(
    tx: &mut PgConnection,
    id: &str,
    person_id: &str,
    project_id: Option<&str>,
    new: &NewMemory,
    device_id: Option<&str>,
    rank: &str,
    existing_id: &str,
    old_reason: &str,
    old_detail: &str,
) -> Result<Option<String>> {
    // Reason and detail are not identity. A supersede that changes either is a new version.
    let detail_changed = new
        .detail
        .as_deref()
        .is_some_and(|detail| detail != old_detail);
    if new.reason == old_reason && !detail_changed {
        return Ok(None);
    }
    if !retire_identity_holder(
        tx,
        person_id,
        new.scope.as_str(),
        project_id,
        &new.identity_hash,
        existing_id,
    )
    .await?
    {
        return Err(StoreError::Conflict(format!(
            "{existing_id} was changed at the same time; get its current version and save again."
        )));
    }
    if new.detail.is_none() {
        let mut successor = new.clone();
        successor.detail = Some(old_detail.to_owned());
        insert_memory_row(
            tx, id, person_id, project_id, &successor, device_id, rank, false,
        )
        .await
    } else {
        insert_memory_row(tx, id, person_id, project_id, new, device_id, rank, false).await
    }
}

/// Saves to the same place are serialized, even the first two.
/// There is one new active status, with system `supersedes` links to the older active ones, including labelled.
/// An exact duplicate does not replace itself.
async fn supersede_older_statuses(
    tx: &mut PgConnection,
    id: &str,
    scope: Scope,
    project_id: Option<&str>,
    chat_hash: Option<&str>,
    person_id: &str,
) -> Result<()> {
    // The newest status of a place replaces the older ones.
    let older: Vec<String> = sqlx::query_scalar(
        "SELECT memory_id FROM memories
          WHERE kind = 'status' AND memory_id <> $1 AND status = 'active'
            AND scope = $2 AND project_id IS NOT DISTINCT FROM $3
            AND chat_id_hash IS NOT DISTINCT FROM $4
            AND ($2 = 'project' OR owner_id = $5)
          FOR UPDATE",
    )
    .bind(id)
    .bind(scope.as_str())
    .bind(project_id)
    .bind(chat_hash)
    .bind(person_id)
    .fetch_all(&mut *tx)
    .await?;
    for old in older {
        sqlx::query(
            "INSERT INTO links (source_id, target_id, relation, origin)
             VALUES ($1, $2, 'supersedes', 'system')
             ON CONFLICT (source_id, target_id, relation) DO NOTHING",
        )
        .bind(id)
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
    Ok(())
}

/// The Library guard over a new memory's text, checked against the caller's own projects only:
/// another team's project name must not change what a save returns.
async fn library_check(
    tx: &mut PgConnection,
    person_id: &str,
    new: &NewMemory,
    aliases: &[String],
) -> Result<std::result::Result<(), String>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT p.name, p.repository FROM projects p
          JOIN project_members pm ON pm.project_id = p.project_id
         WHERE pm.person_id = $1",
    )
    .bind(person_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut names = Vec::new();
    for (name, repository) in rows {
        names.push(name);
        if let Some((_, rest)) = repository.split_once('/') {
            names.push(rest.to_owned());
        }
    }
    let text = format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n{}",
        new.title,
        new.summary,
        new.reason,
        new.detail.as_deref().unwrap_or(""),
        new.fields.text(),
        new.evidence.join("\n"),
        aliases.join("\n")
    );
    Ok(cairn_core::memory::kind::library_guard(&text, &names))
}

/// At most one share hint for a new agent row: a personal (not chat) gotcha, fact or procedure
/// that the Library would accept offers a global save. Anything else offers nothing.
async fn share_suggestion(
    tx: &mut PgConnection,
    person_id: &str,
    id: &str,
    new: &NewMemory,
) -> Result<Option<String>> {
    if new.origin != Origin::Agent
        || new.scope != Scope::Personal
        || new.chat_id_hash.is_some()
        || !matches!(new.kind, Kind::Gotcha | Kind::Fact | Kind::Procedure)
    {
        return Ok(None);
    }
    Ok(library_check(tx, person_id, new, &[]).await?.is_ok().then(|| {
        format!(
            "This looks useful beyond you: to share it in the Library, save it again with scope global and supersedes={id}."
        )
    }))
}

/// Agent aliases for a new memory, ords 0..4. A duplicate save leaves the stored rows as they are.
async fn insert_agent_aliases(
    tx: &mut PgConnection,
    memory_id: &str,
    aliases: &[String],
) -> Result<()> {
    for (ord, text) in aliases.iter().enumerate() {
        sqlx::query(
            "INSERT INTO memory_aliases (memory_id, ord, source, text) VALUES ($1, $2, 'agent', $3)",
        )
        .bind(memory_id)
        .bind(ord as i16)
        .bind(text)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// The `supersedes` and `contradicts` links a save carries; a duplicate save adds any it lacks.
async fn save_links(
    tx: &mut PgConnection,
    person_id: &str,
    id: &str,
    project_id: Option<&str>,
    new: &NewMemory,
) -> Result<()> {
    for (target, relation) in [
        (&new.supersedes, Relation::Supersedes),
        (&new.contradicts, Relation::Contradicts),
    ] {
        // Only a deduplicated save can name itself; there is nothing to link then.
        if let Some(target) = target.as_ref().filter(|t| t.as_str() != id) {
            link_tx(tx, person_id, id, new.scope, project_id, target, relation).await?;
        }
    }
    Ok(())
}

/// The active or stale memory at the end of a supersedes chain, if one remains.
async fn current_head(tx: &mut PgConnection, id: &str) -> Result<Option<String>> {
    let head: Option<String> = sqlx::query_scalar(
        "WITH RECURSIVE chain(id) AS (
             SELECT $1::text
             UNION SELECT l.source_id FROM links l JOIN chain c ON l.target_id = c.id
               JOIN memories s ON s.memory_id = l.source_id
              WHERE l.relation = 'supersedes' AND s.status <> 'forgotten')
         SELECT m.memory_id FROM chain JOIN memories m ON m.memory_id = chain.id
          WHERE m.status = 'active' ORDER BY m.created_at DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(head)
}

/// Text submitted with an administrator rewrite.
/// `detail: None` keeps the stored detail. An empty string clears it.
pub struct RewriteText {
    pub title: String,
    pub summary: String,
    pub reason: String,
    pub fields: Option<serde_json::Value>,
    pub detail: Option<String>,
}

impl Store {
    /// Admin edit retains the owner and provenance, and atomically audits the successor.
    /// A detail-only edit still supersedes: the previous row keeps its detail.
    /// A rewrite of a superseded version lands on top of the current one, so a concurrent
    /// rewrite keeps both texts. Returns the new id and the current version it replaced.
    pub async fn rewrite_memory(
        &self,
        admin: &str,
        requested: &str,
        text: RewriteText,
    ) -> Result<(String, String)> {
        let RewriteText {
            title,
            summary,
            reason,
            fields,
            detail,
        } = text;
        let mut tx = self.pool.begin().await?;
        let requested_status: Option<String> =
            sqlx::query_scalar("SELECT status FROM memories WHERE memory_id = $1")
                .bind(requested)
                .fetch_optional(&mut *tx)
                .await?;
        let discovered_id = match requested_status.as_deref() {
            Some(status) if status == Status::Superseded.as_str() => {
                current_head(&mut tx, requested).await?
            }
            Some(_) => Some(requested.to_owned()),
            None => None,
        };
        let mut locked_place: Option<String> = None;
        if let Some(discovered_id) = discovered_id.as_deref() {
            let discovered = sqlx::query(
                "SELECT kind, scope, project_id, chat_id_hash, owner_id
                   FROM memories WHERE memory_id = $1",
            )
            .bind(discovered_id)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(discovered) = discovered {
                let kind: String = discovered.try_get("kind")?;
                if kind == Kind::Status.as_str() {
                    let scope: Scope = parse(&discovered, "scope")?;
                    let project_id: Option<String> = discovered.try_get("project_id")?;
                    let chat_hash: Option<String> = discovered.try_get("chat_id_hash")?;
                    let owner: String = discovered.try_get("owner_id")?;
                    let effective_project = if scope == Scope::Global || chat_hash.is_some() {
                        None
                    } else {
                        project_id.as_deref()
                    };
                    // Lock order: the status place of the version being rewritten, then memory rows, the same as a save.
                    locked_place = Some(status_place_key(
                        scope,
                        effective_project,
                        chat_hash.as_deref(),
                        &owner,
                    ));
                    lock_status_place(
                        &mut tx,
                        scope,
                        effective_project,
                        chat_hash.as_deref(),
                        &owner,
                    )
                    .await?;
                }
            }
        }
        let row = sqlx::query(&format!(
            "{MEMORY_SELECT_WITH_DETAIL} WHERE m.memory_id=$1 FOR UPDATE OF m"
        ))
        .bind(requested)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("memory".into()))?;
        let mut old = memory_from_row(&row)?;
        if old.status == Status::Held {
            return Err(StoreError::Conflict(
                "accept the held memory before rewriting it".into(),
            ));
        }
        if old.status == Status::Forgotten {
            return Err(StoreError::Conflict(
                "forgotten memories cannot be rewritten".into(),
            ));
        }
        if old.status == Status::Superseded {
            let head = current_head(&mut tx, requested)
                .await?
                .ok_or_else(|| StoreError::Conflict("rewrite the current version".into()))?;
            let row = sqlx::query(&format!(
                "{MEMORY_SELECT_WITH_DETAIL} WHERE m.memory_id=$1 FOR UPDATE OF m"
            ))
            .bind(&head)
            .fetch_one(&mut *tx)
            .await?;
            old = memory_from_row(&row)?;
            if old.status != Status::Active {
                return Err(StoreError::Conflict("rewrite the current version".into()));
            }
        }
        if old.kind == Kind::Status {
            let head_chat = old.chat_id_hash.as_ref().map(|hash| hash.as_str());
            let head_project = if old.scope == Scope::Global || head_chat.is_some() {
                None
            } else {
                old.project_id.as_deref()
            };
            let head_place = status_place_key(old.scope, head_project, head_chat, &old.owner);
            // A different place, or no place locked yet, would take another lock after the rows.
            if locked_place.as_deref() != Some(head_place.as_str()) {
                return Err(StoreError::Conflict(
                    "this memory changed at the same time; rewrite it again".into(),
                ));
            }
        }
        let id = old.id.clone();
        let id = id.as_str();
        let context = WorkContext {
            project_id: old.project_id.clone(),
            repository: old.context.repo.clone(),
            branch: old.context.branch.clone(),
            worktree: old.context.worktree.clone(),
            commit: old.context.commit.clone(),
            ..WorkContext::default()
        };
        let input = SaveInput {
            kind: old.kind,
            title,
            summary,
            reason,
            detail: Some(detail.unwrap_or_else(|| old.detail.clone())),
            fields: Some(fields.unwrap_or_else(|| old.fields.to_json())),
            evidence: old.evidence.clone(),
            supersedes: Some(id.to_owned()),
            contradicts: None,
            scope: Some(old.scope),
            aliases: Vec::new(),
            applies_when: Default::default(),
            hold: false,
        };
        let mut prepared = prepare_save(
            input,
            &context,
            old.project_id.is_some(),
            old.origin,
            now_seconds(),
        )?;
        if let Some(hash) = old.chat_id_hash {
            prepared.tag_chat(hash, old.rank == Rank::Candidate);
        }
        if prepared.identity_hash == old.identity_hash
            && prepared.detail.as_deref().unwrap_or_default() == old.detail
        {
            return Err(StoreError::Conflict(
                "nothing to rewrite: title, summary and fields are unchanged".into(),
            ));
        }
        // Detail is not part of identity, and a rewrite may return to an older version's text.
        // Free the slot held by this version or a superseded one so the successor can take it.
        retire_identity_holder(
            &mut tx,
            &old.owner,
            old.scope.as_str(),
            old.project_id.as_deref(),
            &prepared.identity_hash,
            id,
        )
        .await?;
        let saved = insert_memory(
            &mut tx,
            &old.owner,
            old.project_id.as_deref(),
            &prepared,
            None,
            None,
            false,
            None,
            false,
        )
        .await?;
        if saved.deduplicated {
            return Err(StoreError::Conflict(
                "rewrite matches an existing memory".into(),
            ));
        }
        sqlx::query("UPDATE memories SET edited_by=$2 WHERE memory_id=$1")
            .bind(&saved.id)
            .bind(admin)
            .execute(&mut *tx)
            .await?;
        crate::account::audit_tx(
            &mut tx,
            admin,
            None,
            "memory_rewritten_by_admin",
            Some(id),
            if id == requested {
                serde_json::json!({"old_id":id,"new_id":saved.id})
            } else {
                serde_json::json!({"old_id":id,"new_id":saved.id,"requested_id":requested})
            },
        )
        .await?;
        tx.commit().await?;
        Ok((saved.id, id.to_owned()))
    }
}

#[cfg(test)]
mod tests;
