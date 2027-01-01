use crate::AppState;
use crate::auth::{Agent, Caller, Device, DeviceCaller, token};
use crate::error::ApiError;
use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use cairn_core::capture::{ChatContext, ObservationInput};
use cairn_store::repo::RepoState;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub struct SessionRef {
    #[serde(rename = "sessionId", alias = "session_id")]
    session_id: String,
    nudge_asked: Option<bool>,
    nudge_saved: Option<bool>,
    chat: Option<ChatContext>,
}

/// The failures a hook reports about itself.
pub(super) fn health_class(class: &str) -> bool {
    matches!(class, "network" | "auth" | "server" | "parse")
}

/// A typed capture. Unknown keys are a 400, so a client learns about a misnamed field.
pub async fn observe(
    state: State<AppState>,
    device: DeviceCaller,
    headers: HeaderMap,
    Json(mut body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let object = body
        .as_object_mut()
        .ok_or_else(|| ApiError::invalid("invalid capture"))?;
    let class = object
        .remove("hook_error_class")
        .and_then(|v| v.as_str().map(str::to_owned));
    let at = object.remove("hook_error_at").and_then(|v| v.as_i64());
    let depth = object
        .remove("outbox_depth")
        .and_then(|v| v.as_i64())
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| *n >= 0);
    if class.as_deref().is_some_and(|class| !health_class(class)) {
        return Err(ApiError::invalid("invalid hook error class"));
    }
    let input: ObservationInput = serde_json::from_value(body)
        .map_err(|error| ApiError::invalid(format!("invalid capture: {error}")))?;
    super::retrieve::validate_chat_session(&input.session_id, input.context.chat.as_ref())?;
    let caller = super::hook_events::writer(&device, &headers)?;
    let (result, resolution) = state
        .store
        .capture_legacy(
            caller,
            input,
            depth.map(|depth| (depth, class.as_deref(), at)),
        )
        .await?;
    let status = if resolution.by_repository {
        "attached_by_repository"
    } else if resolution.project_id.is_some() {
        "attached"
    } else {
        "personal"
    };
    Ok(Json(json!({
        "accepted": result.accepted,
        "duplicate": result.duplicate,
        "event_id": result.event_id,
        "project_attachment": {"status": status},
    })))
}

/// Closes the session and queues its distill. `queued: false` means nothing was captured.
pub async fn end(
    State(state): State<AppState>,
    Caller {
        account, device_id, ..
    }: Caller,
    headers: HeaderMap,
    Json(body): Json<SessionRef>,
) -> Result<Json<Value>, ApiError> {
    super::retrieve::validate_chat_session(&body.session_id, body.chat.as_ref())?;
    let device = device_id
        .as_deref()
        .map(|id| token(&headers).map(|token| (id, token)))
        .transpose()?;
    let queued = state
        .store
        .end_legacy(
            &account.person_id,
            device,
            &body.session_id,
            body.nudge_asked,
            body.nudge_saved,
        )
        .await?;
    Ok(Json(
        json!({"status": if queued { "queued" } else { "empty" }}),
    ))
}

/// Queues a distill and keeps the session open; the hook retries unless the status is one of
/// `stored`, `unchanged`, `empty`.
pub async fn checkpoint(
    State(state): State<AppState>,
    Agent(account): Agent,
    Json(body): Json<SessionRef>,
) -> Result<Json<Value>, ApiError> {
    super::retrieve::validate_chat_session(&body.session_id, body.chat.as_ref())?;
    let queued = state
        .store
        .checkpoint_session(&account.person_id, &body.session_id)
        .await?;
    Ok(Json(
        json!({"status": if queued { "stored" } else { "unchanged" }}),
    ))
}

/// The hook's answer to the brief's `check`: which cited files and symbols exist on the default
/// branch, and which branches were merged. Replies `{stale, revived, promoted}`.
pub async fn repo_state(
    State(state): State<AppState>,
    Device(account): Device,
    Json(body): Json<RepoState>,
) -> Result<Json<Value>, ApiError> {
    // 0.2.0 tests its checks in the checkout. What 0.1 found out about files would only change old memories.
    if state.v2.is_some() {
        return Ok(Json(json!({"stale": 0, "revived": 0, "promoted": 0})));
    }
    let report = state.store.repo_state(&account.person_id, &body).await?;
    Ok(Json(json!(report)))
}

#[derive(Deserialize)]
pub struct Lookup {
    session_id: String,
    kind: String,
    query: Option<String>,
    #[serde(default)]
    result_ids: Vec<String>,
    #[serde(default)]
    used_ids: Vec<String>,
    hit: Option<bool>,
}

pub async fn lookup(
    State(state): State<AppState>,
    DeviceCaller { account, device_id }: DeviceCaller,
    Json(body): Json<Lookup>,
) -> Result<axum::http::StatusCode, ApiError> {
    super::retrieve::push_session_id(Some(&body.session_id))?;
    if !matches!(body.kind.as_str(), "search" | "get" | "feedback") {
        return Err(ApiError::invalid("invalid lookup kind"));
    }
    let used_ids: Vec<String> = body
        .used_ids
        .into_iter()
        .filter(|id| id.len() <= 128)
        .take(10)
        .collect();
    if matches!(body.kind.as_str(), "get" | "feedback") {
        state
            .store
            .record_push_use(
                &account.person_id,
                Some(&body.session_id),
                &used_ids,
                body.kind == "get",
            )
            .await?;
    }
    if body.kind == "feedback" {
        return Ok(axum::http::StatusCode::NO_CONTENT);
    }
    let query = body
        .query
        .as_deref()
        .map(cairn_core::capture::redact_sensitive_content)
        .map(|q| q.chars().take(120).collect::<String>());
    let ids: Vec<String> = body.result_ids.into_iter().take(20).collect();
    state
        .store
        .record_lookup(
            (&account.person_id, &device_id),
            &body.session_id,
            &body.kind,
            query.as_deref(),
            &ids,
            body.hit,
        )
        .await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}
