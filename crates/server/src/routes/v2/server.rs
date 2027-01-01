//! Settings, Server: for the administrator's browser. And the test that the install line makes.

use super::Asking;
use crate::auth::Admin;
use crate::error::{ApiError, ApiResult, ErrorCode};
use crate::{AppState, VERSION};
use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;

use cairn_core::capture::redact_sensitive_content;
use cairn_store::backup::{File, Last, is_backup};
use cairn_store::files::Checked;
use cairn_store::repair::{Fault, Repair};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Read;

/// Of a download, one part at a time.
const PART: usize = 256 * 1024;

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, rename = "ServerPage"))]
#[derive(Serialize)]
pub struct Page {
    version: &'static str,
    /// The address that agents use.
    public_url: Option<String>,
    search_model: bool,
    /// How the last backup went. Nothing when this server makes none.
    last_backup: Option<Last>,
    backups: Vec<File>,
    /// Nothing when this server keeps no files.
    files: Option<FilesPage>,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Serialize)]
pub struct FilesPage {
    /// How they stood last night.
    checked: Option<Checked>,
    /// The disk is nearly full: new ones wait on the computers of the people.
    full: bool,
}

pub async fn page(State(state): State<AppState>, Admin(_): Admin) -> ApiResult<Page> {
    let backups = state.backups.as_ref();
    Ok(Json(Page {
        version: VERSION,
        public_url: state.fixed_url().map(str::to_owned),
        search_model: state.embeddings.is_some(),
        last_backup: match backups {
            Some(backups) => backups.last().await,
            None => None,
        },
        backups: backups.map(|it| it.files()).unwrap_or_default(),
        files: match &state.files {
            Some(files) => Some(FilesPage {
                checked: files.checked().await,
                full: !files.has_room(0),
            }),
            None => None,
        },
    }))
}

/// The program that makes them looks every few seconds.
pub async fn backup(State(state): State<AppState>, Admin(admin): Admin) -> ApiResult<Value> {
    state.backups()?.want().await.map_err(ApiError::invalid)?;
    record(&state, &admin.person_id, "backup_wanted", json!({})).await?;
    Ok(Json(json!({"ok": true})))
}

pub async fn download(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let backups = state.backups()?;
    let missing = || ApiError::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, "no such backup");
    if !is_backup(&name) {
        return Err(missing());
    }
    let mut file = std::fs::File::open(backups.folder().join(&name)).map_err(|_| missing())?;
    let bytes = file.metadata().map_or(0, |meta| meta.len());
    record(
        &state,
        &admin.person_id,
        "backup_downloaded",
        json!({"name": name}),
    )
    .await?;
    let parts = futures_util::stream::iter(std::iter::from_fn(move || {
        let mut part = vec![0; PART];
        match file.read(&mut part) {
            Ok(0) => None,
            Ok(n) => {
                part.truncate(n);
                Some(Ok(part))
            }
            Err(error) => Some(Err(error)),
        }
    }));
    let mut response = Response::new(Body::from_stream(parts));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(header::CONTENT_LENGTH, bytes.into());
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let name = format!("attachment; filename=\"{name}\"");
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&name).map_err(|_| missing())?,
    );
    Ok(response)
}

async fn record(
    state: &AppState,
    person: &str,
    action: &str,
    details: Value,
) -> Result<(), ApiError> {
    Ok(state
        .store
        .record_audit(person, None, action, None, details)
        .await?)
}

/// Saves a memory, finds it, and takes it back before anybody can see it.
pub async fn try_it(asking: Asking) -> ApiResult<Value> {
    let works = asking.v2.try_it(&asking.who).await?;
    Ok(Json(json!({"works": works})))
}

/// For the page Fixes.
pub async fn repairs(State(state): State<AppState>, Admin(_): Admin) -> ApiResult<Vec<Repair>> {
    Ok(Json(state.store.repairs().await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repaired {
    repairs: Vec<OnComputer>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnComputer {
    fault: Fault,
    did: String,
    worked: bool,
}

/// What `cairn doctor` repaired on a computer. The server knows its name.
pub async fn repaired(
    State(state): State<AppState>,
    asking: Asking,
    Json(body): Json<Repaired>,
) -> ApiResult<Value> {
    let device =
        asking.who.device.as_deref().ok_or_else(|| {
            ApiError::invalid("a computer says what it repaired, and not the app")
        })?;
    if body.repairs.len() > 20 || body.repairs.iter().any(|it| !it.fault.is_of_a_computer()) {
        return Err(ApiError::invalid(
            "at most 20 repairs, each of a fault that a computer repairs",
        ));
    }
    let place = state.store.device_name(device).await?;
    for it in &body.repairs {
        let did = redact_sensitive_content(&it.did);
        state
            .store
            .note_repair(it.fault, &place, &did, it.worked)
            .await?;
    }
    Ok(Json(json!({"ok": true})))
}
