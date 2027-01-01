//! The page behind the start link, and what the install line tells it. Nobody is signed in here: the secret of
//! the link is the only key, and it works once.

use crate::AppState;
use crate::error::{ApiError, ApiResult};
use crate::routes::account::Session;
use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::HeaderMap;
use cairn_store::backup::{Backups, Loaded};
use cairn_store::v2::Link;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Write;

/// The header that names the link for an upload, which has no JSON around it.
const SECRET: &str = "cairn-start";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secret {
    secret: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Begin {
    secret: String,
    email: Option<String>,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Told {
    secret: String,
    told: Computer,
}

/// What the install line did on the computer of the server.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Computer {
    /// The agents that are connected now.
    connected: Vec<String>,
    /// A memory was saved and found again.
    works: bool,
    /// What didn't work, in a sentence.
    problem: Option<String>,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, rename = "StartPage"))]
#[derive(Serialize)]
pub struct Page {
    /// Not the first account, but another password for the administrator.
    new_password: bool,
    used: bool,
    computer: Option<Computer>,
}

pub async fn page(State(state): State<AppState>, Json(body): Json<Secret>) -> ApiResult<Page> {
    let start = state.store.start_state(&body.secret).await?;
    Ok(Json(Page {
        new_password: start.link == Link::NewPassword,
        used: start.used,
        computer: start
            .told
            .and_then(|told| serde_json::from_value(told).ok()),
    }))
}

pub async fn begin(State(state): State<AppState>, Json(body): Json<Begin>) -> ApiResult<Session> {
    let email = body.email.as_deref();
    let session = state
        .store
        .start(&body.secret, email, &body.password)
        .await?;
    let person = session.account.person_id.clone();
    let first = email.is_some();
    let actions: &[&str] = match first {
        true => &["account_registered", "login"],
        false => &["password_changed", "login"],
    };
    for action in actions {
        let details = json!({"first_admin": first, "start_link": true});
        state
            .store
            .record_audit(&person, None, action, Some(&person), details)
            .await?;
    }
    Ok(Json(session.into()))
}

pub async fn told(State(state): State<AppState>, Json(body): Json<Told>) -> ApiResult<Value> {
    state
        .store
        .start_told(&body.secret, &json!(body.told))
        .await?;
    Ok(Json(json!({"ok": true})))
}

/// A backup in place of the first account. The body is the file as it was downloaded.
pub async fn backup(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Loaded> {
    let secret = headers
        .get(SECRET)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    state.store.start_from_backup(secret).await?;
    let backups = state.backups()?;
    let file = backups.folder().join("incoming.part");
    let failed = |error: String| ApiError::invalid(format!("the backup can't be used: {error}"));
    let written = receive(body, &file).await;
    let loaded = match written {
        Ok(()) => backups.load(&file).await,
        Err(error) => Err(error.to_string()),
    };
    let _ = std::fs::remove_file(&file);
    let loaded = loaded.map_err(failed)?;
    // The server starts again and adds the tables of its version to the older ones.
    state.stop.notify_one();
    Ok(Json(loaded))
}

async fn receive(body: Body, path: &std::path::Path) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut file = std::fs::File::create(path)?;
    let mut parts = body.into_data_stream();
    while let Some(part) = parts.next().await {
        file.write_all(&part.map_err(std::io::Error::other)?)?;
    }
    file.sync_all()
}

impl AppState {
    pub(crate) fn backups(&self) -> Result<&Backups, ApiError> {
        self.backups.as_ref().ok_or_else(|| {
            ApiError::invalid(
                "this server has no folder for backups: start it with `cairn up`, or set CAIRN_BACKUPS",
            )
        })
    }
}
