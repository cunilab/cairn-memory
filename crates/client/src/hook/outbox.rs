//! Released outbox records are inputs to the private spool transfer.

use crate::Error;
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;

#[derive(Deserialize)]
pub(super) struct LegacyQueue {
    pub version: u32,
    pub origin: String,
    pub device: String,
    pub events: Vec<LegacyEvent>,
}

#[derive(Deserialize)]
pub(super) struct LegacyEvent {
    pub event_id: String,
    pub body: Value,
    pub path: Option<String>,
    #[serde(default)]
    pub queued_at: u64,
}

/// What a hook may print or store about a failed call: the status, a fixed category and a local
/// hint, never the server's own text, which can quote the request (capture content, a session
/// id). Transport errors are local text already.
pub(super) fn safe(error: &Error, config_path: Option<&Path>) -> String {
    let Error::Status { status, .. } = error else {
        return error.to_string();
    };
    match status {
        401 => format!("HTTP 401 (unauthorized); {}", crate::auth_hint(config_path)),
        403 => "HTTP 403 (forbidden); this device may not do this, see `cairn doctor`".to_owned(),
        429 => "HTTP 429 (rate limited)".to_owned(),
        400..=499 => format!("HTTP {status} (rejected)"),
        _ => format!("HTTP {status} (server error)"),
    }
}
