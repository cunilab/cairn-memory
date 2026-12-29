//! Agent instructions: the session-start line and the Stop reminder, each resolved per field as
//! project override, then global text, then the built-in default. Global texts sit in
//! `server_state`; a project's overrides are columns of `projects`.

use crate::{Result, Store, StoreError};
use cairn_core::account::ADMIN_ONLY_ERROR;
use cairn_core::id::new_id;
use cairn_core::instructions::{
    DEFAULT_CHAT_INSTRUCTION, DEFAULT_SESSION_INSTRUCTION, DEFAULT_STOP_NUDGE,
    MAX_INSTRUCTION_BYTES, NAMES, validate_instruction,
};
use serde::Serialize;
use sqlx::PgConnection;

/// Audit action written for every changed field; metadata has `scope`, `field`, `old` and `new`.
pub const INSTRUCTIONS_AUDIT: &str = "agent_instructions_changed";
use crate::text_review::{TextRevision, close_text_fixes, lock_instructions};
const GLOBAL_KEYS: [&str; 3] = [
    "agent_session_instruction",
    "agent_stop_nudge",
    "agent_chat_instruction",
];
pub(crate) const FIELDS: [&str; 3] = ["session_instruction", "stop_nudge", "chat_instruction"];

/// Where the text an agent receives comes from.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InstructionSource {
    Project,
    Global,
    Default,
}

/// One field at one scope.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InstructionField {
    /// What the agent receives for this scope.
    pub text: String,
    pub source: InstructionSource,
    /// The text saved at exactly this scope, `None` when there is none.
    pub own: Option<String>,
    /// What applies when `own` is cleared: the global text or the built-in default.
    pub inherited: String,
    pub inherited_source: InstructionSource,
    /// The version of this text at this scope. A save that sends it is refused once it moved.
    pub version: i32,
}

/// The fields at one scope. The chat instruction is global.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentInstructions {
    pub session_instruction: InstructionField,
    pub stop_nudge: InstructionField,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub chat_instruction: Option<InstructionField>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub max_bytes: usize,
}

/// A change: `None` leaves a field alone, an empty text clears it.
#[derive(Clone, Debug, Default)]
pub struct InstructionsUpdate {
    pub session_instruction: Option<String>,
    pub stop_nudge: Option<String>,
    pub chat_instruction: Option<String>,
    /// The versions the person saw, in the order of the fields. A field without one is written
    /// whatever its version.
    pub versions: [Option<i32>; 3],
}

fn default_text(field: usize) -> &'static str {
    [
        DEFAULT_SESSION_INSTRUCTION,
        DEFAULT_STOP_NUDGE,
        DEFAULT_CHAT_INSTRUCTION,
    ][field]
}

fn field(
    own: Option<String>,
    global: Option<&str>,
    default: &str,
    project: bool,
) -> InstructionField {
    let (inherited, inherited_source) = match global.filter(|text| !text.is_empty()) {
        Some(text) if project => (text.to_owned(), InstructionSource::Global),
        _ => (default.to_owned(), InstructionSource::Default),
    };
    let own = own.filter(|text| !text.is_empty());
    let (text, source) = match &own {
        Some(text) if project => (text.clone(), InstructionSource::Project),
        Some(text) => (text.clone(), InstructionSource::Global),
        None => (inherited.clone(), inherited_source),
    };
    InstructionField {
        text,
        source,
        own,
        inherited,
        inherited_source,
        version: 0,
    }
}

async fn global_values(conn: &mut PgConnection) -> Result<[Option<String>; 3]> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM server_state WHERE key = ANY($1)")
            .bind(&GLOBAL_KEYS[..])
            .fetch_all(conn)
            .await?;
    let mut out = [None, None, None];
    for (key, value) in rows {
        if let Some(i) = GLOBAL_KEYS.iter().position(|candidate| *candidate == key) {
            out[i] = Some(value);
        }
    }
    Ok(out)
}

async fn project_values(conn: &mut PgConnection, project_id: &str) -> Result<[Option<String>; 3]> {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT session_instruction, stop_nudge FROM projects WHERE project_id = $1",
    )
    .bind(project_id)
    .fetch_optional(conn)
    .await?;
    let (a, b) = row.ok_or_else(|| StoreError::NotFound("project".into()))?;
    Ok([a, b, None])
}

