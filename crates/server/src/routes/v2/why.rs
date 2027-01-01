//! What happened to one memory in the last 7 days.

use super::Asking;
use crate::error::ApiResult;
use axum::Json;
use axum::extract::Path;
use cairn_core::v2::explain::Explained;

pub async fn why(asking: Asking, Path(code): Path<String>) -> ApiResult<Explained> {
    Ok(Json(asking.v2.why(&asking.who, &code).await?))
}
