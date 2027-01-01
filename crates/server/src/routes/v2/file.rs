//! The bytes of files: they come in parts, and go out as a stream. A file is always asked for by its memory and
//! its number, never by its hash.

use super::Asking;
use crate::AppState;
use crate::error::{ApiError, ApiResult, ErrorCode};
use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use cairn_core::v2::file::{Arrived, FileOf, FileState};
use cairn_core::v2::{Refusal, Why};
use cairn_store::files::{Files, Problem};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

/// Of a download, one part at a time.
const PART: usize = 256 * 1024;
/// A browser may show these. Anything else is only saved, so no file can run as a page of the app.
const PICTURES: [&str; 5] = [
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
];

impl AppState {
    pub fn files(&self) -> Result<&Files, ApiError> {
        self.files.as_ref().ok_or_else(|| {
            let text =
                "This server keeps no files: CAIRN_FILES names no folder. Save it without `files`.";
            Refusal::new(Why::Validation, text).into()
        })
    }
}

fn problem(problem: Problem) -> ApiError {
    let refusal = match problem {
        Problem::NoRoom => Refusal::new(
            Why::NoRoom,
            "The disk of the server is nearly full. The file waits on this computer and goes out later.",
        ),
        Problem::Missing => Refusal::new(
            Why::NotHere,
            "This file is missing on the server. It comes back from the next computer that still has it.",
        ),
        Problem::Disk(text) => {
            eprintln!("files: {text}");
            return ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                "the server can't write or read its files",
            );
        }
    };
    refusal.into()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    /// Where this part begins.
    #[serde(default)]
    from: u64,
    /// The size of the whole file.
    of: u64,
}

/// `have`: nothing to send. Else the next part begins at `next`. An empty part only asks.
pub async fn send(
    State(state): State<AppState>,
    asking: Asking,
    Path((code, n)): Path<(String, i16)>,
    Query(part): Query<Part>,
    body: Bytes,
) -> ApiResult<Arrived> {
    let files = state.files()?;
    let wanted = asking.v2.file_wanted(&asking.who, &code, n).await?;
    if wanted.have {
        return Ok(Json(Arrived {
            have: true,
            next: part.of,
        }));
    }
    let hash = wanted.hash;
    let (arrived, kind) = files
        .receive(
            format!("{code}-{n}"),
            hash.clone(),
            part.from,
            part.of,
            body.into(),
        )
        .await
        .map_err(problem)?;
    if arrived.have {
        asking
            .v2
            .file_arrived(&asking.who, &code, n, &hash, part.of, kind)
            .await?;
    }
    Ok(Json(arrived))
}

pub async fn open(
    State(state): State<AppState>,
    asking: Asking,
    Path((code, n)): Path<(String, i16)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let file = asking.v2.file(&asking.who, &code, n).await?;
    is_open(&file)?;
    let (mut bytes, size) = state.files()?.open(&file.hash).await.map_err(problem)?;
    let from = begins(&headers).filter(|from| *from <= size);
    if let Some(from) = from {
        bytes
            .seek(SeekFrom::Start(from))
            .map_err(|error| problem(Problem::Disk(error.to_string())))?;
    }
    let mut response = Response::new(Body::from_stream(parts(bytes)));
    let out = response.headers_mut();
    let kind = file.kind.as_deref().unwrap_or_default();
    let shown = PICTURES.contains(&kind);
    let kind = if shown {
        kind
    } else {
        "application/octet-stream"
    };
    out.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(kind).expect("a kind of the list"),
    );
    out.insert(header::CONTENT_LENGTH, (size - from.unwrap_or(0)).into());
    out.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    out.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    out.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let how = if shown { "inline" } else { "attachment" };
    if let Ok(name) =
        HeaderValue::from_str(&format!("{how}; filename*=UTF-8''{}", encoded(&file.name)))
    {
        out.insert(header::CONTENT_DISPOSITION, name);
    }
    if let Some(from) = from {
        let range = format!("bytes {from}-{}/{size}", size.saturating_sub(1).max(from));
        out.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&range).expect("numbers"),
        );
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
    }
    Ok(response)
}

fn is_open(file: &FileOf) -> Result<(), Refusal> {
    let name = &file.name;
    match file.state {
        // What is missing may have come back since.
        FileState::Here | FileState::Missing => Ok(()),
        FileState::Blanked => Err(Refusal::new(
            Why::NotFound,
            format!("A person blanked {name}."),
        )),
        FileState::OnItsWay => Err(Refusal::new(Why::NotHere, format!("{}.", file.text()))),
    }
}

/// `bytes=100-`, from a download that goes on. Every other range gets the whole file.
fn begins(headers: &HeaderMap) -> Option<u64> {
    let range = headers.get(header::RANGE)?.to_str().ok()?;
    range
        .strip_prefix("bytes=")?
        .strip_suffix('-')?
        .parse()
        .ok()
}

fn parts(mut file: File) -> impl futures_util::Stream<Item = std::io::Result<Vec<u8>>> {
    futures_util::stream::iter(std::iter::from_fn(move || {
        let mut part = vec![0; PART];
        match file.read(&mut part) {
            Ok(0) => None,
            Ok(n) => {
                part.truncate(n);
                Some(Ok(part))
            }
            Err(error) => Some(Err(error)),
        }
    }))
}

/// For a header, where only some letters may stand as they are.
fn encoded(name: &str) -> String {
    name.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub async fn blank(
    State(state): State<AppState>,
    asking: Asking,
    Path((code, n)): Path<(String, i16)>,
) -> ApiResult<Value> {
    if let Some(hash) = asking.v2.blank_file(&asking.who, &code, n).await? {
        state.files()?.remove(&hash).await.map_err(problem)?;
    }
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Has {
    hashes: Vec<String>,
}

#[derive(Serialize)]
pub struct Lost {
    code: String,
    n: i16,
    hash: String,
}

/// A computer says which copies it has, and hears which of them the server lost. It hears nothing about the rest.
pub async fn lost(asking: Asking, Json(has): Json<Has>) -> ApiResult<Vec<Lost>> {
    let hashes = &has.hashes[..has.hashes.len().min(5_000)];
    let lost = asking.v2.files_lost(&asking.who, hashes).await?;
    let lost = lost
        .into_iter()
        .map(|(code, n, hash)| Lost { code, n, hash });
    Ok(Json(lost.collect()))
}