async fn view(conn: &mut PgConnection, project_id: Option<&str>) -> Result<AgentInstructions> {
    let global = global_values(conn).await?;
    let own = match project_id {
        Some(id) => project_values(conn, id).await?,
        None => global.clone(),
    };
    let build = |i: usize| {
        field(
            own[i].clone(),
            global[i].as_deref(),
            default_text(i),
            project_id.is_some(),
        )
    };
    Ok(AgentInstructions {
        session_instruction: build(0),
        stop_nudge: build(1),
        chat_instruction: project_id.is_none().then(|| build(2)),
        max_bytes: MAX_INSTRUCTION_BYTES,
    })
}

/// The text an agent receives for one field at one scope.
pub(crate) async fn text_at(
    conn: &mut PgConnection,
    field_index: usize,
    project_id: Option<&str>,
) -> Result<String> {
    let global = global_values(conn).await?;
    let own = match project_id {
        Some(id) => project_values(conn, id).await?,
        None => global.clone(),
    };
    Ok(field(
        own[field_index].clone(),
        global[field_index].as_deref(),
        default_text(field_index),
        project_id.is_some(),
    )
    .text)
}

/// One change that moved the text of a field at a scope, oldest first.
struct Change {
    old: String,
    at: i64,
    by: Option<String>,
    by_closed: bool,
    /// Made at this scope itself, not inherited from a global change.
    own: bool,
}

/// Every change of the text a scope reads, in the order of writing. A project's text also moves
/// with the global one while the project has none of its own.
async fn changes(
    conn: &mut PgConnection,
    field_index: usize,
    project_id: Option<&str>,
) -> Result<Vec<Change>> {
    // The action is written out, so the partial index on it applies.
    let sql = format!(
        "SELECT coalesce(e.metadata ->> 'old', '') AS old,
                extract(epoch FROM e.created_at)::bigint AS at, a.email,
                a.status IS NOT DISTINCT FROM 'disabled' AS by_closed,
                e.subject_id IS NOT DISTINCT FROM $1 AS own
           FROM audit_events e LEFT JOIN accounts a ON a.person_id = e.person_id
          WHERE e.action = '{INSTRUCTIONS_AUDIT}' AND e.metadata ->> 'field' = $2
            AND (e.subject_id = $1
                 OR (e.subject_id IS NULL AND ($1::text IS NULL OR coalesce((
                        SELECT x.metadata ->> 'new' FROM audit_events x
                         WHERE x.action = '{INSTRUCTIONS_AUDIT}' AND x.subject_id = $1
                           AND x.metadata ->> 'field' = $2
                           AND (x.created_at, x.audit_id) < (e.created_at, e.audit_id)
                         ORDER BY x.created_at DESC, x.audit_id DESC LIMIT 1), '') = '')))
          ORDER BY e.created_at, e.audit_id"
    );
    let rows: Vec<(String, i64, Option<String>, bool, bool)> = sqlx::query_as(&sql)
        .bind(project_id)
        .bind(FIELDS[field_index])
        .fetch_all(conn)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(old, at, by, by_closed, own)| Change {
            old,
            at,
            by,
            by_closed,
            own,
        })
        .collect())
}

/// The version of the text a scope reads: one more than the changes that moved it.
pub(crate) async fn version(
    conn: &mut PgConnection,
    field_index: usize,
    project_id: Option<&str>,
) -> Result<i32> {
    let changes = changes(conn, field_index, project_id).await?;
    Ok(i32::try_from(changes.len() + 1).unwrap_or(i32::MAX))
}

/// The texts saved at this scope before the current one, newest first.
pub(crate) async fn history(
    conn: &mut PgConnection,
    field_index: usize,
    project_id: Option<&str>,
) -> Result<Vec<TextRevision>> {
    let mut texts = Vec::new();
    let mut changed = (None, None, false);
    for (version, change) in (1..).zip(changes(conn, field_index, project_id).await?) {
        if !change.own {
            continue;
        }
        texts.push(TextRevision {
            version,
            text: change.old,
            changed_at: changed.0,
            changed_by: changed.1,
            changed_by_closed: changed.2,
        });
        changed = (Some(change.at), change.by, change.by_closed);
    }
    texts.reverse();
    Ok(texts)
}

