//! Per-session hook state: delivery flags, repeat hashes and injection counters, never
//! credentials. One JSON file per session under `<config_dir>/hook-state/`, changed
//! only while holding `<file>.lock` (apps/docs/content/technical/hooks/index.md).

use crate::{Config, create_private_dir, write_private};
use cairn_core::id::{now_seconds, sha256_hex};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const TOPICS_MAX: usize = 64;
// A single brief can include more than 64 short titles.
const DELIVERED_TITLES_MAX: usize = 128;
const EDITED_MAX: usize = 64;
const HASHES_MAX: usize = 512;
const STALE: Duration = Duration::from_secs(7 * 86_400);
const LOCK_STALE: Duration = Duration::from_secs(86_400);
const LOCK_WAIT: Duration = Duration::from_secs(1);
const SAVE_CALLS_KEY: &str = "claude-save-calls";
const SAVE_CALLS_MAX: usize = 1_024;
const SAVE_CALL_SECONDS: i64 = 600;
const AUTOMATED_KEY: &str = "claude-automated";
/// Enough that overflow needs more than this many automated sessions in a day on one device.
const AUTOMATED_MAX: usize = 4_096;
const AUTOMATED_SECONDS: i64 = 86_400;

#[derive(Serialize, Deserialize)]
struct SaveCall {
    key: String,
    session_id: String,
    recorded_at: i64,
    /// Another session recorded the same id while this one was live.
    #[serde(default)]
    ambiguous: bool,
    /// An automated session made the call in a `.cairnignore` folder, which the server never saw.
    #[serde(default)]
    ignored: bool,
    /// The session was automated when the pre-tool hook ran. It stays: a session that ends
    /// before the call is delivered, or a retry, is still held.
    #[serde(default)]
    automated: bool,
    /// The server, so one server's overflow does not touch another's.
    #[serde(default)]
    scope: String,
}

/// What the save index says about a Claude save call.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SaveLink {
    Session {
        session: String,
        /// The session was automated when the call was recorded.
        automated: bool,
    },
    /// An automated session saves from an ignored folder: the server cannot hold it.
    IgnoredFolder,
    Unlinked,
}

#[derive(Serialize, Deserialize)]
struct AutomatedMark {
    /// The server, so a lookup finds only its own.
    scope: String,
    key: String,
    /// The newest hook event of the session that was applied, in seconds: when the mark expires.
    seen_at: i64,
    /// The same event in milliseconds, for ordering. An older file has only `seen_at`.
    #[serde(default)]
    at_ms: i64,
    /// `SessionEnd` ran at that time: a tombstone, so a hook that started earlier cannot recreate
    /// the mark. It expires like a mark.
    #[serde(default)]
    ended: bool,
    /// The session's first automated event came in a `.cairnignore` folder, which the server never
    /// saw. It stays until the session ends or the mark expires, whatever folder the session is
    /// in later.
    #[serde(default)]
    ignored: bool,
    /// A Claude Code session. Only these make an unlinked Claude save ambiguous; the marks of
    /// other hosts (Codex, OpenCode, Hermes) serve the ignored-start check and the hold request.
    #[serde(default = "claude_mark")]
    claude: bool,
}

impl AutomatedMark {
    fn at(&self) -> i64 {
        if self.at_ms > 0 {
            self.at_ms
        } else {
            self.seen_at * 1000
        }
    }

    fn live(&self, now: i64) -> bool {
        !self.ended && self.seen_at > now - AUTOMATED_SECONDS
    }
}

fn claude_mark() -> bool {
    true
}

/// A shared index file: a bounded list, and per server until when it may have forgotten a live entry.
#[derive(Serialize, Deserialize)]
struct Index<T> {
    entries: Vec<T>,
    /// A full list dropped a live entry of this server that would have lasted until this time. A
    /// lookup that finds nothing cannot be trusted before then.
    #[serde(default)]
    overflow: BTreeMap<String, i64>,
}

impl<T> Default for Index<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            overflow: BTreeMap::new(),
        }
    }
}

/// An index file as stored: the current shape, or the bare list an earlier build wrote.
#[derive(Deserialize)]
#[serde(untagged)]
enum Stored<T> {
    Index(Index<T>),
    List(Vec<T>),
}

impl<T> Index<T> {
    /// Appends `entry`. When the list is full, a finished entry goes first, else the oldest. A
    /// dropped entry that was still live (`lasts_until`: its server and time) is remembered in
    /// `overflow`.
    fn push_bounded(
        &mut self,
        entry: T,
        max: usize,
        lasts_until: impl Fn(&T) -> Option<(String, i64)>,
    ) {
        while self.entries.len() >= max {
            let at = self
                .entries
                .iter()
                .position(|entry| lasts_until(entry).is_none())
                .unwrap_or(0);
            if let Some((scope, until)) = lasts_until(&self.entries.remove(at)) {
                let slot = self.overflow.entry(scope).or_insert(0);
                *slot = (*slot).max(until);
            }
        }
        self.entries.push(entry);
    }

    /// This server's list dropped a live entry that has not yet expired.
    fn overflowing(&self, scope: &str, now: i64) -> bool {
        self.overflow.get(scope).is_some_and(|until| *until > now)
    }
}

fn mark_lasts_until(mark: &AutomatedMark) -> Option<(String, i64)> {
    (!mark.ended).then(|| (mark.scope.clone(), mark.seen_at + AUTOMATED_SECONDS))
}

/// Another project of the person, from the brief. `id` is empty for a server that sends none.
/// Name recall is new in 0.1.20, so no released state file holds the older pair shape.
#[derive(Clone, Serialize, Deserialize)]
pub struct ProjectRef {
    pub name: String,
    pub about: String,
    #[serde(default)]
    pub id: String,
}

