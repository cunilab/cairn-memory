use super::v2::older::{OldAsker, OldSaved};
use crate::AppState;
use crate::auth::{Caller, Web};
use crate::error::{ApiError, ApiResult};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use cairn_core::capture::WorkContext;
use cairn_core::memory::validate::length_hints;
use cairn_core::memory::{
    Fields, Kind, Memory, Record, Relation, SaveInput, Scope, Status, TimelineItem, TrustLevel,
};
use cairn_store::memory::{ListFilter, PinOrder, PinSlot, Saved, StatusFilter, Vote};
use cairn_store::transfer::ImportReport;
use cairn_store::usage::Lookup;
use cairn_store::view::{MemoryView, PinSummary};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

#[derive(Serialize)]
pub struct Receipt {
    id: String,
    status: Status,
    deduplicated: bool,
    #[serde(flatten)]
    coaching: Option<Coaching>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    related: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    suggest: Option<String>,
}

#[derive(Serialize)]
struct Coaching {
    hints: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    improve: Option<String>,
}

impl Coaching {
    /// What 0.2.0 says to a program of 0.1 about its save.
    fn of(saved: &OldSaved, input: &SaveInput) -> Option<Self> {
        let mut hints = saved.hints.clone();
        hints.extend(length_hints(&input.title, &input.summary));
        (!hints.is_empty()).then_some(Self {
            hints,
            improve: None,
        })
    }

    /// The store's coaching and similarity hints, plus size notes.
    fn from_saved(saved: &mut Saved, title: &str, summary: &str) -> Option<Self> {
        if saved.status == Status::Held {
            let mut hints = if saved.deduplicated && !saved.hints.is_empty() {
                std::mem::take(&mut saved.hints)
            } else {
                vec!["Held because this save came from an automated worker session. A normal session can save it again exactly with the same reason, detail and links, or its owner can accept it in the console.".into()]
            };
            hints[0].insert_str(0, "Stored for review. Cairn will leave it out of search and automatic recall until accepted. ");
            return Some(Self {
                hints,
                improve: None,
            });
        }
        let mut hints = std::mem::take(&mut saved.hints);
        // A similar-memory hint asks the agent to choose, not to improve this save.
        let coaching = hints.iter().any(|hint| !hint.starts_with("Similar to "));
        let improve =
            coaching.then(|| format!("Improve it: save again with supersedes={}.", saved.id));
        hints.extend(length_hints(title, summary));
        hints.extend(
            saved
                .not_shown
                .take()
                .map(|reason| format!("Not shown automatically: {reason}.")),
        );
        (!hints.is_empty()).then_some(Self { hints, improve })
    }
}

/// Embedding text for this save, using the same redaction and entity derivation as the embed job.
/// Global, handoff and `supersedes` saves get no similar hint and skip this embedding.
fn save_embedding_text(input: &SaveInput, context: &WorkContext) -> Option<String> {
    if input.supersedes.is_some()
        || input.kind == Kind::Handoff
        || input.scope == Some(Scope::Global)
    {
        return None;
    }
    let redact = cairn_core::capture::redact_sensitive_content;
    let fields = cairn_core::memory::Fields::parse(input.kind, input.fields.clone())
        .ok()?
        .map_text(redact);
    let title = redact(input.title.trim());
    let summary = redact(input.summary.trim());
    let reason = redact(input.reason.trim());
    let evidence = cairn_core::memory::identity::normalize_evidence(
        &input
            .evidence
            .iter()
            .map(|item| redact(item.trim()))
            .collect::<Vec<_>>(),
    );
    let entities = cairn_core::process::entities::derive_with_evidence(
        &[
            title.as_str(),
            summary.as_str(),
            reason.as_str(),
            fields.text().as_str(),
        ],
        &evidence,
        context,
    );
    Some(cairn_core::process::embed::embedding_text_parts(
        &title, &summary, &reason, &fields, &entities,
    ))
}

/// One vector from the model already loaded on the server. `None` when there is no model, the
/// text cannot be built, or inference fails, or when the model stays busy for 250 ms: the save
/// then inserts as it does today.
async fn save_vector(
    state: &AppState,
    input: &SaveInput,
    context: &WorkContext,
) -> Option<Vec<f32>> {
    let text = save_embedding_text(input, context)?;
    state
        .embeddings
        .as_ref()?
        .query_within(&text, Duration::from_millis(250))
        .await
}

