//! `work_update`, and the list of open work.

use super::Asking;
use crate::error::ApiResult;
use axum::Json;
use axum::extract::Query;
use cairn_core::v2::work::{Update, Work};
use serde::Deserialize;

pub async fn update(asking: Asking, Json(update): Json<Update>) -> ApiResult<Work> {
    Ok(Json(asking.v2.update_work(&asking.who, update).await?))
}

#[derive(Deserialize)]
pub struct Which {
    /// Also what is done.
    #[serde(default)]
    all: bool,
}

pub async fn list(asking: Asking, Query(which): Query<Which>) -> ApiResult<Vec<Work>> {
    Ok(Json(asking.v2.works(&asking.who, which.all).await?))
}