#[derive(Default, Serialize, Deserialize)]
pub struct SessionState {
    /// Meaningful work since the last stored checkpoint.
    pub dirty: bool,
    /// Meaningful work at any point in the session.
    pub worked: bool,
    /// Bumped by every meaningful tool call; a checkpoint clears `dirty` only if unchanged.
    pub generation: u64,
    /// Paths already looked up for topic notes.
    pub topics: Vec<String>,
    pub capture_hashes: Vec<String>,
    /// Topic notes injected so far; the cap is `inject::TOPICS_PER_SESSION`.
    pub topics_injected: u8,
    /// Repo files edited in this session (distinct, at most `EDITED_MAX`), for the Stop reminder.
    #[serde(default)]
    pub edited: Vec<String>,
    /// The first eligible event already delivered the brief. Old files used `grok_brief_shown`.
    #[serde(default, alias = "grok_brief_shown")]
    pub brief_delivered: bool,
    /// Grok drops the compact event's output. The next tool result carries the brief once, so
    /// this flag survives that process's `SessionEnd`.
    #[serde(default)]
    pub restore_after_compact: bool,
    /// The outage fallback line was already shown, so a later success does not repeat it.
    #[serde(default)]
    pub brief_fallback_emitted: bool,
    /// Rendered Antigravity cards held until the next model invocation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_command_recall: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_prompt_recall: Option<String>,
    /// Hermes's Stop ask, held for the next prompt: its Stop hook cannot continue the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_stop_nudge: Option<String>,
    /// Antigravity repeats the same user input across its model invocations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt_recall: Option<String>,
    #[serde(default)]
    pub prompt_budget_spent: bool,
    #[serde(default)]
    pub command_error_recalled: bool,
    /// Edits outside the project root. A count only; the paths are not stored.
    #[serde(default)]
    pub outside_edits: u32,
    /// Hash of the changed-file set last sent on a checkpoint.
    #[serde(default)]
    pub files_sent: Option<String>,
    /// A recognised test command ran, or a `Decision:`-style line was written.
    #[serde(default)]
    pub worked_signal: bool,
    /// The agent saved to Cairn (the `memory_save` tool or `cairn save`).
    #[serde(default)]
    pub saved: bool,
    /// The Stop reminder text the server gave with the brief; the built-in one when none.
    #[serde(default)]
    pub stop_nudge: Option<String>,
    /// The Stop reminder was sent; it is sent once per session.
    #[serde(default)]
    pub nudged: bool,
    /// Topic lookups sent so far; the cap is `inject::TOPIC_LOOKUPS_PER_SESSION`.
    #[serde(default)]
    pub topic_lookups: u8,
    /// Project the brief resolved (the file, or exactly one repository membership).
    #[serde(default)]
    pub project_id: Option<String>,
    /// The no-project hint was injected; it is once per session.
    #[serde(default)]
    pub hinted: bool,
    /// The project rename notice was injected.
    #[serde(default)]
    pub rename_noticed: bool,
    /// Set when `CAIRN_SESSION_ORIGIN=automation`, when the first user prompt is the Orca
    /// worker preamble, or when a Grok event carries `subagentType`. A Claude subagent
    /// payload does not set this. Session end keeps it for this session id; `sweep`
    /// removes the file after seven days.
    #[serde(default)]
    pub automated: bool,
    /// The session has started its conversation. Only its first prompt can set `automated`
    /// from the Orca preamble. A resume or compaction also marks the conversation as started.
    #[serde(default)]
    pub saw_prompt: bool,
    /// SHA-256 of the first prompt of a new session, for hosts that resend that prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_prompt: Option<String>,
    /// The first user correction this session, clipped to 95 bytes. Not set for an automated
    /// or subagent session.
    #[serde(default)]
    pub correction: Option<String>,
    /// Normalised titles from briefs injected this session, most recent last.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivered_titles: Vec<String>,
    /// The person's other projects (name, about, id) from the brief, for name recall.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<ProjectRef>,
    /// Project names already shown by name recall this session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub named: Vec<String>,
    /// The latest Grok prompt. Its project names are checked after the brief stores the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_name_prompt: Option<String>,
}

fn push_capped(list: &mut Vec<String>, value: &str, cap: usize) {
    list.push(value.to_owned());
    if list.len() > cap {
        list.remove(0);
    }
}

impl SessionState {
    pub fn remember_topic(&mut self, path: &str) {
        if !self.topics.iter().any(|seen| seen == path) {
            push_capped(&mut self.topics, path, TOPICS_MAX);
        }
    }

    pub fn remember_edit(&mut self, path: &str) {
        if !self.edited.iter().any(|seen| seen == path) && self.edited.len() < EDITED_MAX {
            self.edited.push(path.to_owned());
        }
    }

    /// Keeps the most recent unique titles. A repeat moves to the end.
    pub fn remember_titles(&mut self, titles: &[String]) {
        for title in titles {
            if title.is_empty() {
                continue;
            }
            if let Some(at) = self.delivered_titles.iter().position(|seen| seen == title) {
                self.delivered_titles.remove(at);
            }
            self.delivered_titles.push(title.clone());
            if self.delivered_titles.len() > DELIVERED_TITLES_MAX {
                self.delivered_titles.remove(0);
            }
        }
    }

    /// `false` when this exact capture was already sent in this session.
    pub fn remember_capture(&mut self, hash: &str) -> bool {
        if self.capture_hashes.iter().any(|seen| seen == hash) {
            return false;
        }
        push_capped(&mut self.capture_hashes, hash, HASHES_MAX);
        true
    }
}

/// sha256(origin, token, agent, session)[..32]: another server, device or agent never shares a file.
pub fn key(origin: &str, token: &str, agent: &str, session_id: &str) -> String {
    sha256_hex(&[origin, token, agent, session_id])[..32].to_owned()
}

pub(crate) fn valid_session_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 512 && !id.contains('\0')
}

/// `<config dir>/hook-state`, where the shared indexes live next to the session files.
fn state_dir(config: &Config) -> Option<PathBuf> {
    Some(config.path()?.parent()?.join("hook-state"))
}

/// Changes one shared JSON list while holding its own lock. The file is replaced atomically,
/// so readers need no lock.
fn edit_index<T: Serialize + DeserializeOwned>(
    dir: &Path,
    name: &str,
    description: &str,
    edit: impl FnOnce(&mut Index<T>),
) -> Result<(), String> {
    let _lock = lock_state(dir, &format!("{name}.lock"), description)?;
    let path = dir.join(format!("{name}.json"));
    let mut entries = read_index(&path)?;
    edit(&mut entries);
    let body = serde_json::to_vec(&entries).map_err(|error| error.to_string())?;
    write_private(&path, &body).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// A missing file is an empty list. A file that cannot be read or parsed is an error, so no
/// caller treats damaged state as empty and no writer replaces it.
fn read_index<T: DeserializeOwned>(path: &Path) -> Result<Index<T>, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match fs::read(path) {
        Ok(body) => match serde_json::from_slice(&body) {
            Ok(Stored::Index(index)) => Ok(index),
            Ok(Stored::List(entries)) => Ok(Index {
                entries,
                overflow: BTreeMap::new(),
            }),
            Err(_) => Err(format!("{name} is malformed")),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Index::default()),
        Err(error) => Err(format!("{name} cannot be read: {error}")),
    }
}