/// An id, under any of the names the console, the CLI and the hook use.
#[derive(Deserialize)]
pub struct Target {
    #[serde(
        alias = "id",
        alias = "memoryId",
        alias = "targetId",
        alias = "target_id"
    )]
    memory_id: Option<String>,
}

#[derive(Deserialize)]
pub struct Feedback {
    #[serde(alias = "memoryId", alias = "memory_id")]
    id: String,
    vote: String,
    session_id: Option<String>,
}

#[derive(Deserialize)]
pub struct GetMany {
    ids: Vec<String>,
    /// Include the bounded detail of each accessible record.
    #[serde(default)]
    detail: bool,
    /// One key of `fields`, or `reason` or `detail`. One id only. The reply keeps that text
    /// and drops the other body fields.
    #[serde(default)]
    field: Option<String>,
    /// A short supersedes chain for one id. Only memories the caller can already read.
    #[serde(default)]
    timeline: bool,
    session_id: Option<String>,
}

/// `missing` holds ids that do not exist or that the person cannot see.
#[derive(Serialize)]
pub struct Got {
    memories: Vec<Record>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    missing: Vec<String>,
}

#[derive(Deserialize)]
pub struct ListQuery {
    limit: Option<i64>,
    cursor: Option<String>,
    scope: Option<Scope>,
    kind: Option<Kind>,
    #[serde(rename = "projectId", alias = "project_id")]
    project_id: Option<String>,
    /// A memory status. `forgotten` is listed only for an admin.
    status: Option<String>,
    trust: Option<TrustLevel>,
    branch: Option<String>,
    /// A web search over title, summary, reason and fields.
    q: Option<String>,
}

#[derive(Deserialize)]
pub struct ImportQuery {
    /// `1` or `true`: report what would happen and write nothing.
    dry_run: Option<String>,
}

/// One note in a batch save. `id` is absent when the note was not stored.
#[derive(Serialize)]
struct ItemResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(flatten)]
    coaching: Option<Coaching>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    related: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    suggest: Option<String>,
}

#[derive(Serialize)]
struct ItemResults {
    results: Vec<ItemResult>,
}

/// The body is a `SaveInput`, plus an optional `context` (the client's git and project state),
/// or `items` (at most 3 of those notes and no top-level note fields). Unknown keys are a 400,
/// so an agent learns about a misnamed field instead of losing it.
pub async fn remember(
    State(state): State<AppState>,
    caller: Caller,
    Json(mut body): Json<Value>,
) -> Result<Response, ApiError> {
    let session_id = match body.get("session_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) => return Err(ApiError::invalid("session_id must be a string")),
    };
    if let Some(id) = session_id.as_deref() {
        super::retrieve::push_session_id(Some(id))?;
    }
    if let Some(object) = body.as_object_mut() {
        object.remove("session_id");
    }
    let context = match body
        .as_object_mut()
        .and_then(|object| object.remove("context"))
    {
        None | Some(Value::Null) => WorkContext::default(),
        Some(value) => {
            serde_json::from_value(value).map_err(|e| ApiError::invalid(format!("context: {e}")))?
        }
    };
    if body.get("items").is_some() {
        return save_items(&state, &caller, &context, session_id.as_deref(), body).await;
    }
    let input = parse_save(body).map_err(|e| ApiError::invalid(e.to_string()))?;
    if let Some(old) = OldAsker::of(&state, &caller, session_id.as_deref(), &context).await? {
        let saved = old.save(&state, &input).await?;
        return Ok(Json(Receipt {
            coaching: Coaching::of(&saved, &input),
            id: saved.code,
            status: if saved.held {
                Status::Held
            } else {
                Status::Active
            },
            deduplicated: saved.same,
            related: Vec::new(),
            suggest: None,
        })
        .into_response());
    }
    let (title, summary) = (input.title.clone(), input.summary.clone());
    let embedding = save_vector(&state, &input, &context).await;
    let mut saved = state
        .store
        .save_from_session_with_embedding(
            &caller.account.person_id,
            input,
            &context,
            caller.device_id.as_deref(),
            session_id.as_deref(),
            caller.client,
            embedding,
        )
        .await?;
    Ok(Json(Receipt {
        coaching: Coaching::from_saved(&mut saved, &title, &summary),
        id: saved.id,
        status: saved.status,
        deduplicated: saved.deduplicated,
        related: saved.related,
        suggest: saved.suggest,
    })
    .into_response())
}

