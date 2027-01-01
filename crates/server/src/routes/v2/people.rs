//! Who leaves a project or the server, and who comes back. In the app only. Nobody is invited: whoever works in a
//! project is in it.

use crate::AppState;
use crate::auth::{Admin, Web};
use crate::error::ApiResult;
use axum::Json;
use axum::extract::{Path, State};
use cairn_core::account::Account;
use cairn_store::people::Left;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Who {
    person_id: String,
}

pub async fn remove(
    State(state): State<AppState>,
    Web(me): Web,
    Path(project): Path<String>,
    Json(who): Json<Who>,
) -> ApiResult<Value> {
    state.store.take_out(&me, &project, &who.person_id).await?;
    Ok(Json(json!({"ok": true})))
}

pub async fn add_back(
    State(state): State<AppState>,
    Web(me): Web,
    Path(project): Path<String>,
    Json(who): Json<Who>,
) -> ApiResult<Value> {
    state.store.add_back(&me, &project, &who.person_id).await?;
    Ok(Json(json!({"ok": true})))
}

pub async fn removed(
    State(state): State<AppState>,
    Web(me): Web,
    Path(project): Path<String>,
) -> ApiResult<Vec<Left>> {
    Ok(Json(state.store.taken_out(&me, &project).await?))
}

pub async fn close(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Path(person): Path<String>,
) -> ApiResult<Account> {
    Ok(Json(state.store.close(&admin.person_id, &person).await?))
}
