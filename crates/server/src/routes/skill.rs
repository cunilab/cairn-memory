use crate::AppState;
use crate::auth::{Admin, Agent, Caller, Web};
use crate::error::ApiError;
use axum::extract::{Path, Query, State};
use axum::{Json, http::StatusCode};
use cairn_core::instructions::NAME_PREFIX;
use cairn_core::skill::{DEFAULT_LIMIT, LIST_MAX_LIMIT, MAX_LIMIT};
use cairn_store::skill::{
    SkillCard, SkillDetail, SkillDraft, SkillSearchResults, SkillSuggestion, SkillVersion,
    SkillVote,
};
use cairn_store::text_review::Writer;
use serde::Deserialize;
use serde_json::{Value, json};

/// The one line an agent reads with a skill, so it knows that a wrong step is worth a note.
const FEEDBACK_HINT: &str =
    "Step wrong or failed? skill_feedback: wrong, short note, no private details.";

type Reply<T> = Result<Json<T>, ApiError>;

#[derive(Deserialize)]
pub struct Search {
    #[serde(default)]
    query: String,
    limit: Option<u32>,
    #[serde(default)]
    offset: u32,
    #[serde(default)]
    archived: bool,
}

async fn find(
    state: &AppState,
    search: Search,
    archived: bool,
    default: u32,
    max: u32,
) -> Reply<SkillSearchResults> {
    Ok(Json(
        state
            .store
            .search_skills(
                &search.query,
                search.limit.unwrap_or(default).min(max),
                search.offset,
                archived,
            )
            .await?,
    ))
}

pub async fn search(
    State(state): State<AppState>,
    Agent(_): Agent,
    Json(search): Json<Search>,
) -> Reply<SkillSearchResults> {
    if search.query.trim().is_empty() {
        return Err(ApiError::invalid("query is required"));
    }
    find(&state, search, false, DEFAULT_LIMIT, MAX_LIMIT).await
}

pub async fn list(
    State(state): State<AppState>,
    Web(_): Web,
    Query(search): Query<Search>,
) -> Reply<SkillSearchResults> {
    let archived = search.archived;
    let Json(mut found) = find(&state, search, archived, MAX_LIMIT, LIST_MAX_LIMIT).await?;
    state
        .store
        .mark_open_suggestions(&mut found.results)
        .await?;
    Ok(Json(found))
}

#[derive(Deserialize)]
pub struct Key {
    name_or_id: String,
    version: Option<i32>,
}

#[derive(Deserialize)]
pub struct Version {
    version: Option<i32>,
}

pub async fn get(
    State(state): State<AppState>,
    Agent(account): Agent,
    Json(key): Json<Key>,
) -> Reply<Value> {
    let skill = state
        .store
        .get_skill(&account.person_id, &key.name_or_id, key.version, false)
        .await?;
    let mut reply = json!(skill);
    reply["hint"] = json!(FEEDBACK_HINT);
    Ok(Json(reply))
}

/// What a `cairn` client adds about the session; an older one sends neither.
#[derive(Deserialize)]
pub struct Context {
    project_id: Option<String>,
}

fn writer<'a>(
    caller: &'a Caller,
    session_id: &'a Option<String>,
    context: &'a Option<Context>,
) -> Writer<'a> {
    Writer {
        person_id: &caller.account.person_id,
        is_admin: caller.account.is_admin,
        device_id: caller.device_id.as_deref(),
        session_id: session_id.as_deref(),
        project_id: context
            .as_ref()
            .and_then(|context| context.project_id.as_deref()),
    }
}

pub async fn web_get(
    State(state): State<AppState>,
    Web(account): Web,
    Path(key): Path<String>,
    Query(query): Query<Version>,
) -> Reply<SkillDetail> {
    let mut skill = state
        .store
        .get_skill(&account.person_id, &key, query.version, true)
        .await?;
    skill.can_edit = Some(
        state
            .store
            .may_change_skill(&account.person_id, &skill.card.id)
            .await?,
    );
    Ok(Json(skill))
}

pub async fn history(
    State(state): State<AppState>,
    Web(_): Web,
    Path(key): Path<String>,
) -> Reply<Vec<SkillVersion>> {
    Ok(Json(state.store.skill_versions(&key).await?))
}

#[derive(Deserialize)]
pub struct Save {
    #[serde(flatten)]
    draft: SkillDraft,
    /// The version the writer read: the agent's for a suggestion, the console's page for a
    /// publish.
    version: Option<i32>,
    session_id: Option<String>,
    context: Option<Context>,
}