/// Each item is saved on its own. A bad item is one `error` result; the others still save.
async fn save_items(
    state: &AppState,
    caller: &Caller,
    context: &WorkContext,
    session_id: Option<&str>,
    body: Value,
) -> Result<Response, ApiError> {
    let mut object = match body {
        Value::Object(object) => object,
        _ => return Err(ApiError::invalid("body must be an object")),
    };
    let items = object
        .remove("items")
        .ok_or_else(|| ApiError::invalid("items must be a list of at most 3 notes"))?;
    if !object.is_empty() {
        let names = object.keys().cloned().collect::<Vec<_>>().join(", ");
        return Err(ApiError::invalid(format!(
            "items cannot be combined with {names}"
        )));
    }
    let Some(items) = items.as_array() else {
        return Err(ApiError::invalid("items must be a list of at most 3 notes"));
    };
    if items.len() > 3 {
        return Err(ApiError::invalid("items: at most 3 notes"));
    }
    let mut results = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let mut result = save_item(state, caller, context, session_id, item).await;
        result.error = result.error.map(|error| format!("items[{index}]: {error}"));
        results.push(result);
    }
    Ok(Json(ItemResults { results }).into_response())
}

async fn save_item(
    state: &AppState,
    caller: &Caller,
    context: &WorkContext,
    session_id: Option<&str>,
    item: &Value,
) -> ItemResult {
    let failed = |error: String| ItemResult {
        id: None,
        status: "error",
        error: Some(error),
        coaching: None,
        related: Vec::new(),
        suggest: None,
    };
    let input = match parse_save(item.clone()) {
        Ok(input) => input,
        Err(error) => return failed(error.to_string()),
    };
    match OldAsker::of(state, caller, session_id, context).await {
        Ok(None) => {}
        Ok(Some(old)) => {
            return match old.save(state, &input).await {
                Ok(saved) => ItemResult {
                    coaching: Coaching::of(&saved, &input),
                    status: match (saved.held, saved.same) {
                        (true, _) => "held",
                        (_, true) => "duplicate",
                        _ => "saved",
                    },
                    id: Some(saved.code),
                    error: None,
                    related: Vec::new(),
                    suggest: None,
                },
                Err(error) => failed(error.message),
            };
        }
        Err(error) => return failed(error.message),
    }
    let (title, summary) = (input.title.clone(), input.summary.clone());
    let embedding = save_vector(state, &input, context).await;
    match state
        .store
        .save_from_session_with_embedding(
            &caller.account.person_id,
            input,
            context,
            caller.device_id.as_deref(),
            session_id,
            caller.client.clone(),
            embedding,
        )
        .await
    {
        Ok(mut saved) => ItemResult {
            coaching: Coaching::from_saved(&mut saved, &title, &summary),
            id: Some(saved.id),
            status: if saved.status == Status::Held {
                "held"
            } else if saved.deduplicated {
                "duplicate"
            } else {
                "saved"
            },
            error: None,
            related: saved.related,
            suggest: saved.suggest,
        },
        Err(error) => failed(error.to_string()),
    }
}

fn parse_save(body: Value) -> Result<SaveInput, serde_json::Error> {
    let mut input: SaveInput = serde_json::from_value(body)?;
    Fields::normalize_save(input.kind, &mut input.fields);
    Ok(input)
}

/// Newest update first. The next cursor, when there is one, is in the `x-next-cursor` header.
pub async fn list(
    State(state): State<AppState>,
    caller: Caller,
    Query(query): Query<ListQuery>,
) -> Result<Response, ApiError> {
    let account = caller.account;
    let status = query.status.as_deref().filter(|status| !status.is_empty());
    let statuses = match status {
        None => Vec::new(),
        Some(status) => vec![status.parse::<StatusFilter>().map_err(ApiError::invalid)?],
    };
    let page = state
        .store
        .list(
            &account.person_id,
            &ListFilter {
                project_id: query.project_id,
                scope: query.scope,
                kind: query.kind,
                statuses,
                trust: query.trust,
                limit: query.limit,
                cursor: query.cursor,
                branch: query.branch.filter(|b| !b.is_empty()),
                q: query.q,
                see_forgotten: account.is_admin && status == Some("forgotten"),
                include_archived: caller.device_id.is_none(),
                agent: caller.device_id.is_some(),
            },
        )
        .await?;
    let mut headers = HeaderMap::new();
    if let Some(cursor) = page.next_cursor
        && let Ok(value) = HeaderValue::from_str(&cursor)
    {
        headers.insert("x-next-cursor", value);
    }
    let views = state
        .store
        .memory_views(&account.person_id, page.memories)
        .await?;
    Ok((headers, Json(views)).into_response())
}

