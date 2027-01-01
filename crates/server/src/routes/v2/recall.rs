//! What a session gets by itself, what a search finds, and the report about both.

use super::Asking;
use crate::AppState;
use crate::error::ApiResult;
use axum::Json;
use axum::extract::State;
use cairn_core::v2::checked::Checks;
use cairn_core::v2::recall::{Ask, Done, HOW, Search, Told};
use cairn_store::instructions::{InstructionField, InstructionSource};

pub async fn recall(
    State(state): State<AppState>,
    asking: Asking,
    Json(ask): Json<Ask>,
) -> ApiResult<Told> {
    let mut told = asking.v2.recall(&asking.who, &ask, None).await?;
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

pub async fn search(asking: Asking, Json(search): Json<Search>) -> ApiResult<Told> {
    Ok(Json(asking.v2.search(&asking.who, &search, None).await?))
}

pub async fn done(asking: Asking, Json(done): Json<Done>) -> ApiResult<()> {
    asking.v2.recalled(&asking.who, &done).await?;
    Ok(Json(()))
}
