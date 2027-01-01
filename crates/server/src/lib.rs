//! REST transport for Cairn Memory: routes under `/cairn-memory`, on `cairn-store`.

mod auth;
pub mod commands;
mod error;
pub mod routes;
mod sign_in;
pub mod worker;

pub use error::ApiError;
pub use worker::LocalEmbeddings;

use axum::Router;
use axum::http::HeaderMap;
use cairn_store::Store;
use cairn_store::backup::Backups;
use cairn_store::files::Files;
use cairn_store::v2::{Meaning, V2};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

/// The server's version, for `GET /health` and for judging a device's client.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
pub struct AppState {
    pub store: Store,
    pub embeddings: Option<LocalEmbeddings>,
    /// Lets `/search` with `debug: true` return the gate inputs; only for score calibration.
    pub debug_scores: bool,
    /// The routes of 0.2.0 exist only with this, which is only there with `CAIRN_V2=1`.
    pub v2: Option<V2>,
    /// `CAIRN_PUBLIC_URL`: the address agents are given, no trailing slash.
    public_url: Option<String>,
    /// The folder of the nightly backups, when this server has one.
    pub backups: Option<Backups>,
    /// The folder with the files that agents keep, when this server has one.
    pub files: Option<Files>,
    /// Whoever comes first may make the first account, as in 0.1. Only for tests: a server of 0.2.0 wants
    /// the start link.
    pub anybody_first: bool,
    /// The server ends after this answer. Whatever started it starts it again.
    pub stop: Arc<Notify>,
    sign_in: sign_in::SignIn,
}

impl AppState {
    pub fn new(store: Store, embeddings: Option<LocalEmbeddings>) -> Self {
        Self {
            store,
            embeddings,
            debug_scores: false,
            v2: None,
            public_url: None,
            backups: None,
            files: None,
            anybody_first: false,
            stop: Arc::default(),
            sign_in: sign_in::SignIn::default(),
        }
    }

    pub fn with_v2(mut self, v2: Option<V2>) -> Self {
        self.v2 = v2;
        self
    }

    pub fn with_public_url(mut self, url: Option<String>) -> Self {
        self.public_url = url
            .map(|u| u.trim().trim_end_matches('/').to_owned())
            .filter(|u| !u.is_empty());
        self
    }

    /// `CAIRN_PUBLIC_URL`, when somebody set it.
    fn fixed_url(&self) -> Option<&str> {
        self.public_url.as_deref()
    }

    /// What these texts mean, if the search model answers within `wait`. Nothing waits longer for it.
    pub async fn meaning(&self, texts: &[&str], wait: Duration) -> Option<Meaning> {
        let model = self.embeddings.as_ref()?;
        let vectors = tokio::time::timeout(wait, model.queries(texts))
            .await
            .ok()??;
        let model = cairn_core::process::embed::model_label();
        Some(Meaning { model, vectors })
    }

    /// The address to tell agents: `CAIRN_PUBLIC_URL`, else the address this request came to
    /// (a reverse proxy's `x-forwarded-host` and `x-forwarded-proto` win over `host`, and its
    /// `x-forwarded-prefix` is the path it stripped, such as `/agent`).
    pub fn public_url(&self, headers: &HeaderMap) -> String {
        if let Some(url) = &self.public_url {
            return url.clone();
        }
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let host = header("x-forwarded-host")
            .or_else(|| header("host"))
            .map(|h| h.split(',').next().unwrap_or(h).trim())
            .filter(|h| {
                !h.is_empty()
                    && h.chars()
                        .all(|c| c.is_ascii_alphanumeric() || ".:-[]_".contains(c))
            });
        let scheme = match header("x-forwarded-proto").map(str::trim) {
            Some("https") => "https",
            _ => "http",
        };
        let prefix = header("x-forwarded-prefix")
            .map(|p| p.trim().trim_end_matches('/'))
            .filter(|p| {
                p.starts_with('/')
                    && p.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "/._~-".contains(c))
            })
            .unwrap_or("");
        format!("{scheme}://{}{prefix}", host.unwrap_or("127.0.0.1:3111"))
    }
}

/// Every route. Background work is separate: `worker::spawn` in the server, `worker::tick` in tests.
pub fn router(state: AppState) -> Router {
    let mut router = routes::router();
    if state.v2.is_some() {
        router = router.nest("/cairn-memory/v2", routes::v2::router());
    }
    router.with_state(state)
}
