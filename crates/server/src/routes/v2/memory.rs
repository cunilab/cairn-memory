//! `memory_save`, `memory_get` and `memory_settle`.

use super::Asking;
use super::recall::{TOOL, meaning};
use crate::AppState;
use crate::error::ApiResult;
use axum::Json;
use axum::extract::{Path, State};
use cairn_core::v2::Save;
use cairn_core::v2::reply::{Memory, Saved, Settle, Settled};

pub async fn save(
    State(state): State<AppState>,
    asking: Asking,
    Json(save): Json<Save>,
) -> ApiResult<Saved> {
    if !save.files.is_empty() {
        state.files()?;
    }
    // As its own vector is made, so that the nearest ones are compared with it.
    let text = [format!("{}\n{}", save.topic, save.answer)];
    let meaning = meaning(&state, &text, TOOL).await;
    Ok(Json(
        asking.v2.save(&asking.who, save, meaning.as_ref()).await?,
    ))
}

pub async fn get(asking: Asking, Path(code): Path<String>) -> ApiResult<Memory> {
    Ok(Json(asking.v2.get(&asking.who, &code).await?))
}

pub async fn settle(
    asking: Asking,
    Path(code): Path<String>,
    Json(settle): Json<Settle>,
) -> ApiResult<Settled> {
    Ok(Json(asking.v2.settle(&asking.who, &code, &settle).await?))
}