/// The view a console reads, with the version of each text. The versions are read first, so a
/// write in between can only make one too old.
async fn versioned(conn: &mut PgConnection, project_id: Option<&str>) -> Result<AgentInstructions> {
    let mut versions = [1; 3];
    for (i, known) in versions.iter_mut().enumerate() {
        if i < 2 || project_id.is_none() {
            *known = version(conn, i, project_id).await?;
        }
    }
    let mut now = view(conn, project_id).await?;
    now.session_instruction.version = versions[0];
    now.stop_nudge.version = versions[1];
    if let Some(chat) = &mut now.chat_instruction {
        chat.version = versions[2];
    }
    Ok(now)
}

/// The audit event of one changed text, which is also its history. Its time is the moment of
/// writing, under the lock, not the start of a transaction that may have waited for it.
pub(crate) async fn audit_change(
    conn: &mut PgConnection,
    person_id: &str,
    device_id: Option<&str>,
    project_id: Option<&str>,
    field_index: usize,
    old: &str,
    new: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO audit_events (audit_id, person_id, device_id, action, subject_id, metadata, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, clock_timestamp())",
    )
    .bind(new_id("aud"))
    .bind(person_id)
    .bind(device_id)
    .bind(INSTRUCTIONS_AUDIT)
    .bind(project_id)
    .bind(serde_json::json!({
        "scope": if project_id.is_some() { "project" } else { "global" },
        "field": FIELDS[field_index],
        "old": old,
        "new": new,
    }))
    .execute(conn)
    .await?;
    Ok(())
}

/// A change of a global text ends the fixes of the projects that read it.
async fn close_inherited_fixes(conn: &mut PgConnection, field_index: usize) -> Result<()> {
    sqlx::query(&format!(
        "UPDATE fixes SET status = 'resolved', done_at = now(), quiet_seen_at = NULL
          WHERE detector = 'F14' AND subject_id = $1 AND status IN ('pending', 'waiting', 'failed')
            AND project_id IN (SELECT project_id FROM projects WHERE coalesce({}, '') = '')",
        FIELDS[field_index]
    ))
    .bind(NAMES[field_index])
    .execute(conn)
    .await?;
    Ok(())
}

/// Writes checked texts at one scope. The caller holds `lock_instructions` and has checked that
/// the person may change them. An empty text clears the field.
/// The source of one field in the texts the session brief carries for this person and project.
pub(crate) async fn brief_source(
    conn: &mut PgConnection,
    person_id: &str,
    project_id: Option<&str>,
    field_index: usize,
) -> Result<InstructionSource> {
    let brief = brief_view(conn, person_id, project_id).await?;
    Ok(match field_index {
        0 => brief.session_instruction.source,
        1 => brief.stop_nudge.source,
        // The chat instruction has no project text.
        _ => InstructionSource::Global,
    })
}

/// What applies to the person's project, or globally without one or for a project they are not a
/// member of.
async fn brief_view(
    conn: &mut PgConnection,
    person_id: &str,
    project_id: Option<&str>,
) -> Result<AgentInstructions> {
    let member = match project_id {
        Some(id) => {
            sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM project_members WHERE person_id = $1 AND project_id = $2)",
            )
            .bind(person_id)
            .bind(id)
            .fetch_one(&mut *conn)
            .await?
        }
        None => false,
    };
    view(conn, project_id.filter(|_| member)).await
}

/// Locks the project row, which a transfer also takes, and says whether the person may change the
/// project's instructions: its owner or a server admin.
pub(crate) async fn lock_project_owner(
    conn: &mut PgConnection,
    person_id: &str,
    is_admin: bool,
    project_id: &str,
) -> Result<bool> {
    let owner: String =
        sqlx::query_scalar("SELECT owner_id FROM projects WHERE project_id = $1 FOR UPDATE")
            .bind(project_id)
            .fetch_optional(conn)
            .await?
            .ok_or_else(|| StoreError::NotFound("project".into()))?;
    Ok(owner == person_id || is_admin)
}

