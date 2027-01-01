//! What a project uses: names and versions that `cairn` read from its lock files.

use super::Asking;
use crate::error::{ApiError, ApiResult};
use axum::Json;
use axum::extract::Path;
use cairn_core::v2::stack::Stack;
use serde_json::{Value, json};

pub async fn read(
    Asking { v2, who, .. }: Asking,
    Path(project): Path<String>,
    Json(stack): Json<Stack>,
) -> ApiResult<Value> {
    if who.app {
        return Err(ApiError::forbidden(
            "`cairn` reads this on a computer with the project",
        ));
    }
    let names = v2.uses(&who, &project, &stack).await?;
    Ok(Json(json!({"names": names})))
}
