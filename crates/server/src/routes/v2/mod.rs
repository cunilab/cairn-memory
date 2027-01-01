//! The routes of 0.2.0, under `/cairn-memory/v2`. They exist only with `CAIRN_V2=1`.
//!
//! Every handler takes an `Asking`. It knows who asks and where, and it is the only way to the database,
//! so no route can forget to say it.

mod asking;
mod file;
mod install;
mod memory;
pub mod older;
mod people;
mod recall;
mod server;
mod stack;
mod start;
mod why;
mod work;

pub use asking::Asking;

use crate::AppState;
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/memories", post(memory::save))
        .route("/memories/search", post(recall::search))
        .route("/memories/{code}", get(memory::get))
        .route("/memories/{code}/settle", post(memory::settle))
        .route(
            "/memories/{code}/files/{n}",
            post(file::send)
                .layer(DefaultBodyLimit::max(cairn_core::v2::file::PART + 1024))
                .get(file::open),
        )
        .route("/memories/{code}/files/{n}/blank", post(file::blank))
        .route("/files/lost", post(file::lost))
        .route("/recall", post(recall::recall))
        .route("/recall/done", post(recall::done))
        .route("/why/{code}", get(why::why))
        .route("/checks", post(recall::checked))
        .route("/work", get(work::list).post(work::update))
        .route("/projects/{id}/stack", post(stack::read))
        .route("/projects/{id}/remove", post(people::remove))
        .route("/projects/{id}/add-back", post(people::add_back))
        .route("/projects/{id}/removed", get(people::removed))
        .route("/accounts/{id}/close", post(people::close))
        .route("/start", post(start::begin))
        .route("/start/page", post(start::page))
        .route("/start/told", post(start::told))
        // A backup is as large as it is.
        .route(
            "/start/backup",
            post(start::backup).layer(DefaultBodyLimit::disable()),
        )
        .route("/try", post(server::try_it))
        .route("/install/{name}", get(install::script))
        .route("/server", get(server::page))
        .route("/repairs", get(server::repairs).post(server::repaired))
        .route("/server/backup", post(server::backup))
        .route("/server/backups/{name}", get(server::download))
}
