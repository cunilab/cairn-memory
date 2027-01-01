//! What a session gets by itself, what a search finds, and the report about both.

use super::Asking;
use crate::AppState;
use crate::error::ApiResult;
use axum::Json;
use axum::extract::State;
use cairn_core::v2::checked::Checks;
use cairn_core::v2::ran::Heard;
use cairn_core::v2::recall::{Ask, Done, HOW, Moment, Search, Told, parts};
use cairn_store::instructions::{InstructionField, InstructionSource};
use cairn_store::v2::Meaning;
use std::time::Duration;

/// A person waits for a hook. The words decide when the model is busy.
pub(super) const HOOK: Duration = Duration::from_millis(300);
pub(super) const TOOL: Duration = Duration::from_secs(2);
/// More sentences than this say nothing new.
const SENTENCES: usize = 12;

pub(super) async fn meaning(state: &AppState, texts: &[String], wait: Duration) -> Option<Meaning> {
    let texts: Vec<&str> = texts
        .iter()
        .map(String::as_str)
        .filter(|text| !text.trim().is_empty())
        .take(SENTENCES)
        .collect();
    match texts.is_empty() {
        true => None,
        false => state.meaning(&texts, wait).await,
    }
}

pub async fn recall(
    State(state): State<AppState>,
    asking: Asking,
    Json(ask): Json<Ask>,
) -> ApiResult<Told> {
    let texts = match (ask.moment, &ask.text, &ask.error) {
        (Moment::Message, Some(text), _) => parts(text),
        (Moment::Failed, _, Some(error)) => vec![error.line.clone()],
        _ => Vec::new(),
    };
    let meaning = meaning(&state, &texts, HOOK).await;
    let mut told = asking
        .v2
        .recall(&asking.who, &ask, meaning.as_ref())
        .await?;
    if let Some(opening) = &mut told.opening {
        let texts = state
            .store
            .effective_instructions(&asking.who.account, asking.who.at.project.as_deref())
            .await?;
        // The words of the server or the project. Else each `cairn` has its own.
        let own = |field: &InstructionField| {
            (field.source != InstructionSource::Default).then(|| field.text.clone())
        };
        opening.how = Some(own(&texts.session_instruction).unwrap_or_else(|| HOW.to_owned()));
        opening.reminder = own(&texts.stop_nudge);
    }
    Ok(Json(told))
}

pub async fn checked(asking: Asking, Json(checks): Json<Checks>) -> ApiResult<()> {
    asking.v2.checked(&asking.who, &checks).await?;
    Ok(Json(()))
}

pub async fn search(
    State(state): State<AppState>,
    asking: Asking,
    Json(search): Json<Search>,
) -> ApiResult<Told> {
    let text: Vec<String> = search.query.iter().cloned().collect();
    let meaning = meaning(&state, &text, TOOL).await;
    Ok(Json(
        asking
            .v2
            .search(&asking.who, &search, meaning.as_ref())
            .await?,
    ))
}

pub async fn done(asking: Asking, Json(done): Json<Done>) -> ApiResult<Heard> {
    Ok(Json(asking.v2.recalled(&asking.who, &done).await?))
}
