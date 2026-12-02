use crate::AppState;
use crate::auth::Admin;
use crate::error::{ApiError, ApiResult};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::{
    Json,
    extract::{Path, Query, State},
};
use cairn_store::memory::RewriteText;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub struct Filter {
    status: Option<String>,
    detector: Option<String>,
    group: Option<String>,
    cursor: Option<String>,
    /// Rows to skip; numbered pages use this instead of cursor.
    offset: Option<i64>,
    /// Page size for numbered pages, 1-100 (default 25).
    limit: Option<i64>,
}
#[derive(Deserialize)]
pub struct Apply {
    fingerprint: String,
}
#[derive(Deserialize)]
pub struct Rewrite {
    title: String,
    summary: String,
    reason: String,
    fields: Option<Value>,
    /// Absent keeps the stored detail. An empty string clears it.
    detail: Option<String>,
}

pub async fn list(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Query(filter): Query<Filter>,
) -> Result<Response, ApiError> {
    let detector = blank(filter.detector);
    let status = blank(filter.status);
    match filter.group.as_deref() {
        Some("history") => {
            if let Some(offset) = filter.offset {
                if offset < 0 {
                    return Err(ApiError::invalid("offset must be 0 or more"));
                }
                let limit = filter.limit.unwrap_or(25).clamp(1, 100);
                let (rows, total) = state
                    .store
                    .list_fix_history_page(
                        &admin.person_id,
                        detector.as_deref(),
                        status.as_deref(),
                        offset,
                        limit,
                    )
                    .await?;
                let mut headers = HeaderMap::new();
                headers.insert("x-total-count", HeaderValue::from(total));
                return Ok((headers, Json(rows)).into_response());
            }
            let cursor = blank(filter.cursor);
            if cursor.as_ref().is_some_and(|cursor| {
                !cursor
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_')
            }) {
                return Err(ApiError::invalid("invalid cursor"));
            }
            let page = state
                .store
                .list_fix_history(
                    &admin.person_id,
                    detector.as_deref(),
                    status.as_deref(),
                    cursor.as_deref(),
                )
                .await?;
            let mut headers = HeaderMap::new();
            if let Some(cursor) = page.next
                && let Ok(value) = HeaderValue::from_str(&cursor)
            {
                headers.insert("x-next-cursor", value);
            }
            Ok((headers, Json(page.rows)).into_response())
        }
        Some("open") => Ok(Json(
            state
                .store
                .list_open_fixes(&admin.person_id, detector.as_deref())
                .await?,
        )
        .into_response()),
        Some(_) => Err(ApiError::invalid("invalid group")),
        None => Ok(Json(
            state
                .store
                .list_fixes(&admin.person_id, status.as_deref(), detector.as_deref())
                .await?,
        )
        .into_response()),
    }
}

fn blank(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}
pub async fn count(State(state): State<AppState>, Admin(_): Admin) -> ApiResult<Value> {
    Ok(Json(
        json!({"count": state.store.pending_fix_count().await?}),
    ))
}
pub async fn detail(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    Ok(Json(state.store.fix_detail(&admin.person_id, &id).await?))
}
pub async fn apply(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(body): Json<Apply>,
) -> ApiResult<Value> {
    state
        .store
        .apply_fix(
            &id,
            &body.fingerprint,
            &admin.person_id,
            state.embeddings.is_some(),
            env!("CARGO_PKG_VERSION"),
        )
        .await?;
    Ok(Json(state.store.fix_detail(&admin.person_id, &id).await?))
}
async fn transition(
    state: AppState,
    admin: String,
    id: String,
    operation: &str,
) -> ApiResult<Value> {
    state.store.transition_fix(&id, &admin, operation).await?;
    Ok(Json(state.store.fix_detail(&admin, &id).await?))
}
pub async fn ignore(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    transition(state, admin.person_id, id, "ignore").await
}
pub async fn copied(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    transition(state, admin.person_id, id, "copied").await
}
pub async fn done(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
) -> ApiResult<Value> {
    transition(state, admin.person_id, id, "done").await
}
pub async fn searches(State(state): State<AppState>, Admin(_): Admin) -> ApiResult<Vec<Value>> {
    Ok(Json(state.store.recent_searches().await?))
}
pub async fn rewrite(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Path(id): Path<String>,
    Json(body): Json<Rewrite>,
) -> ApiResult<Value> {
    let (new, replaced) = state
        .store
        .rewrite_memory(
            &admin.person_id,
            &id,
            RewriteText {
                title: body.title,
                summary: body.summary,
                reason: body.reason,
                fields: body.fields,
                detail: body.detail,
            },
        )
        .await?;
    let mut body = json!({"memory_id": new, "superseded": replaced});
    // Someone else rewrote this first; their text stays as the previous version.
    if replaced != id {
        body["stacked_on"] = json!(replaced);
    }
    Ok(Json(body))
}