/// One memory for the console; never counts as a fetch.
pub async fn get(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> ApiResult<MemoryView> {
    let account = caller.account;
    let mut memory = state
        .store
        .get_visible(&account.person_id, &id, caller.device_id.is_none())
        .await?;
    if caller.device_id.is_some() && memory.chat_id_hash.is_some() {
        return Err(cairn_store::StoreError::NotFound(format!("memory {id}")).into());
    }
    let detail = (!memory.detail.is_empty()).then(|| std::mem::take(&mut memory.detail));
    let mut views = state
        .store
        .memory_views(&account.person_id, vec![memory])
        .await?;
    let mut view = views.remove(0);
    view.detail = detail;
    Ok(Json(view))
}

/// The agent read: up to 10 records in request order, each counted as a fetch.
pub async fn get_many(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<GetMany>,
) -> ApiResult<Got> {
    let account = &caller.account;
    let session = super::retrieve::push_session_id(body.session_id.as_deref())?;
    if body.ids.is_empty() || body.ids.len() > 10 || body.ids.iter().any(|id| id.len() > 128) {
        return Err(ApiError::invalid(
            "ids: 1 to 10 ids of at most 128 characters",
        ));
    }
    if (body.field.is_some() || body.timeline) && body.ids.len() != 1 {
        return Err(ApiError::invalid(
            "field and timeline are for one memory at a time",
        ));
    }
    if let Some(old) = OldAsker::of(&state, &caller, session, &WorkContext::default()).await? {
        return get_old(&old, body).await;
    }
    let mut found: HashMap<String, Memory> = state
        .store
        .memories_by_ids(&account.person_id, &body.ids)
        .await?
        .into_iter()
        .map(|m| (m.id.clone(), m))
        .collect();
    let (mut memories, mut missing) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    for id in body.ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        match found.remove(&id) {
            Some(memory) => {
                let mut record = Record::from(&memory);
                if body.detail || body.field.as_deref() == Some("detail") {
                    record.detail = Some(memory.detail.clone());
                }
                if let Some(field) = &body.field {
                    record
                        .narrow_to_field(field)
                        .map_err(|error| ApiError::invalid(error.to_string()))?;
                }
                if body.timeline {
                    record.timeline =
                        correction_timeline(&state, &account.person_id, &memory).await?;
                }
                memories.push(record);
            }
            None => missing.push(id),
        }
    }
    let fetched: Vec<String> = memories.iter().map(|r| r.id.clone()).collect();
    for id in &fetched {
        if let Err(error) = state
            .store
            .mark_retrieval_trace(&account.person_id, id, false)
            .await
        {
            eprintln!("retrieval trace not updated: {error}");
        }
    }
    state.store.mark_agent_read(&fetched, body.detail).await?;
    state
        .store
        .record_push_use(&account.person_id, session, &fetched, true)
        .await?;
    let reply = Got { memories, missing };
    let bytes = serde_json::to_string(&reply).map_or(0, |text| text.len());
    state
        .store
        .record_retrieval(
            &account.person_id,
            Lookup::Get,
            bytes,
            !reply.memories.is_empty(),
        )
        .await
        .unwrap_or_else(|error| eprintln!("retrieval usage not recorded: {error}"));
    Ok(Json(reply))
}

/// The same from the memories of 0.2.0.
async fn get_old(old: &OldAsker, body: GetMany) -> ApiResult<Got> {
    let (mut memories, mut missing) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    let detail = body.detail || body.field.as_deref() == Some("detail");
    for id in body.ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        match old.get(&id, detail, body.timeline).await? {
            Some(mut record) => {
                if let Some(field) = &body.field {
                    record
                        .narrow_to_field(field)
                        .map_err(|error| ApiError::invalid(error.to_string()))?;
                }
                memories.push(record);
            }
            None => missing.push(id),
        }
    }
    Ok(Json(Got { memories, missing }))
}