/// A person in the console publishes. An agent publishes only a new name; anything that exists
/// becomes a suggestion, and the answer says so.
pub async fn save(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<Save>,
) -> Reply<Value> {
    if caller.device_id.is_none() {
        let saved = state
            .store
            .save_skill_from_console(&caller.account.person_id, body.draft, body.version)
            .await?;
        return Ok(Json(json!(saved.card)));
    }
    let writer = writer(&caller, &body.session_id, &body.context);
    let draft = body.draft;
    if draft.name.starts_with(NAME_PREFIX) {
        state
            .store
            .suggest_instruction(
                &writer,
                &draft.name,
                &draft.body,
                &draft.change_note,
                body.version,
            )
            .await?;
        return Ok(Json(json!({
            "name": draft.name,
            "suggested": true,
            "message": "Suggestion stored, not published. The current text stays until a person accepts it in the console.",
        })));
    }
    let (skill, suggested) = state
        .store
        .save_skill_from_agent(&writer, draft, body.version)
        .await?;
    let version = skill.card.version;
    let mut reply = json!(skill.card);
    if suggested {
        reply["suggested"] = json!(true);
        reply["message"] = json!(format!(
            "Suggestion stored, not published. Version {version} stays current until a person accepts it in the console."
        ));
    }
    Ok(Json(reply))
}

pub async fn create(
    State(state): State<AppState>,
    Web(account): Web,
    Json(draft): Json<SkillDraft>,
) -> Reply<SkillCard> {
    Ok(Json(
        state
            .store
            .save_skill(&account.person_id, draft, true)
            .await?
            .card,
    ))
}

#[derive(Deserialize)]
pub struct Rollback {
    /// The version to bring back.
    version: i32,
    change_note: String,
    /// The version the console showed as current.
    current_version: Option<i32>,
}

pub async fn rollback(
    State(state): State<AppState>,
    Web(account): Web,
    Path(key): Path<String>,
    Json(body): Json<Rollback>,
) -> Reply<SkillDetail> {
    Ok(Json(
        state
            .store
            .roll_back_skill(
                &account.person_id,
                &key,
                body.version,
                &body.change_note,
                body.current_version,
            )
            .await?,
    ))
}

#[derive(Deserialize)]
pub struct Feedback {
    name_or_id: String,
    /// The skill version; none means the current one. An instruction has no versions to name.
    version: Option<i32>,
    vote: SkillVote,
    note: Option<String>,
    session_id: Option<String>,
    context: Option<Context>,
}

pub async fn feedback(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<Feedback>,
) -> Reply<Value> {
    let writer = writer(&caller, &body.session_id, &body.context);
    if body.name_or_id.starts_with(NAME_PREFIX) {
        state
            .store
            .leave_instruction_note(
                &writer,
                &body.name_or_id,
                matches!(body.vote, SkillVote::Wrong),
                body.note.as_deref(),
            )
            .await?;
        return Ok(Json(
            json!({"name": body.name_or_id, "message": "Note kept."}),
        ));
    }
    let skill = state
        .store
        .vote_for_skill(
            &writer,
            &body.name_or_id,
            body.version,
            body.vote,
            body.note.as_deref(),
        )
        .await?;
    Ok(Json(json!(skill.card)))
}

pub async fn suggestions(
    State(state): State<AppState>,
    Web(account): Web,
) -> Reply<Vec<SkillSuggestion>> {
    Ok(Json(
        state.store.skill_suggestions(&account.person_id).await?,
    ))
}

pub async fn convert(
    State(state): State<AppState>,
    Web(account): Web,
    Path(memory_id): Path<String>,
) -> Reply<SkillCard> {
    Ok(Json(
        state
            .store
            .convert_skill_suggestion(&account.person_id, &memory_id)
            .await?
            .card,
    ))
}

pub async fn dismiss(
    State(state): State<AppState>,
    Web(account): Web,
    Path(memory_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state
        .store
        .dismiss_skill_suggestion(&account.person_id, &memory_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn archive(
    State(state): State<AppState>,
    Admin(account): Admin,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    state
        .store
        .set_skill_archive(&account.person_id, &key, true)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn restore(
    State(state): State<AppState>,
    Admin(account): Admin,
    Path(key): Path<String>,
) -> Result<StatusCode, ApiError> {
    state
        .store
        .set_skill_archive(&account.person_id, &key, false)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