pub(crate) async fn write(
    conn: &mut PgConnection,
    person_id: &str,
    device_id: Option<&str>,
    project_id: Option<&str>,
    changes: &[(usize, String)],
) -> Result<()> {
    let before = match project_id {
        Some(id) => project_values(conn, id).await?,
        None => global_values(conn).await?,
    };
    for (i, new) in changes {
        let i = *i;
        let old = before[i].clone().unwrap_or_default();
        if old == *new {
            continue;
        }
        match project_id {
            Some(id) => {
                sqlx::query(&format!(
                    "UPDATE projects SET {} = NULLIF($2, '') WHERE project_id = $1",
                    FIELDS[i]
                ))
                .bind(id)
                .bind(new)
                .execute(&mut *conn)
                .await?;
            }
            None if new.is_empty() => {
                sqlx::query("DELETE FROM server_state WHERE key = $1")
                    .bind(GLOBAL_KEYS[i])
                    .execute(&mut *conn)
                    .await?;
            }
            None => {
                sqlx::query(
                    "INSERT INTO server_state (key, value) VALUES ($1, $2)
                     ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
                )
                .bind(GLOBAL_KEYS[i])
                .bind(new)
                .execute(&mut *conn)
                .await?;
            }
        }
        audit_change(conn, person_id, device_id, project_id, i, &old, new).await?;
        close_text_fixes(conn, NAMES[i], project_id, "resolved").await?;
        // A project without its own text reads the global one, so its text changed as well.
        if project_id.is_none() && i < 2 {
            close_inherited_fixes(conn, i).await?;
        }
    }
    Ok(())
}

impl Store {
    pub async fn chat_instruction(&self) -> Result<String> {
        let own: Option<String> =
            sqlx::query_scalar("SELECT value FROM server_state WHERE key = $1")
                .bind(GLOBAL_KEYS[2])
                .fetch_optional(&self.pool)
                .await?;
        Ok(own
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| DEFAULT_CHAT_INSTRUCTION.to_owned()))
    }

    /// The global instructions, or a project's with its overrides. A project the person is not a
    /// member of (an admin sees every project) is not found.
    pub async fn agent_instructions(
        &self,
        person_id: &str,
        is_admin: bool,
        project_id: Option<&str>,
    ) -> Result<AgentInstructions> {
        let mut conn = self.pool.acquire().await?;
        if let Some(id) = project_id
            && !is_admin
        {
            let member: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM project_members WHERE person_id = $1 AND project_id = $2)",
            )
            .bind(person_id)
            .bind(id)
            .fetch_one(&mut *conn)
            .await?;
            if !member {
                return Err(StoreError::NotFound("project".into()));
            }
        }
        versioned(&mut conn, project_id).await
    }

    /// The texts the hook gets with the session brief: what applies to the person's project (or
    /// globally without one, or for a project they are not a member of).
    pub async fn effective_instructions(
        &self,
        person_id: &str,
        project_id: Option<&str>,
    ) -> Result<AgentInstructions> {
        let mut conn = self.pool.acquire().await?;
        brief_view(&mut conn, person_id, project_id).await
    }

    /// Saves the given fields at the global scope (a server admin only) or for one project (its
    /// owner or a server admin). Each field is checked first; one that changes writes an audit
    /// event with the old and new text. Returns the instructions as they are now.
    pub async fn set_agent_instructions(
        &self,
        person_id: &str,
        is_admin: bool,
        device_id: Option<&str>,
        project_id: Option<&str>,
        update: &InstructionsUpdate,
    ) -> Result<AgentInstructions> {
        if project_id.is_some() && update.chat_instruction.is_some() {
            return Err(StoreError::Validation(
                "the chat instruction is global".into(),
            ));
        }
        let changes: Vec<(usize, String)> = [
            &update.session_instruction,
            &update.stop_nudge,
            &update.chat_instruction,
        ]
        .into_iter()
        .enumerate()
        .filter_map(|(i, text)| text.as_ref().map(|text| (i, text)))
        .map(|(i, text)| {
            validate_instruction(FIELDS[i], text)
                .map(|text| (i, text))
                .map_err(StoreError::Validation)
        })
        .collect::<Result<_>>()?;
        let mut tx = self.pool.begin().await?;
        lock_instructions(&mut tx).await?;
        match project_id {
            None if !is_admin => return Err(StoreError::Forbidden(ADMIN_ONLY_ERROR.into())),
            Some(id) if !lock_project_owner(&mut tx, person_id, is_admin, id).await? => {
                return Err(StoreError::Forbidden(
                    "only the project's owner or a server admin can change its agent instructions"
                        .into(),
                ));
            }
            _ => {}
        }
        for (i, _) in &changes {
            if let Some(seen) = update.versions[*i] {
                let current = version(&mut tx, *i, project_id).await?;
                if seen != current {
                    return Err(StoreError::TextChanged(format!(
                        "{} changed meanwhile: version {current} is current, not {seen}. Nothing was saved.",
                        NAMES[*i]
                    )));
                }
            }
        }
        write(&mut tx, person_id, device_id, project_id, &changes).await?;
        let now = versioned(&mut tx, project_id).await?;
        tx.commit().await?;
        Ok(now)
    }
}