/// At most six other memories on the supersedes chain, newer and older. Hidden memories are absent.
async fn correction_timeline(
    state: &AppState,
    person_id: &str,
    root: &Memory,
) -> Result<Vec<TimelineItem>, ApiError> {
    let mut items = Vec::new();
    let mut seen = HashSet::from([root.id.clone()]);
    let mut frontier = vec![root.clone()];
    for _ in 0..4 {
        if frontier.is_empty() || items.len() == 6 {
            break;
        }
        let mut next = Vec::new();
        for memory in &frontier {
            for link in &memory.links {
                if link.relation != Relation::Supersedes {
                    continue;
                }
                let other = if link.source == memory.id {
                    link.target.as_str()
                } else if link.target == memory.id {
                    link.source.as_str()
                } else {
                    continue;
                };
                if seen.insert(other.to_owned()) {
                    next.push(other.to_owned());
                }
            }
        }
        if next.is_empty() {
            break;
        }
        let loaded = state.store.memories_by_ids(person_id, &next).await?;
        frontier = Vec::new();
        for memory in loaded {
            if items.len() == 6 {
                break;
            }
            items.push(TimelineItem {
                id: memory.id.clone(),
                title: memory.title.clone(),
                status: memory.status,
                relation: Relation::Supersedes,
            });
            frontier.push(memory);
        }
    }
    Ok(items)
}

pub async fn feedback(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<Feedback>,
) -> ApiResult<Value> {
    let account = &caller.account;
    let session = super::retrieve::push_session_id(body.session_id.as_deref())?;
    let vote = match body.vote.as_str() {
        "helpful" => Vote::Helpful,
        "wrong" | "stale" => Vote::Wrong,
        _ => return Err(ApiError::invalid("vote must be helpful or wrong")),
    };
    if let Some(old) = OldAsker::of(&state, &caller, session, &WorkContext::default()).await? {
        let mut reply = json!({"id": body.id, "status": Status::Active});
        if !old.vote(&body.id, vote == Vote::Helpful).await? {
            reply["stale_cause"] = json!("feedback");
        }
        return Ok(Json(reply));
    }
    let (status, cause) = state
        .store
        .feedback(&account.person_id, &body.id, vote)
        .await?;
    if let Err(error) = state
        .store
        .mark_retrieval_trace(&account.person_id, &body.id, true)
        .await
    {
        eprintln!("retrieval trace not updated: {error}");
    }
    state
        .store
        .record_push_use(
            &account.person_id,
            session,
            std::slice::from_ref(&body.id),
            vote == Vote::Helpful,
        )
        .await?;
    let mut reply = json!({"id": body.id, "status": status});
    if let Some(cause) = cause {
        reply["stale_cause"] = json!(cause);
    }
    Ok(Json(reply))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pinned: bool,
}

#[derive(Deserialize)]
pub struct PinQuery {
    #[serde(rename = "projectId", alias = "project_id")]
    project_id: Option<String>,
}

/// Pin quota usage and L0 brief fit summary for the console.
pub async fn pins(
    State(state): State<AppState>,
    Web(account): Web,
    Query(query): Query<PinQuery>,
) -> ApiResult<PinSummary> {
    let project_id = query.project_id.as_deref().filter(|id| !id.is_empty());
    Ok(Json(
        state
            .store
            .pin_summary(&account.person_id, project_id)
            .await?,
    ))
}

/// Pin or unpin. Personal pins are owner-only. Project pins also allow the project owner and the server admin.
pub async fn pin(
    State(state): State<AppState>,
    Web(account): Web,
    Path(id): Path<String>,
    Json(body): Json<Pin>,
) -> ApiResult<Value> {
    let pinned_at = state
        .store
        .set_pinned(&account.person_id, &id, body.pinned)
        .await?;
    Ok(Json(json!({ "pinned_at": pinned_at })))
}

#[derive(Deserialize)]
pub struct PinOrderBody {
    scope: Scope,
    #[serde(rename = "projectId", alias = "project_id")]
    project_id: Option<String>,
    order: Vec<PinSlot>,
}

/// Replace one pin bucket. A stale screen gets 409 and the current order.
pub async fn reorder_pins(
    State(state): State<AppState>,
    Web(account): Web,
    Json(body): Json<PinOrderBody>,
) -> Result<Response, ApiError> {
    let order: Vec<(String, i32)> = body
        .order
        .into_iter()
        .map(|slot| (slot.id, slot.position))
        .collect();
    match state
        .store
        .reorder_pins(
            &account.person_id,
            body.scope,
            body.project_id.as_deref(),
            &order,
        )
        .await?
    {
        PinOrder::Applied(order) => Ok(Json(json!({ "order": order })).into_response()),
        PinOrder::Stale(order) => Ok((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "pin order changed",
                "code": "conflict",
                "order": order,
            })),
        )
            .into_response()),
    }
}