/// Remembers that `session_id` made the Claude save call `tool_use_id`. A live entry from
/// another session makes the id ambiguous: nothing links to it until it expires.
/// `ignored_automated`: an automated session made it from a `.cairnignore` folder. `automated`:
/// the session was automated when the hook ran.
pub(crate) fn record_claude_save(
    config: &Config,
    tool_use_id: &str,
    session_id: &str,
    ignored_automated: bool,
    automated: bool,
    now: i64,
) -> Result<(), String> {
    let Some(dir) = state_dir(config) else {
        return Ok(());
    };
    if !valid_session_id(tool_use_id) || !valid_session_id(session_id) {
        return Ok(());
    }
    let key = key(&config.url, &config.token, "claude-save", tool_use_id);
    let scope = automated_scope(config);
    edit_index(
        &dir,
        SAVE_CALLS_KEY,
        "hook save index",
        |index: &mut Index<SaveCall>| {
            index
                .entries
                .retain(|call| call.recorded_at > now - SAVE_CALL_SECONDS);
            index.overflow.retain(|_, until| *until > now);
            let earlier = index.entries.iter().find(|call| call.key == key);
            // A full index may have dropped a live entry for this id: it cannot be told apart
            // from another session's, so it links to nothing.
            let ambiguous = earlier.map_or(index.overflowing(&scope, now), |call| {
                call.ambiguous || call.session_id != session_id
            });
            let ignored = ignored_automated || earlier.is_some_and(|call| call.ignored);
            let automated = automated || earlier.is_some_and(|call| call.automated);
            index.entries.retain(|call| call.key != key);
            let call = SaveCall {
                key,
                session_id: session_id.to_owned(),
                recorded_at: now,
                ambiguous,
                ignored,
                automated,
                scope,
            };
            index.push_bounded(call, SAVE_CALLS_MAX, |call| {
                Some((call.scope.clone(), call.recorded_at + SAVE_CALL_SECONDS))
            });
        },
    )
}

/// The session that made this call, or why there is none: unknown, expired or ambiguous.
pub(crate) fn claude_save_link(
    config: &Config,
    tool_use_id: &str,
    now: i64,
) -> Result<SaveLink, String> {
    let Some(dir) = state_dir(config).filter(|_| valid_session_id(tool_use_id)) else {
        return Ok(SaveLink::Unlinked);
    };
    let path = dir.join(format!("{SAVE_CALLS_KEY}.json"));
    let key = key(&config.url, &config.token, "claude-save", tool_use_id);
    Ok(read_index::<SaveCall>(&path)?
        .entries
        .into_iter()
        .find(|call| {
            call.key == key
                && !call.ambiguous
                && call.recorded_at > now - SAVE_CALL_SECONDS
                && valid_session_id(&call.session_id)
        })
        .map_or(SaveLink::Unlinked, |call| {
            if call.ignored {
                SaveLink::IgnoredFolder
            } else {
                SaveLink::Session {
                    session: call.session_id,
                    automated: call.automated,
                }
            }
        }))
}

/// A mark is keyed by the server's URL, the host and the session, not by the credential: the mark
/// file sits beside the selected config file, and a token rotation or a restarted MCP process
/// must still find it. Two hosts that reuse a session id do not share a mark. Save bindings stay
/// credential-specific.
fn mark_key(config: &Config, agent: &str, session_id: &str) -> String {
    sha256_hex(&[&config.url, agent, AUTOMATED_KEY, session_id])[..32].to_owned()
}

/// The server: marks and overflow belong to one server URL on this device, not to an account.
fn automated_scope(config: &Config) -> String {
    key(&config.url, "", AUTOMATED_KEY, "")
}

/// Notes a hook event of an automated session of host `agent` at `at_ms` (milliseconds): its
/// hashed key and the time, no session id and no content.
pub(crate) fn mark_automated(
    config: &Config,
    agent: &str,
    session_id: &str,
    ignored: bool,
    at_ms: i64,
) -> Result<(), String> {
    let Some(dir) = state_dir(config) else {
        return Ok(());
    };
    if !valid_session_id(session_id) {
        return Ok(());
    }
    let key = mark_key(config, agent, session_id);
    let scope = automated_scope(config);
    let now = at_ms / 1000;
    edit_index(
        &dir,
        AUTOMATED_KEY,
        "hook automated marks",
        |index: &mut Index<AutomatedMark>| {
            // An event older than what the mark already has is stale; one at the moment of a
            // finished session's end started before it.
            if index.entries.iter().any(|mark| {
                mark.key == key && (mark.at() > at_ms || (mark.ended && mark.at() == at_ms))
            }) {
                return;
            }
            let ignored = ignored
                || index
                    .entries
                    .iter()
                    .any(|mark| mark.key == key && mark.ignored && !mark.ended);
            index
                .entries
                .retain(|mark| mark.key != key && mark.seen_at > now - AUTOMATED_SECONDS);
            index.overflow.retain(|_, until| *until > now);
            let mark = AutomatedMark {
                scope,
                key,
                seen_at: now,
                at_ms,
                ended: false,
                ignored,
                claude: agent == "claude",
            };
            index.push_bounded(mark, AUTOMATED_MAX, mark_lasts_until);
        },
    )
}

/// The session ended at `at_ms`: its mark becomes a tombstone, so a hook that started earlier
/// cannot bring the mark back. A session with no mark yet gets one too, an end barrier for a
/// first hook that is still running; it never displaces a live mark. An event newer than
/// `at_ms` means the session went on, and nothing changes.
pub(crate) fn clear_automated(
    config: &Config,
    agent: &str,
    session_id: &str,
    at_ms: i64,
) -> Result<(), String> {
    let Some(dir) = state_dir(config) else {
        return Ok(());
    };
    let key = mark_key(config, agent, session_id);
    let scope = automated_scope(config);
    edit_index(
        &dir,
        AUTOMATED_KEY,
        "hook automated marks",
        |index: &mut Index<AutomatedMark>| {
            let earlier = index.entries.iter().position(|mark| mark.key == key);
            let (at_ms, claude) = match earlier.map(|at| index.entries.remove(at)) {
                Some(old) if !old.ended && old.at() > at_ms => {
                    index.entries.insert(earlier.unwrap_or(0), old);
                    return;
                }
                Some(old) => (at_ms.max(old.at()), old.claude),
                None => {
                    // No room except by dropping a live mark: the barrier is not worth that.
                    if index.entries.len() >= AUTOMATED_MAX
                        && index.entries.iter().all(|mark| !mark.ended)
                    {
                        return;
                    }
                    (at_ms, agent == "claude")
                }
            };
            let tombstone = AutomatedMark {
                scope,
                key,
                seen_at: at_ms / 1000,
                at_ms,
                ended: true,
                ignored: false,
                claude,
            };
            index.push_bounded(tombstone, AUTOMATED_MAX, mark_lasts_until);
        },
    )
}

/// Some automated Claude session of this server had a hook event in the last day, or this
/// server's list lost a live mark (any session may then be that one).
pub(crate) fn claude_automation_active(config: &Config, now: i64) -> Result<bool, String> {
    let Some(dir) = state_dir(config) else {
        return Ok(false);
    };
    let scope = automated_scope(config);
    let index = read_index::<AutomatedMark>(&dir.join(format!("{AUTOMATED_KEY}.json")))?;
    Ok(index.overflowing(&scope, now)
        || index
            .entries
            .iter()
            .any(|mark| mark.scope == scope && mark.claude && mark.live(now)))
}

/// This server's mark list is full and dropped a live mark that has not yet expired. A session
/// with no mark may then be one whose mark was dropped.
pub(crate) fn marks_overflowed(config: &Config, now: i64) -> Result<bool, String> {
    let Some(dir) = state_dir(config) else {
        return Ok(false);
    };
    let scope = automated_scope(config);
    Ok(
        read_index::<AutomatedMark>(&dir.join(format!("{AUTOMATED_KEY}.json")))?
            .overflowing(&scope, now),
    )
}

