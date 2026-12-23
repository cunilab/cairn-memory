use crate::AppState;
use crate::auth::{DeviceCaller, Web, token};
use crate::error::{ApiError, ApiResult, ErrorCode};
use axum::Json;
use axum::extract::{FromRequest, Request, State};
use axum::http::{HeaderMap, StatusCode};
use cairn_core::capture::{ChatContext, ObservationInput, WorkContext};
use cairn_core::id::sha256_hex;
use cairn_store::StoreError;
use cairn_store::hook_events::{Close, CloseBinding, Entry, HookEvent, Transfer, Writer};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::retrieve::{push_session_id, validate_chat_session};

pub const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_ENTRIES: usize = 20;

pub struct HookJson<T>(T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for HookJson<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(request, state)
            .await
            .map(|Json(body)| Self(body))
            .map_err(|error| {
                ApiError::new(
                    error.status(),
                    ErrorCode::Validation,
                    "invalid ordered hook request",
                )
            })
    }
}

pub fn safe_error(error: StoreError) -> ApiError {
    match error {
        StoreError::Database(_) => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "ordered hook request failed",
        ),
        other => other.into(),
    }
}

pub fn writer<'a>(
    caller: &'a DeviceCaller,
    headers: &'a HeaderMap,
) -> Result<Writer<'a>, ApiError> {
    Ok(Writer {
        person: &caller.account.person_id,
        device: &caller.device_id,
        token: token(headers)?,
    })
}

