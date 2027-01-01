//! The routes of 0.2.0, under `/cairn-memory/v2`. They exist only with `CAIRN_V2=1`.
//!
//! Every handler takes an `Asking`. It knows who asks and where, and it is the only way to the database,
//! so no route can forget to say it.

mod asking;
mod memory;

pub use asking::Asking;

use crate::AppState;
use axum::Router;
use axum::routing::{get, post};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/memories", post(memory::save))
        .route("/memories/{code}", get(memory::get))
        .route("/memories/{code}/settle", post(memory::settle))
}