#[derive(Deserialize)]
pub struct SessionQuery {
    #[serde(rename = "sessionId", alias = "session_id")]
    session_id: String,
    #[serde(rename = "personId", alias = "person_id")]
    person_id: Option<String>,
}

/// One session the viewer may open, with the memories it created.
pub async fn session(
    State(state): State<AppState>,
    Web(account): Web,
    Query(query): Query<SessionQuery>,
) -> ApiResult<cairn_store::provenance::SessionInspection> {
    super::retrieve::push_session_id(Some(&query.session_id))?;
    let owner = query
        .person_id
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| account.person_id.clone());
    Ok(Json(
        state
            .store
            .inspect_session(&account.person_id, &owner, &query.session_id)
            .await?,
    ))
}

/// Make an older version current again, after forgetting the newer one. A console action.
pub async fn restore(
    State(state): State<AppState>,
    Web(account): Web,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    state.store.restore(&account.person_id, &id).await?;
    Ok(Json(json!({"id": id, "status": "active"})))
}

pub async fn accept_held(
    State(state): State<AppState>,
    Web(account): Web,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    state.store.accept_held(&account.person_id, &id).await?;
    Ok(Json(json!({"id": id, "status": "active"})))
}

/// Forget: the owner's memory stays, hidden from search, with its text kept.
pub async fn forget(
    State(state): State<AppState>,
    caller: Caller,
    Json(body): Json<Target>,
) -> ApiResult<Value> {
    let id = erase(&state, &caller, body).await?;
    Ok(Json(json!({"id": id, "status": "forgotten"})))
}

async fn erase(state: &AppState, caller: &Caller, body: Target) -> Result<String, ApiError> {
    let id = body
        .memory_id
        .ok_or_else(|| ApiError::invalid("id is required"))?;
    if let Some(old) = OldAsker::of(state, caller, None, &WorkContext::default()).await? {
        old.forget(&id).await?;
        return Ok(id);
    }
    if state.store.forget(&caller.account.person_id, &id).await? {
        state
            .store
            .record_audit(
                &caller.account.person_id,
                caller.device_id.as_deref(),
                "memory_forgotten",
                Some(&id),
                json!({}),
            )
            .await?;
    }
    Ok(id)
}

/// The memories the person owns, as a download. A console action: a device token cannot.
pub async fn export(
    State(state): State<AppState>,
    Web(account): Web,
) -> Result<Response, ApiError> {
    let export = state.store.export_owned(&account.person_id).await?;
    let body = serde_json::to_vec(&export).map_err(|e| ApiError::invalid(e.to_string()))?;
    let disposition = format!(
        "attachment; filename=\"cairn-export-{}.json\"",
        civil_date(export.exported_at)
    );
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (header::CONTENT_DISPOSITION, disposition),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        body,
    )
        .into_response())
}

/// Saves what an export carries, through the normal agent save. `?dry_run=1` only reports.
pub async fn import(
    State(state): State<AppState>,
    Web(account): Web,
    Query(query): Query<ImportQuery>,
    Json(body): Json<Value>,
) -> ApiResult<ImportReport> {
    if body["version"] != 1 {
        return Err(ApiError::invalid("version must be 1"));
    }
    let items = body["memories"]
        .as_array()
        .ok_or_else(|| ApiError::invalid("memories must be a list"))?;
    let dry_run = matches!(query.dry_run.as_deref(), Some("1" | "true"));
    let report = state
        .store
        .import_memories(&account.person_id, items, dry_run)
        .await?;
    if !dry_run && report.new > 0 {
        state
            .store
            .record_audit(
                &account.person_id,
                None,
                "memories_imported",
                None,
                serde_json::json!({"new": report.new, "duplicate": report.duplicate, "invalid": report.invalid.len()}),
            )
            .await?;
    }
    Ok(Json(report))
}

/// `YYYY-MM-DD` (UTC) of epoch seconds.
fn civil_date(seconds: i64) -> String {
    let z = seconds.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::civil_date;

    #[test]
    fn dates_come_out_in_utc() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(951_782_400), "2000-02-29");
        assert_eq!(civil_date(1_795_392_000 + 86_399), "2026-11-23");
    }
}