/// The live mark of this session of host `agent`: `Some(ignored)`.
fn session_mark(
    config: &Config,
    agent: &str,
    session_id: &str,
    now: i64,
) -> Result<Option<bool>, String> {
    let Some(dir) = state_dir(config) else {
        return Ok(None);
    };
    let key = mark_key(config, agent, session_id);
    Ok(
        read_index::<AutomatedMark>(&dir.join(format!("{AUTOMATED_KEY}.json")))?
            .entries
            .iter()
            .find(|mark| mark.key == key && mark.live(now))
            .map(|mark| mark.ignored),
    )
}

/// This session has a live mark that says it started in an ignored folder.
pub(crate) fn session_ignored(
    config: &Config,
    agent: &str,
    session_id: &str,
    now: i64,
) -> Result<bool, String> {
    Ok(session_mark(config, agent, session_id, now)? == Some(true))
}

/// This session has a live automated mark.
pub(crate) fn session_marked(
    config: &Config,
    agent: &str,
    session_id: &str,
    now: i64,
) -> Result<bool, String> {
    Ok(session_mark(config, agent, session_id, now)?.is_some())
}

/// `CAIRN_SESSION_ORIGIN=automation` marks the whole session. A Claude subagent payload does
/// not: those events use the parent session id.
pub(crate) fn env_automated() -> bool {
    std::env::var("CAIRN_SESSION_ORIGIN").ok().as_deref() == Some("automation")
}

/// This session of host `agent` (`codex`, `opencode`, `hermes`) is automated: its shared mark
/// says so, which a token rotation does not hide, or else its own stored state. A state file
/// that cannot be read is an error, unless the mark already answers.
pub(crate) fn host_session_automated(
    config: &Config,
    agent: &str,
    session_id: &str,
    now: i64,
) -> Result<bool, String> {
    if session_marked(config, agent, session_id, now)? {
        return Ok(true);
    }
    let Some(dir) = state_dir(config) else {
        return Ok(false);
    };
    session_automated(&dir, &key(&config.url, &config.token, agent, session_id))
}

/// A session state file the hook found damaged is kept beside it under this name.
fn damaged_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.json.damaged"))
}

/// Whether the stored state of this session says it is automated. Reads without the lock:
/// writers replace the file atomically. A missing file says no; a file that cannot be read or
/// parsed, or one the hook set aside as damaged, is an error: the answer is not known.
pub(crate) fn session_automated(dir: &Path, key: &str) -> Result<bool, String> {
    let damaged = damaged_path(dir, key);
    if damaged.exists() {
        return Err(format!(
            "{} is damaged",
            damaged.file_name().unwrap_or_default().to_string_lossy()
        ));
    }
    let path = dir.join(format!("{key}.json"));
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match fs::read(&path) {
        Ok(body) => serde_json::from_slice::<SessionState>(&body)
            .map(|state| state.automated)
            .map_err(|_| format!("{name} is malformed")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("{name} cannot be read: {error}")),
    }
}

fn lock_state(dir: &Path, filename: &str, description: &str) -> Result<File, String> {
    create_private_dir(dir).map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    let path = dir.join(filename);
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let lock = options
        .open(&path)
        .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    let started = std::time::Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return Err(format!("{description} is busy")),
        }
    }
}

/// One session's first-brief attempt. The file ends in `.lock`, so `sweep` drops it once it is a
/// day old and its own state file is gone. The session state stays `<key>.json`.
pub struct BriefLock {
    _lock: File,
}

impl BriefLock {
    /// Waits up to a second. The process exit drops the file, which releases the lock.
    pub fn acquire(dir: &Path, key: &str) -> Result<Self, String> {
        let lock = lock_state(dir, &format!("{key}.brief.lock"), "hook brief")?;
        Ok(Self { _lock: lock })
    }
}

/// The state of one session, locked until dropped.
pub struct Locked {
    path: PathBuf,
    /// The state as read, to skip writing a visit that changed nothing.
    original: Vec<u8>,
    _lock: File,
    pub state: SessionState,
}

impl Locked {
    /// Waits up to a second for the lock. A file that cannot be read or parsed is moved aside to
    /// `<key>.json.damaged`, never overwritten, and the session starts over empty: hook events
    /// keep working, and `session_automated` reports the damage until the copy is removed.
    pub fn open(dir: &Path, key: &str) -> Result<Self, String> {
        let lock = lock_state(dir, &format!("{key}.lock"), "hook state")?;
        let path = dir.join(format!("{key}.json"));
        let state = match fs::read(&path) {
            Ok(body) => serde_json::from_slice(&body).or_else(|_| set_aside(dir, key, &path))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => SessionState::default(),
            Err(_) => set_aside(dir, key, &path)?,
        };
        let original = serde_json::to_vec(&state).unwrap_or_default();
        Ok(Self {
            path,
            original,
            _lock: lock,
            state,
        })
    }

    /// Writes the state unless it is what was read.
    pub fn save(&self) -> Result<(), String> {
        let body = serde_json::to_vec(&self.state).map_err(|error| error.to_string())?;
        if body == self.original {
            return Ok(());
        }
        write_private(&self.path, &body)
            .map_err(|error| format!("cannot write {}: {error}", self.path.display()))
    }

    /// When there is no state to retain, the lock file stays (another process may be waiting on it);
    /// `sweep` removes it later.
    pub fn delete(self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Keeps a damaged state file under its `.damaged` name and starts the session empty.
fn set_aside(dir: &Path, key: &str, path: &Path) -> Result<SessionState, String> {
    fs::rename(path, damaged_path(dir, key))
        .map_err(|error| format!("cannot set aside the damaged {}: {error}", path.display()))?;
    Ok(SessionState::default())
}

fn age(path: &Path) -> Option<Duration> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    SystemTime::now().duration_since(modified).ok()
}

/// Removes the files of sessions that never ended: a state file untouched for seven days, and
/// with it its lock; a lock whose state is gone only once it is a day old (a session that just
/// started has a lock and no state yet, and an active old session keeps its lock because its
/// state file is fresh).
pub fn sweep(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // The shared indexes have fixed names; their locks must not be unlinked under a writer.
        if path
            .file_stem()
            .is_some_and(|stem| stem == SAVE_CALLS_KEY || stem == AUTOMATED_KEY)
        {
            continue;
        }
        let is_lock = path.extension().is_some_and(|ext| ext == "lock");
        let state = path.with_extension("json");
        let remove = if is_lock {
            match age(&state) {
                Some(state_age) => state_age > STALE,
                None => age(&path).is_some_and(|lock_age| lock_age > LOCK_STALE),
            }
        } else {
            age(&path).is_some_and(|state_age| state_age > STALE)
        };
        if remove {
            let _ = fs::remove_file(&path);
        }
    }
    let now = now_seconds();
    prune_index(dir, SAVE_CALLS_KEY, |call: &SaveCall| {
        call.recorded_at > now - SAVE_CALL_SECONDS
    });
    prune_index(dir, AUTOMATED_KEY, |mark: &AutomatedMark| {
        mark.seen_at > now - AUTOMATED_SECONDS
    });
}

