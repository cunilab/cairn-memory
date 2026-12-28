//! Agent instructions: the session-start line and the Stop reminder. The global texts are for any
//! signed-in caller to read and a server admin to change; a project's overrides are for its members
//! to read and its owner (or an admin) to change. Web sessions change them, never a device token.

use crate::AppState;
use crate::auth::{Admin, Agent, Web};
use crate::error::ApiResult;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, header::USER_AGENT};
use cairn_core::account::{ClientInfo, ClientKind, parse_user_agent, version_older};
use cairn_core::instructions::MAX_INSTRUCTION_BYTES;
use cairn_store::instructions::{AgentInstructions, InstructionsUpdate};
use serde::Deserialize;

/// A field left out stays as it is; an empty text clears it (the next level applies).
#[derive(Deserialize)]
pub struct Update {
    #[serde(default)]
    session_instruction: Option<String>,
    #[serde(default)]
    stop_nudge: Option<String>,
    #[serde(default)]
    chat_instruction: Option<String>,
    /// The versions the console showed, for the fields it changes. Without one the field is
    /// written as before 0.1.25.
    #[serde(default)]
    versions: Versions,
}

#[derive(Default, Deserialize)]
pub struct Versions {
    session: Option<i32>,
    stop: Option<i32>,
    chat: Option<i32>,
}

impl From<Update> for InstructionsUpdate {
    fn from(update: Update) -> Self {
        Self {
            session_instruction: update.session_instruction,
            stop_nudge: update.stop_nudge,
            chat_instruction: update.chat_instruction,
            versions: [
                update.versions.session,
                update.versions.stop,
                update.versions.chat,
            ],
        }
    }
}

pub(super) fn client_info(headers: &HeaderMap) -> Option<ClientInfo> {
    parse_user_agent(headers.get(USER_AGENT)?.to_str().ok()?)
}

/// Keep the owner-configured instruction and the brief within their existing byte caps.
pub(super) fn append_update_reminder(
    text: &mut String,
    version: Option<&str>,
    separator: char,
    cap: usize,
) {
    let Some(client) = version.filter(|version| version_older(version, crate::VERSION)) else {
        return;
    };
    let reminder = format!(
        "Cairn {client} is older than the server {}. Ask the user to run cairn update.",
        crate::VERSION
    );
    if text.len() + usize::from(!text.is_empty()) + reminder.len() <= cap {
        if !text.is_empty() {
            text.push(separator);
        }
        text.push_str(&reminder);
    }
}

pub async fn global(
    State(state): State<AppState>,
    Agent(account): Agent,
    headers: HeaderMap,
) -> ApiResult<AgentInstructions> {
    let mut instructions = state
        .store
        .agent_instructions(&account.person_id, account.is_admin, None)
        .await?;
    if let Some(info) = client_info(&headers)
        && info.kind == Some(ClientKind::Hook)
        && info.agent.as_deref() == Some("hermes")
    {
        append_update_reminder(
            &mut instructions.session_instruction.text,
            info.version.as_deref(),
            ' ',
            MAX_INSTRUCTION_BYTES,
        );
    }
    Ok(Json(instructions))
}

pub async fn set_global(
    State(state): State<AppState>,
    Admin(account): Admin,
    Json(body): Json<Update>,
) -> ApiResult<AgentInstructions> {
    Ok(Json(
        state
            .store
            .set_agent_instructions(
                &account.person_id,
                account.is_admin,
                None,
                None,
                &body.into(),
            )
            .await?,
    ))
}

pub async fn project(
    State(state): State<AppState>,
    Agent(account): Agent,
    Path(project_id): Path<String>,
) -> ApiResult<AgentInstructions> {
    Ok(Json(
        state
            .store
            .agent_instructions(&account.person_id, account.is_admin, Some(&project_id))
            .await?,
    ))
}

pub async fn set_project(
    State(state): State<AppState>,
    Web(account): Web,
    Path(project_id): Path<String>,
    Json(body): Json<Update>,
) -> ApiResult<AgentInstructions> {
    Ok(Json(
        state
            .store
            .set_agent_instructions(
                &account.person_id,
                account.is_admin,
                None,
                Some(&project_id),
                &body.into(),
            )
            .await?,
    ))
}