fn opaque(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn proof(value: &str) -> Result<&str, ApiError> {
    if value.len() >= 32 && opaque(value) {
        Ok(value)
    } else {
        Err(ApiError::invalid("invalid installation proof"))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enrollment {
    installation_proof: String,
}

pub async fn enroll(
    State(state): State<AppState>,
    caller: DeviceCaller,
    headers: HeaderMap,
    HookJson(body): HookJson<Enrollment>,
) -> ApiResult<Value> {
    let caller = writer(&caller, &headers)?;
    let epoch = state
        .store
        .enroll_hook_writer(caller, proof(&body.installation_proof)?)
        .await
        .map_err(safe_error)?;
    Ok(Json(
        json!({"device_id": caller.device, "installation_epoch": epoch}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    session_id: String,
    installation_proof: String,
    #[serde(default)]
    context: WorkContext,
}

pub async fn claim(
    State(state): State<AppState>,
    caller: DeviceCaller,
    headers: HeaderMap,
    HookJson(body): HookJson<Claim>,
) -> ApiResult<Value> {
    push_session_id(Some(&body.session_id))?;
    validate_chat_session(&body.session_id, body.context.chat.as_ref())?;
    let stream = state
        .store
        .claim_hook_writer(
            writer(&caller, &headers)?,
            proof(&body.installation_proof)?,
            &body.session_id,
            &body.context,
        )
        .await
        .map_err(safe_error)?;
    Ok(Json(json!(stream)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Discovery {
    session_id: Option<String>,
    #[serde(default)]
    context: WorkContext,
}

pub async fn discover(
    State(state): State<AppState>,
    caller: DeviceCaller,
    headers: HeaderMap,
    HookJson(body): HookJson<Discovery>,
) -> ApiResult<Value> {
    if let Some(session) = push_session_id(body.session_id.as_deref())? {
        validate_chat_session(session, body.context.chat.as_ref())?;
    }
    let caller = writer(&caller, &headers)?;
    let (enrollment, claim) = state
        .store
        .discover_hook_writer(caller, body.session_id.as_deref(), &body.context)
        .await
        .map_err(safe_error)?;
    Ok(Json(json!({
        "version": 1, "max_entries": MAX_ENTRIES, "max_bytes": MAX_BYTES,
        "origin": state.public_url(&headers), "person_id": caller.person, "device_id": caller.device,
        "installation_epoch": enrollment, "session_claim": claim,
        // The confirmed rule card routes, `session/rule-cards` and its `ack`.
        "rule_cards": true
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recovery {
    device_id: String,
    installation_proof: String,
}

pub async fn recover_installation(
    State(state): State<AppState>,
    Web(owner): Web,
    HookJson(body): HookJson<Recovery>,
) -> ApiResult<Value> {
    let epoch = state
        .store
        .recover_hook_installation(
            &owner.person_id,
            &body.device_id,
            proof(&body.installation_proof)?,
        )
        .await
        .map_err(safe_error)?;
    Ok(Json(json!({"installation_epoch": epoch})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TakeOver {
    installation_proof: String,
    source_device_id: String,
    session_id: Option<String>,
}

pub async fn take_over(
    State(state): State<AppState>,
    caller: DeviceCaller,
    headers: HeaderMap,
    HookJson(body): HookJson<TakeOver>,
) -> ApiResult<Value> {
    let session = push_session_id(body.session_id.as_deref())?;
    state
        .store
        .take_over_hook_writer(
            writer(&caller, &headers)?,
            proof(&body.installation_proof)?,
            &body.source_device_id,
            session,
        )
        .await
        .map_err(safe_error)?;
    Ok(Json(json!({"device_id": caller.device_id})))
}

pub async fn rebind(
    State(state): State<AppState>,
    Web(owner): Web,
    HookJson(body): HookJson<Transfer>,
) -> ApiResult<Value> {
    if body.sessions.is_empty() || body.sessions.len() > MAX_ENTRIES {
        return Err(ApiError::invalid("invalid transfer"));
    }
    for stream in &body.sessions {
        push_session_id(Some(&stream.session_id))?;
    }
    let streams = state
        .store
        .rebind_hook_writers(&owner.person_id, body)
        .await
        .map_err(safe_error)?;
    Ok(Json(json!({"streams": streams})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    session_id: String,
    writer_epoch: i64,
    installation_proof: String,
    entries: Vec<WireEntry>,
    // Hook health travels with a batch, as it did with each capture on the old route.
    #[serde(default)]
    outbox_depth: Option<i32>,
    #[serde(default)]
    hook_error_class: Option<String>,
    #[serde(default)]
    hook_error_at: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireEntry {
    sequence: i64,
    transport_id: String,
    entry: Box<RawValue>,
    /// For `apply-legacy`: see [`Entry::first_send_age`].
    #[serde(default)]
    first_send_age: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventBody {
    version: u8,
    kind: String,
    body: Value,
}

fn decode(session: &str, frozen: &RawValue) -> Option<HookEvent> {
    let EventBody {
        version: 1,
        kind,
        mut body,
    } = serde_json::from_str(frozen.get()).ok()?
    else {
        return None;
    };
    match kind.as_str() {
        "capture" => {
            let chain = body.as_object_mut()?.remove("callback_chain");
            let chain = match chain {
                Some(Value::String(id)) if opaque(&id) => Some(id),
                // A capture an older release queued belongs to no chain.
                Some(Value::String(id)) if id.is_empty() => None,
                None => None,
                _ => return None,
            };
            let input: ObservationInput = serde_json::from_value(body).ok()?;
            validate_chat_session(session, input.context.chat.as_ref()).ok()?;
            (input.session_id == session).then_some(HookEvent::Capture(Box::new(input), chain))
        }
        "close" => {
            let close: Close = serde_json::from_value(body).ok()?;
            validate_chat_session(session, close.chat.as_ref()).ok()?;
            (close.session_id == session && opaque(&close.close_id))
                .then_some(HookEvent::Close(close))
        }
        _ => None,
    }
}

pub async fn apply(
    State(state): State<AppState>,
    caller: DeviceCaller,
    headers: HeaderMap,
    HookJson(body): HookJson<Batch>,
) -> ApiResult<Value> {
    frame(state, caller, headers, body, false).await
}

/// One capture an older writer may already have sent, see [`Entry::unproven`].
pub async fn apply_legacy(
    State(state): State<AppState>,
    caller: DeviceCaller,
    headers: HeaderMap,
    HookJson(body): HookJson<Batch>,
) -> ApiResult<Value> {
    if body.entries.len() != 1 {
        return Err(ApiError::invalid("invalid ordered hook frame"));
    }
    frame(state, caller, headers, body, true).await
}

async fn frame(
    state: AppState,
    caller: DeviceCaller,
    headers: HeaderMap,
    body: Batch,
    unproven: bool,
) -> ApiResult<Value> {
    push_session_id(Some(&body.session_id))?;
    let proof = proof(&body.installation_proof)?;
    if body.entries.is_empty()
        || body.entries.len() > MAX_ENTRIES
        || body.writer_epoch <= 0
        || body
            .entries
            .iter()
            .any(|entry| entry.sequence <= 0 || !opaque(&entry.transport_id))
        || body
            .entries
            .windows(2)
            .any(|pair| pair[0].sequence.checked_add(1) != Some(pair[1].sequence))
    {
        return Err(ApiError::invalid("invalid ordered hook frame"));
    }
    let caller = writer(&caller, &headers)?;
    let mut outcomes = Vec::with_capacity(body.entries.len());
    let mut committed = None;
    let mut blocked = None;
    for wire in body.entries {
        let digest = sha256_hex(&[&body.session_id, wire.entry.get()]);
        let applied = state
            .store
            .apply_hook_event(
                caller,
                proof,
                &body.session_id,
                body.writer_epoch,
                Entry {
                    sequence: wire.sequence,
                    transport_id: &wire.transport_id,
                    digest: &digest,
                    event: decode(&body.session_id, &wire.entry)
                        .filter(|event| !unproven || matches!(event, HookEvent::Capture(..))),
                    unproven,
                    first_send_age: wire.first_send_age,
                },
            )
            .await
            .map_err(safe_error)?;
        if let Some(prefix) = applied.committed_through {
            committed = Some(prefix);
        }
        if let Some(reason) = applied.blocked {
            blocked = Some(json!({
                "sequence": wire.sequence, "reason": reason,
                "expected_sequence": applied.committed_through.and_then(|prefix| prefix.checked_add(1))
            }));
            break;
        }
        if let Some(outcome) = applied.outcome {
            outcomes.push(outcome);
        }
    }
    // Best effort: health never stands in the way of the entries.
    if let Some(depth) = body.outbox_depth.filter(|depth| *depth >= 0) {
        let class = body.hook_error_class.as_deref();
        let _ = state
            .store
            .record_hook_health(
                caller.person,
                caller.device,
                class.filter(|class| super::capture::health_class(class)),
                body.hook_error_at,
                depth,
            )
            .await;
    }
    Ok(Json(
        json!({"committed_through": committed, "outcomes": outcomes, "blocked": blocked}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acknowledge {
    session_id: String,
    writer_epoch: i64,
    installation_proof: String,
    through: i64,
    project_id: Option<String>,
    chat: Option<ChatContext>,
}

pub async fn ack(
    State(state): State<AppState>,
    caller: DeviceCaller,
    headers: HeaderMap,
    HookJson(body): HookJson<Acknowledge>,
) -> ApiResult<Value> {
    push_session_id(Some(&body.session_id))?;
    validate_chat_session(&body.session_id, body.chat.as_ref())?;
    let context = WorkContext {
        chat: body.chat,
        project_id: body.project_id,
        ..WorkContext::default()
    };
    let through = state
        .store
        .ack_hook_events(
            writer(&caller, &headers)?,
            proof(&body.installation_proof)?,
            &body.session_id,
            (body.writer_epoch, body.through),
            &context,
        )
        .await
        .map_err(safe_error)?;
    Ok(Json(json!({"compacted_through": through})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reconcile {
    session_id: String,
    writer_epoch: i64,
    installation_proof: String,
    capture: ObservationInput,
}

pub async fn reconcile(
    State(state): State<AppState>,
    caller: DeviceCaller,
    headers: HeaderMap,
    HookJson(body): HookJson<Reconcile>,
) -> ApiResult<Value> {
    push_session_id(Some(&body.session_id))?;
    validate_chat_session(&body.session_id, body.capture.context.chat.as_ref())?;
    if body.session_id != body.capture.session_id {
        return Err(ApiError::invalid("invalid session binding"));
    }
    let known = state
        .store
        .reconcile_legacy_capture(
            writer(&caller, &headers)?,
            proof(&body.installation_proof)?,
            body.writer_epoch,
            body.capture,
        )
        .await
        .map_err(safe_error)?;
    Ok(Json(
        json!({"result": if known { "duplicate" } else { "unknown" }}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindClose {
    session_id: String,
    writer_epoch: i64,
    installation_proof: String,
    #[serde(default)]
    context: WorkContext,
    callback_chain: String,
    capture_transport_id: String,
    capture_digest: String,
}

pub async fn bind_close(
    State(state): State<AppState>,
    caller: DeviceCaller,
    headers: HeaderMap,
    HookJson(body): HookJson<BindClose>,
) -> ApiResult<Value> {
    push_session_id(Some(&body.session_id))?;
    validate_chat_session(&body.session_id, body.context.chat.as_ref())?;
    if !opaque(&body.callback_chain)
        || !opaque(&body.capture_transport_id)
        || body.capture_digest.len() != 64
        || !body
            .capture_digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(ApiError::invalid("invalid close binding evidence"));
    }
    let generation = state
        .store
        .bind_hook_close(
            writer(&caller, &headers)?,
            proof(&body.installation_proof)?,
            CloseBinding {
                session: &body.session_id,
                epoch: body.writer_epoch,
                context: &body.context,
                chain: &body.callback_chain,
                transport_id: &body.capture_transport_id,
                digest: &body.capture_digest,
            },
        )
        .await
        .map_err(safe_error)?;
    Ok(Json(match generation {
        Some((generation, project)) => {
            json!({"result": "bound", "generation": generation, "project_id": project})
        }
        None => json!({"result": "unknown"}),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderedIntent {
    installation_proof: String,
    callback_chain: String,
}

impl OrderedIntent {
    pub fn checked(&self) -> Result<(&str, &str), ApiError> {
        if !opaque(&self.callback_chain) {
            return Err(ApiError::invalid("invalid callback chain"));
        }
        Ok((proof(&self.installation_proof)?, &self.callback_chain))
    }
}