/// Drops expired entries from a shared index under its own lock. A busy lock is left for the
/// next sweep.
fn prune_index<T: Serialize + DeserializeOwned>(dir: &Path, name: &str, keep: impl Fn(&T) -> bool) {
    if dir.join(format!("{name}.json")).exists() {
        let _ = edit_index(dir, name, "hook index", |index: &mut Index<T>| {
            index.entries.retain(&keep);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("cairn-hook-state-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn lists_are_fifo_capped_and_repeats_are_refused() {
        let mut state = SessionState::default();
        for index in 0..HASHES_MAX + 3 {
            assert!(state.remember_capture(&index.to_string()));
        }
        assert_eq!(state.capture_hashes.len(), HASHES_MAX);
        assert!(state.remember_capture("0"), "the oldest was evicted");
        assert!(!state.remember_capture("5"));
        for index in 0..TOPICS_MAX + 2 {
            state.remember_topic(&format!("f{index}"));
        }
        state.remember_topic("f10");
        assert_eq!(state.topics.len(), TOPICS_MAX);
        assert_eq!(state.topics[0], "f2");
    }

    #[test]
    fn state_round_trips_privately_and_the_lock_excludes_a_second_holder() {
        let dir = dir("lock");
        let mut first = Locked::open(&dir, "k").unwrap();
        first.state.generation = 7;
        first.save().unwrap();
        let second = File::open(dir.join("k.lock")).unwrap();
        assert!(matches!(second.try_lock(), Err(TryLockError::WouldBlock)));
        drop(second);
        drop(first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode =
                |name: &str| fs::metadata(dir.join(name)).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode("k.json"), mode("k.lock")), (0o600, 0o600));
        }
        let again = Locked::open(&dir, "k").unwrap();
        assert_eq!(again.state.generation, 7);
        again.delete();
        assert!(!dir.join("k.json").exists());
        assert!(
            dir.join("k.lock").exists(),
            "the lock file stays: another process may wait on it"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_grok_brief_shown_loads_as_brief_delivered() {
        let current = SessionState {
            brief_delivered: true,
            ..SessionState::default()
        };
        let old_text = serde_json::to_string(&current)
            .unwrap()
            .replace("brief_delivered", "grok_brief_shown");
        let old: SessionState = serde_json::from_str(&old_text).unwrap();
        assert!(old.brief_delivered);
        assert!(!old.brief_fallback_emitted);
        let written = serde_json::to_string(&old).unwrap();
        assert!(written.contains("brief_delivered") && !written.contains("grok_brief_shown"));
    }

    #[test]
    fn unchanged_state_is_not_rewritten() {
        let dir = dir("unchanged");
        Locked::open(&dir, "k").unwrap().save().unwrap();
        assert!(
            !dir.join("k.json").exists(),
            "a read-only visit writes nothing"
        );
        let mut locked = Locked::open(&dir, "k").unwrap();
        locked.state.generation = 1;
        locked.save().unwrap();
        assert!(dir.join("k.json").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_keeps_what_an_active_session_still_uses() {
        let dir = dir("sweep");
        fs::create_dir_all(&dir).unwrap();
        let age = |name: &str, days: u64| {
            let file = File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.join(name))
                .unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(days * 86_400))
                .unwrap();
        };
        // An active session older than seven days is told apart by its fresh state file.
        age("live.json", 0);
        age("live.lock", 30);
        // A finished session leaves an old lock and no state; a forgotten one leaves both old.
        age("done.lock", 2);
        age("lost.json", 30);
        age("lost.lock", 30);
        // A lock whose state is gone but which was just created is a session being started.
        age("new.lock", 0);
        // `{key}.brief.lock` has no `{key}.brief.json`, so sweep ages the lock file itself.
        age("live.brief.lock", 30);
        age("done.brief.lock", 2);
        age("new.brief.lock", 0);
        sweep(&dir);
        let left = |name: &str| dir.join(name).exists();
        assert!(left("live.json") && left("live.lock"));
        assert!(
            !left("live.brief.lock"),
            "an old brief lock with no state file is removed"
        );
        assert!(!left("done.lock") && !left("done.brief.lock"));
        assert!(!left("lost.json") && !left("lost.lock"));
        assert!(left("new.lock") && left("new.brief.lock"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_state_without_delivered_titles_loads_empty() {
        let mut value = serde_json::to_value(SessionState {
            delivered_titles: vec!["never refuse".to_owned()],
            generation: 3,
            ..SessionState::default()
        })
        .unwrap();
        value.as_object_mut().unwrap().remove("delivered_titles");
        let old: SessionState = serde_json::from_value(value).unwrap();
        assert!(old.delivered_titles.is_empty());
        assert_eq!(old.generation, 3);
    }

    #[test]
    fn delivered_titles_keep_the_most_recent_titles() {
        let mut state = SessionState::default();
        let titles: Vec<_> = (0..DELIVERED_TITLES_MAX + 6)
            .map(|index| format!("title {index}"))
            .collect();
        state.remember_titles(&titles);
        assert_eq!(state.delivered_titles, titles[6..]);
        state.remember_titles(&["title 6".to_owned()]);
        assert_eq!(state.delivered_titles.len(), DELIVERED_TITLES_MAX);
        assert_eq!(state.delivered_titles.last().unwrap(), "title 6");
        assert!(
            !state.delivered_titles[..DELIVERED_TITLES_MAX - 1].contains(&"title 6".to_owned())
        );
    }

    fn config_in(dir: &Path, token: &str) -> Config {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join("config.json");
        Config::new("https://cairn.test", token)
            .unwrap()
            .save(&path)
            .unwrap();
        Config::load_from(&path).unwrap()
    }

    #[test]
    fn a_tool_use_id_from_two_sessions_is_ambiguous_but_a_retry_is_not() {
        let dir = dir("ambiguous");
        let config = config_in(&dir, "token");
        let now = 1_000_000;
        let session = |id: &str| SaveLink::Session {
            session: id.to_owned(),
            automated: false,
        };
        record_claude_save(&config, "toolu_1", "worker", false, false, now).unwrap();
        record_claude_save(&config, "toolu_2", "normal", false, false, now).unwrap();
        // The same session retrying the same call stays linked.
        record_claude_save(&config, "toolu_1", "worker", false, false, now + 1).unwrap();
        assert_eq!(
            claude_save_link(&config, "toolu_1", now + 2).unwrap(),
            session("worker")
        );
        // An entry is valid until exactly its ten minutes are over.
        record_claude_save(&config, "toolu_edge", "worker", false, false, now).unwrap();
        assert_eq!(
            claude_save_link(&config, "toolu_edge", now + SAVE_CALL_SECONDS - 1).unwrap(),
            session("worker")
        );
        assert_eq!(
            claude_save_link(&config, "toolu_edge", now + SAVE_CALL_SECONDS).unwrap(),
            SaveLink::Unlinked
        );
        // Another session using a live id makes it ambiguous, whichever call comes first.
        record_claude_save(&config, "toolu_1", "normal", false, false, now + 3).unwrap();
        record_claude_save(&config, "toolu_1", "worker", false, false, now + 4).unwrap();
        assert_eq!(
            claude_save_link(&config, "toolu_1", now + 5).unwrap(),
            SaveLink::Unlinked
        );
        assert_eq!(
            claude_save_link(&config, "toolu_2", now + 5).unwrap(),
            session("normal")
        );
        // Once the old entry has expired the id is free to be used again.
        let later = now + 4 + SAVE_CALL_SECONDS;
        record_claude_save(&config, "toolu_1", "normal", false, false, later).unwrap();
        assert_eq!(
            claude_save_link(&config, "toolu_1", later).unwrap(),
            session("normal")
        );
        // An automated session in an ignored folder cannot be held by the server.
        record_claude_save(&config, "toolu_ign", "worker", true, false, now).unwrap();
        assert_eq!(
            claude_save_link(&config, "toolu_ign", now).unwrap(),
            SaveLink::IgnoredFolder
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_automated_mark_lasts_a_day_from_its_last_event_and_ends_with_its_session() {
        let dir = dir("marks");
        let config = config_in(&dir, "token");
        let other_token = config_in(&dir.join("other"), "other-token");
        let other_server = {
            let path = dir.join("server.json");
            Config::new("https://another.test", "token")
                .unwrap()
                .save(&path)
                .unwrap();
            Config::load_from(&path).unwrap()
        };
        let now = 5_000_000;
        assert!(!claude_automation_active(&config, now).unwrap());
        mark_automated(&config, "claude", "worker", false, (now) * 1000).unwrap();
        assert!(claude_automation_active(&config, now).unwrap());
        assert!(session_marked(&config, "claude", "worker", now).unwrap());
        assert!(!session_marked(&config, "claude", "someone", now).unwrap());
        // Another credential or server has no mark.
        assert!(!claude_automation_active(&other_server, now).unwrap());
        assert!(!claude_automation_active(&other_token, now).unwrap());
        // A later event refreshes it; the day counts from there.
        mark_automated(&config, "claude", "worker", false, (now + 100) * 1000).unwrap();
        assert!(claude_automation_active(&config, now + 100 + AUTOMATED_SECONDS - 1).unwrap());
        assert!(!claude_automation_active(&config, now + 100 + AUTOMATED_SECONDS).unwrap());
        // SessionEnd clears only that session.
        mark_automated(&config, "claude", "second", false, (now + 200) * 1000).unwrap();
        clear_automated(&config, "claude", "worker", (now + 200) * 1000).unwrap();
        assert!(claude_automation_active(&config, now + 201).unwrap());
        clear_automated(&config, "claude", "second", (now + 200) * 1000).unwrap();
        assert!(!claude_automation_active(&config, now + 201).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Appends `count` live marks of this server's, as if that many sessions had run.
    fn append_marks(config: &Config, count: usize, now: i64) {
        let dir = state_dir(config).unwrap();
        let scope = automated_scope(config);
        edit_index(
            &dir,
            AUTOMATED_KEY,
            "test",
            |index: &mut Index<AutomatedMark>| {
                for at in 0..count {
                    index.entries.push(AutomatedMark {
                        scope: scope.clone(),
                        key: format!("seed-{now}-{at}"),
                        seen_at: now,
                        at_ms: now * 1000,
                        ended: false,
                        ignored: false,
                        claude: true,
                    });
                }
            },
        )
        .unwrap();
    }

    #[test]
    fn the_indexes_are_bounded_and_prune_expired_entries() {
        let dir = dir("bounds");
        let config = config_in(&dir, "token");
        let now = 9_000_000;
        append_marks(&config, AUTOMATED_MAX, now);
        mark_automated(&config, "claude", "extra", false, now * 1000).unwrap();
        for index in 0..SAVE_CALLS_MAX + 5 {
            record_claude_save(&config, &format!("t{index}"), "s", false, false, now).unwrap();
        }
        let state = dir.join("hook-state");
        let count = |name: &str| {
            let body = fs::read(state.join(name)).unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()["entries"]
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(count("claude-automated.json"), AUTOMATED_MAX);
        assert_eq!(count("claude-save-calls.json"), SAVE_CALLS_MAX);
        // An expired entry is dropped by the next write.
        mark_automated(
            &config,
            "claude",
            "fresh",
            false,
            (now + AUTOMATED_SECONDS) * 1000,
        )
        .unwrap();
        assert_eq!(count("claude-automated.json"), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_keeps_the_index_locks_and_prunes_their_json_under_the_lock() {
        let dir = dir("index-locks");
        let config = config_in(&dir, "token");
        let state = dir.join("hook-state");
        let now = now_seconds();
        record_claude_save(
            &config,
            "old",
            "s",
            false,
            false,
            now - 2 * SAVE_CALL_SECONDS,
        )
        .unwrap();
        mark_automated(
            &config,
            "claude",
            "old",
            false,
            (now - 2 * AUTOMATED_SECONDS) * 1000,
        )
        .unwrap();
        mark_automated(&config, "claude", "live", false, (now) * 1000).unwrap();
        let old = SystemTime::now() - Duration::from_secs(30 * 86_400);
        for name in [
            "claude-save-calls.lock",
            "claude-save-calls.json",
            "claude-automated.lock",
            "claude-automated.json",
        ] {
            File::options()
                .write(true)
                .open(state.join(name))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        // A writer holds the save-index lock while the sweep runs.
        let held = lock_state(&state, "claude-save-calls.lock", "hook save index").unwrap();
        sweep(&state);
        for name in ["claude-save-calls.lock", "claude-automated.lock"] {
            assert!(state.join(name).exists(), "{name} was removed");
        }
        // The same file is still locked, so a second writer cannot enter.
        let second = File::open(state.join("claude-save-calls.lock")).unwrap();
        assert!(matches!(second.try_lock(), Err(TryLockError::WouldBlock)));
        drop((second, held));
        sweep(&state);
        assert!(state.join("claude-save-calls.lock").exists());
        assert!(claude_automation_active(&config, now).unwrap());
        assert!(!claude_automation_active(&config, now + AUTOMATED_SECONDS).unwrap());
        let json = |name: &str| {
            let body = fs::read(state.join(name)).unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()["entries"]
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(
            json("claude-save-calls.json"),
            0,
            "expired calls are pruned"
        );
        assert_eq!(json("claude-automated.json"), 1, "only the live mark stays");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_index_is_an_error_that_leaves_the_file_alone_and_a_missing_one_is_empty() {
        let dir = dir("damaged");
        let config = config_in(&dir, "token");
        let state = dir.join("hook-state");
        let now = 2_000_000;
        // Absent: empty, and the first write creates it.
        assert!(!claude_automation_active(&config, now).unwrap());
        assert_eq!(
            claude_save_link(&config, "toolu_1", now).unwrap(),
            SaveLink::Unlinked
        );
        mark_automated(&config, "claude", "worker", false, (now) * 1000).unwrap();
        record_claude_save(&config, "toolu_1", "worker", false, false, now).unwrap();
        // Each result is whether that call failed, for the marks index and the save index.
        let failures = || {
            [
                claude_automation_active(&config, now).is_err(),
                session_marked(&config, "claude", "worker", now).is_err(),
                mark_automated(&config, "claude", "other", false, (now) * 1000).is_err(),
                clear_automated(&config, "claude", "worker", (now) * 1000).is_err(),
                claude_save_link(&config, "toolu_1", now).is_err(),
                record_claude_save(&config, "toolu_2", "worker", false, false, now).is_err(),
            ]
        };
        for (name, expected) in [
            (
                "claude-automated.json",
                [true, true, true, true, false, false],
            ),
            (
                "claude-save-calls.json",
                [false, false, false, false, true, true],
            ),
        ] {
            let path = state.join(name);
            let good = fs::read(&path).unwrap();
            // Malformed: its readers and writers fail, and the bytes stay, sweep included.
            fs::write(&path, b"{not json").unwrap();
            assert_eq!(failures(), expected, "{name} malformed");
            sweep(&state);
            assert_eq!(
                fs::read(&path).unwrap(),
                b"{not json",
                "{name} was rewritten"
            );
            // Unreadable: a directory where the file should be.
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
            assert_eq!(failures(), expected, "{name} unreadable");
            fs::remove_dir(&path).unwrap();
            fs::write(&path, good).unwrap();
        }
        assert_eq!(failures(), [false; 6]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_end_leaves_a_tombstone_and_events_keep_their_order() {
        let dir = dir("tombstone");
        let config = config_in(&dir, "token");
        let now = 3_000_000;
        // Event times are milliseconds; the second is `ms / 1000`.
        let at = |seconds: i64, ms: i64| seconds * 1000 + ms;
        let marked = |seconds: i64| session_marked(&config, "claude", "worker", seconds).unwrap();
        let mark = |when: i64| mark_automated(&config, "claude", "worker", false, when).unwrap();
        mark(at(now, 0));
        // The SessionEnd hook runs; a refresh that started before it only now takes the lock.
        clear_automated(&config, "claude", "worker", at(now + 10, 0)).unwrap();
        mark(at(now + 5, 0));
        assert!(!marked(now + 11), "a late refresh brought the mark back");
        // One that started at the same moment as the end is not later than it.
        mark(at(now + 10, 0));
        assert!(!marked(now + 11));
        // A tombstone is not a live session.
        assert!(!claude_automation_active(&config, now + 11).unwrap());
        // A resume in the same second as the end, but after it, is a live session.
        mark(at(now + 10, 400));
        assert!(marked(now + 11), "a same-second resume stayed ended");
        clear_automated(&config, "claude", "worker", at(now + 12, 0)).unwrap();
        assert!(!marked(now + 13));
        mark(at(now + 20, 0));
        assert!(marked(now + 21));
        // A refresh that started earlier never lowers the newest time, and an end that started
        // before a newer event does not end the session.
        mark(at(now + 15, 0));
        clear_automated(&config, "claude", "worker", at(now + 18, 0)).unwrap();
        assert!(marked(now + 21), "an older end ended a newer session");
        assert!(marked(now + 20 + AUTOMATED_SECONDS - 1));
        assert!(!marked(now + 20 + AUTOMATED_SECONDS));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_end_barrier_stops_a_first_hook_that_was_still_running() {
        let dir = dir("barrier");
        let config = config_in(&dir, "token");
        let now = 3_100_000;
        // The first automated hook started at `now` and stalled; the session ended meanwhile.
        clear_automated(&config, "claude", "worker", (now + 5) * 1000).unwrap();
        mark_automated(&config, "claude", "worker", false, now * 1000).unwrap();
        assert!(!session_marked(&config, "claude", "worker", now + 6).unwrap());
        assert!(!claude_automation_active(&config, now + 6).unwrap());
        // The same session id used again afterwards is live.
        mark_automated(&config, "claude", "worker", false, (now + 7) * 1000).unwrap();
        assert!(session_marked(&config, "claude", "worker", now + 8).unwrap());
        // A barrier never displaces a live mark of a full list.
        let full = config_in(&dir.join("full"), "token");
        append_marks(&full, AUTOMATED_MAX, now);
        clear_automated(&full, "claude", "nobody", (now + 1) * 1000).unwrap();
        assert!(!marks_overflowed(&full, now + 2).unwrap());
        // An index written before milliseconds were kept still reads and still orders.
        let old = config_in(&dir.join("old"), "token");
        let scope = automated_scope(&old);
        let key = mark_key(&old, "claude", "legacy");
        let state = state_dir(&old).unwrap();
        fs::create_dir_all(&state).unwrap();
        let legacy = serde_json::json!({"entries": [
            {"scope": scope, "key": key, "seen_at": now, "ended": true}]});
        fs::write(state.join("claude-automated.json"), legacy.to_string()).unwrap();
        mark_automated(&old, "claude", "legacy", false, now * 1000 + 300).unwrap();
        assert!(session_marked(&old, "claude", "legacy", now + 1).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mark_belongs_to_one_host() {
        let dir = dir("host-key");
        let config = config_in(&dir, "token");
        let now = 3_200_000;
        mark_automated(&config, "codex", "same-id", true, now * 1000).unwrap();
        assert!(session_marked(&config, "codex", "same-id", now).unwrap());
        assert!(session_ignored(&config, "codex", "same-id", now).unwrap());
        assert!(!session_marked(&config, "claude", "same-id", now).unwrap());
        assert!(!session_ignored(&config, "opencode", "same-id", now).unwrap());
        // A Codex mark is no Claude session: an unlinked Claude save stays unaffected.
        assert!(!claude_automation_active(&config, now).unwrap());
        // Ending the Claude session of that id does not end the Codex one.
        clear_automated(&config, "claude", "same-id", (now + 1) * 1000).unwrap();
        assert!(session_marked(&config, "codex", "same-id", now + 2).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_automated_bit_of_a_save_call_stays_with_it() {
        let dir = dir("sticky");
        let config = config_in(&dir, "token");
        let now = 3_300_000;
        record_claude_save(&config, "toolu_1", "worker", false, true, now).unwrap();
        // A repeat that no longer sees the evidence keeps the bit.
        record_claude_save(&config, "toolu_1", "worker", false, false, now + 1).unwrap();
        assert_eq!(
            claude_save_link(&config, "toolu_1", now + 2).unwrap(),
            SaveLink::Session {
                session: "worker".to_owned(),
                automated: true
            }
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_session_state_is_set_aside_and_reported() {
        let dir = dir("set-aside");
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(session_automated(&dir, "k"), Ok(false));
        let mut first = Locked::open(&dir, "k").unwrap();
        first.state.automated = true;
        first.save().unwrap();
        drop(first);
        assert_eq!(session_automated(&dir, "k"), Ok(true));
        for damage in ["malformed", "unreadable"] {
            let path = dir.join("k.json");
            let kept = dir.join("k.json.damaged");
            if damage == "malformed" {
                fs::write(&path, b"{not json").unwrap();
            } else {
                fs::remove_file(&path).unwrap();
                fs::create_dir(&path).unwrap();
            }
            assert!(session_automated(&dir, "k").is_err(), "{damage}");
            // The hook opens it: it starts empty and the damaged copy is kept.
            let mut open = Locked::open(&dir, "k").unwrap();
            assert!(!open.state.automated, "{damage}");
            open.state.generation = 1;
            open.save().unwrap();
            drop(open);
            if damage == "malformed" {
                assert_eq!(fs::read(&kept).unwrap(), b"{not json");
            } else {
                assert!(kept.is_dir(), "{damage}");
            }
            // The fresh state is readable, yet the damage is still reported until the copy goes.
            assert!(session_automated(&dir, "k").is_err(), "{damage}");
            if kept.is_dir() {
                fs::remove_dir(&kept).unwrap();
            } else {
                fs::remove_file(&kept).unwrap();
            }
            assert_eq!(session_automated(&dir, "k"), Ok(false), "{damage}");
        }
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn a_full_list_keeps_an_overflow_indicator_until_the_dropped_entries_expire() {
        let dir = dir("overflow");
        let config = config_in(&dir, "token");
        let now = 4_000_000;
        assert!(!marks_overflowed(&config, now).unwrap());
        mark_automated(&config, "claude", "first", false, now * 1000).unwrap();
        append_marks(&config, AUTOMATED_MAX - 1, now + 1);
        mark_automated(&config, "claude", "next", false, (now + 1) * 1000).unwrap();
        // "first" was dropped to make room, but a session may still be that one.
        assert!(!session_marked(&config, "claude", "first", now + 2).unwrap());
        assert!(marks_overflowed(&config, now + 2).unwrap());
        assert!(claude_automation_active(&config, now + 2).unwrap());
        assert!(marks_overflowed(&config, now + AUTOMATED_SECONDS - 1).unwrap());
        assert!(!marks_overflowed(&config, now + AUTOMATED_SECONDS).unwrap());
        // Finished sessions go first and leave no indicator.
        let calm = config_in(&dir.join("calm"), "token");
        append_marks(&calm, AUTOMATED_MAX - 1, now);
        mark_automated(&calm, "claude", "s3", false, now * 1000).unwrap();
        clear_automated(&calm, "claude", "s3", (now + 1) * 1000).unwrap();
        mark_automated(&calm, "claude", "extra", false, (now + 2) * 1000).unwrap();
        assert!(!marks_overflowed(&calm, now + 3).unwrap());
        assert!(session_marked(&calm, "claude", "extra", now + 3).unwrap());
        // The save index: a duplicate of a dropped id is ambiguous, not linked.
        for index in 0..SAVE_CALLS_MAX {
            record_claude_save(&config, &format!("t{index}"), "worker", false, false, now).unwrap();
        }
        record_claude_save(&config, "toolu_dup", "normal", false, false, now + 1).unwrap();
        record_claude_save(&config, "t0", "normal", false, false, now + 2).unwrap();
        assert_eq!(
            claude_save_link(&config, "t0", now + 3).unwrap(),
            SaveLink::Unlinked,
            "t0 was dropped and another session recorded it"
        );
        assert_eq!(
            claude_save_link(&config, "t5", now + 3).unwrap(),
            SaveLink::Session {
                session: "worker".to_owned(),
                automated: false
            }
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_servers_overflow_does_not_touch_another_server_in_the_same_folder() {
        let dir = dir("overflow-scope");
        let config = config_in(&dir, "token");
        // Both configs share one hook-state folder only when they sit in one config folder.
        let other = {
            let path = dir.join("other.json");
            Config::new("https://another.test", "token")
                .unwrap()
                .save(&path)
                .unwrap();
            Config::load_from(&path).unwrap()
        };
        let now = 4_500_000;
        mark_automated(&config, "claude", "first", false, now * 1000).unwrap();
        append_marks(&config, AUTOMATED_MAX - 1, now + 1);
        mark_automated(&config, "claude", "next", false, (now + 1) * 1000).unwrap();
        assert!(marks_overflowed(&config, now + 2).unwrap());
        assert!(!marks_overflowed(&other, now + 2).unwrap());
        assert!(!claude_automation_active(&other, now + 2).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_ignored_start_stays_through_refreshes_until_the_session_ends_or_the_mark_expires() {
        let dir = dir("ignored-bit");
        let config = config_in(&dir, "token");
        let now = 6_000_000;
        let ignored = |at: i64| session_ignored(&config, "claude", "worker", at).unwrap();
        mark_automated(&config, "claude", "worker", true, (now) * 1000).unwrap();
        mark_automated(&config, "claude", "plain", false, (now) * 1000).unwrap();
        assert!(ignored(now) && !session_ignored(&config, "claude", "plain", now).unwrap());
        // A refresh from a normal folder keeps it.
        mark_automated(&config, "claude", "worker", false, (now + 100) * 1000).unwrap();
        assert!(ignored(now + 101));
        assert!(ignored(now + 100 + AUTOMATED_SECONDS - 1));
        assert!(!ignored(now + 100 + AUTOMATED_SECONDS));
        // SessionEnd ends it; a resumed session starts without it.
        clear_automated(&config, "claude", "worker", (now + 200) * 1000).unwrap();
        assert!(!ignored(now + 201));
        mark_automated(&config, "claude", "worker", false, (now + 300) * 1000).unwrap();
        assert!(!ignored(now + 301));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mark_is_found_after_a_token_rotation_but_a_binding_is_not_moved() {
        let dir = dir("rotation");
        let before = config_in(&dir, "old-token");
        let now = 7_000_000;
        mark_automated(&before, "claude", "worker", true, (now) * 1000).unwrap();
        record_claude_save(&before, "toolu_1", "worker", false, false, now).unwrap();
        let after = config_in(&dir, "new-token");
        assert!(claude_automation_active(&after, now).unwrap());
        assert!(session_marked(&after, "claude", "worker", now).unwrap());
        assert!(session_ignored(&after, "claude", "worker", now).unwrap());
        assert_eq!(
            claude_save_link(&after, "toolu_1", now).unwrap(),
            SaveLink::Unlinked
        );
        // The session ends under the new credential: the old one sees it too.
        clear_automated(&after, "claude", "worker", (now + 1) * 1000).unwrap();
        assert!(!claude_automation_active(&before, now + 2).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }
}
