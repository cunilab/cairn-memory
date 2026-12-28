//! The console's view of a skill or instruction text with its notes and suggestions, and the
//! decision on a suggestion. Web sessions only: a device token never decides.

use crate::AppState;
use crate::auth::Web;
use crate::error::{ApiError, ApiResult};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use cairn_store::text_review::TextReview;
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Text {
    /// A skill's name or id, or `instruction:session|stop|chat`.
    name: String,
    project_id: Option<String>,
}

pub async fn get(
    State(state): State<AppState>,
    Web(account): Web,
    Query(text): Query<Text>,
) -> ApiResult<TextReview> {
    Ok(Json(
        state
            .store
            .text_review(
                &account.person_id,
                account.is_admin,
                &text.name,
                text.project_id.as_deref().filter(|id| !id.is_empty()),
            )
            .await?,
    ))
}

#[derive(Default, Deserialize)]
pub struct Reason {
    reason: Option<String>,
}

pub async fn accept(
    State(state): State<AppState>,
    Web(account): Web,
    Path(id): Path<String>,
    body: Option<Json<Reason>>,
) -> Result<StatusCode, ApiError> {
    let reason = body.and_then(|Json(body)| body.reason);
    state
        .store
        .decide_suggestion(
            &account.person_id,
            account.is_admin,
            &id,
            true,
            reason.as_deref(),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn refuse(
    State(state): State<AppState>,
    Web(account): Web,
    Path(id): Path<String>,
    Json(body): Json<Reason>,
) -> Result<StatusCode, ApiError> {
    state
        .store
        .decide_suggestion(
            &account.person_id,
            account.is_admin,
            &id,
            false,
            body.reason.as_deref(),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
