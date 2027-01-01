//! `memory_save`, `memory_get` and `memory_settle`.

use super::Asking;
use crate::error::ApiResult;
use axum::Json;
use axum::extract::Path;
use cairn_core::v2::Save;
use cairn_core::v2::reply::{Memory, Saved, Settle, Settled};

pub async fn save(asking: Asking, Json(save): Json<Save>) -> ApiResult<Saved> {
    Ok(Json(asking.v2.save(&asking.who, save, None).await?))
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
