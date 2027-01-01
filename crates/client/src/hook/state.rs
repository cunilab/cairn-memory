//! Per-session hook state: delivery flags, repeat hashes and injection counters, never
//! credentials. One JSON file per session under `<config_dir>/hook-state/`, changed
//! only while holding `<file>.lock` (apps/docs/content/v{version}/technical/hooks/index.md).

use crate::{Config, create_private_dir, write_private};
use cairn_core::id::{new_id, sha256_hex};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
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
/// A Claude Code worker with no event for this long no longer counts as running: its session
/// presumed ended. The wall clock gives an estimate of its age.
const LIVE: Duration = Duration::from_secs(86_400);
/// A first-prompt marker is one empty file per session; only a very old one is dropped.
const PROMPT_MARKER: Duration = Duration::from_secs(30 * 86_400);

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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub account_closed_warned: bool,
    /// What 0.2.0 has told this session.
    #[serde(default, skip_serializing_if = "crate::v2::session::Session::is_new")]
    pub v2: crate::v2::session::Session,
    /// Meaningful work since the last stored checkpoint.
    #[serde(default)]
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
    /// A first brief was asked for. The server may have recorded its cards as shown even though
    /// the session never saw them, so the next ask is compact: that path repeats shown cards.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub brief_requested: bool,
    #[serde(default)]
    pub new_rules_supported: bool,
    /// When this session last asked for new rules, in seconds: tool events ask once a minute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_rules_asked_at: Option<i64>,
    /// The brief offered confirmed rule cards. A session begun before them learns it from discover.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rule_cards: bool,
    /// This session used the confirmed route: it never asks the old one again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cards_confirmed: bool,
    /// When the confirmed route was found missing, in seconds: a later offer starts it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cards_gone_at: Option<i64>,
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
    /// The last run was ended and nothing was captured since, so another end names no work.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended: bool,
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

    /// Compaction took the earlier cards out of the agent's context, so each may be asked for again.
    pub fn cards_left_context(&mut self) {
        self.prompt_budget_spent = false;
        self.last_prompt_recall = None;
        self.topics.clear();
        self.topics_injected = 0;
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
        self.ended = false;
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

/// `<config dir>/hook-state`, where the worker record lives next to the session files.
fn state_dir(config: &Config) -> Option<PathBuf> {
    Some(config.path()?.parent()?.join("hook-state"))
}

/// What the hooks of this session know. None without hooks, or when they haven't run yet.
pub(crate) fn of(config: &Config, agent: &str, session_id: &str) -> Option<SessionState> {
    let body = fs::read(beside(config, agent, session_id, "json")?).ok()?;
    serde_json::from_slice(&body).ok()
}

/// A file of this session, next to its state. `sweep` removes it like that one.
pub(crate) fn beside(
    config: &Config,
    agent: &str,
    session_id: &str,
    ends: &str,
) -> Option<PathBuf> {
    let key = key(&config.url, &config.token, agent, session_id);
    Some(state_dir(config)?.join(format!("{key}.{ends}")))
}

/// Opens `path` private (mode 0600), creating its folder (0700) when it is missing.
pub(crate) fn private_open(path: &Path, options: &mut OpenOptions) -> std::io::Result<File> {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    match options.open(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            create_private_dir(path.parent().unwrap_or(Path::new(".")))?;
            options.open(path)
        }
        other => other,
    }
}

/// Probes the same directory as the worker facts using a fresh private file.
pub(crate) fn probe_worker(config: &Config) -> Result<PathBuf, String> {
    let dir = state_dir(config)
        .ok_or("the selected config has no hook-state directory")?
        .join("worker");
    let path = dir.join(new_id(".doctor"));
    let io = |error| format!("{}: {error}", dir.display());
    let mut file =
        private_open(&path, OpenOptions::new().write(true).create_new(true)).map_err(io)?;
    let written = file.write_all(b"1").and_then(|()| file.sync_all());
    drop(file);
    written.and(fs::remove_file(&path)).map_err(io)?;
    Ok(dir)
}

/// Creates an empty private file. `None` when it was there already: facts are only added.
fn create_new(path: &Path) -> std::io::Result<Option<File>> {
    match private_open(path, OpenOptions::new().write(true).create_new(true)) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
        other => other.map(Some),
    }
}

fn io_error(path: &Path, action: &str, error: std::io::Error) -> String {
    format!(
        "{} cannot be {action}: {error}",
        path.file_name().unwrap_or_default().to_string_lossy()
    )
}

/// `worker/<K>.auto` and `worker/<K>.ignored` are empty files, added once and never removed.
/// `K` is the host and the session, with no server and no credential: a token rotation, a new
/// MCP process or `SessionEnd` cannot hide them.
fn worker_path(dir: &Path, agent: &str, session_id: &str, suffix: &str) -> PathBuf {
    let key = &sha256_hex(&["worker", agent, session_id])[..32];
    dir.join("worker").join(format!("{key}.{suffix}"))
}

/// Records the first prompt without retaining its text or depending on the device token.
pub(crate) fn claim_first_prompt(config: &Config, agent: &str, id: &str) -> Result<bool, String> {
    let Some(dir) = state_dir(config).filter(|_| valid_session_id(id)) else {
        return Ok(false);
    };
    let path = worker_path(&dir, agent, id, "prompt");
    match create_new(&path).map_err(|error| io_error(&path, "written", error))? {
        Some(_) => Ok(!session_saw_prompt(config, agent, id)),
        None => {
            let meta = path
                .symlink_metadata()
                .map_err(|error| io_error(&path, "read", error))?;
            if !meta.is_file() || meta.len() != 0 {
                return Err(io_error(
                    &path,
                    "read",
                    std::io::Error::other("invalid first-prompt record"),
                ));
            }
            Ok(false)
        }
    }
}

pub(crate) fn session_saw_prompt(config: &Config, agent: &str, id: &str) -> bool {
    let key = key(&config.url, &config.token, agent, id);
    state_dir(config)
        .and_then(|dir| fs::read(dir.join(format!("{key}.json"))).ok())
        .and_then(|body| serde_json::from_slice::<SessionState>(&body).ok())
        .is_some_and(|state| state.saw_prompt || state.first_prompt.is_some())
}

/// The running Claude Code workers of one server: `worker-live/<S>`, `S` the server. A file there,
/// named like the worker's facts, has the session's last event as its modification time.
fn live_folder(config: &Config, dir: &Path) -> PathBuf {
    dir.join("worker-live")
        .join(&sha256_hex(&["worker-live", &config.url])[..32])
}

fn live_path(config: &Config, dir: &Path, session_id: &str) -> PathBuf {
    let key = &sha256_hex(&["worker", "claude", session_id])[..32];
    live_folder(config, dir).join(key)
}

/// Serializes liveness writes and ends across processes for this server.
fn lock_live(config: &Config, dir: &Path) -> Result<File, String> {
    let path = live_folder(config, dir).with_extension("lock");
    lock_state(
        &dir.join("worker-live"),
        &path.file_name().unwrap_or_default().to_string_lossy(),
        "Claude worker liveness",
        LOCK_WAIT,
    )
}

/// `claude-call/<C>`: the session that made a Claude Code tool call, `C` the tool-use id.
fn call_path(dir: &Path, tool_use_id: &str) -> PathBuf {
    let key = &sha256_hex(&["claude-call", tool_use_id])[..32];
    dir.join("claude-call").join(key)
}

/// This session of host `agent` is automated. Adds `.auto`, and `.ignored` when the event came in
/// a `.cairnignore` folder, which the server never saw. A Claude Code session also touches its
/// liveness file even if the worker record cannot be written.
pub(crate) fn note_worker(
    config: &Config,
    agent: &str,
    session_id: &str,
    ignored: bool,
) -> Result<(), String> {
    let Some(dir) = state_dir(config).filter(|_| valid_session_id(session_id)) else {
        return Ok(());
    };
    let add = |suffix: &str| {
        let path = worker_path(&dir, agent, session_id, suffix);
        create_new(&path)
            .map(drop)
            .map_err(|error| io_error(&path, "written", error))
    };
    let record = add("auto").and_then(|()| if ignored { add("ignored") } else { Ok(()) });
    if agent == "claude" {
        let path = live_path(config, &dir, session_id);
        let touch = || {
            let _lock = lock_live(config, &dir)?;
            private_open(
                &path,
                OpenOptions::new().write(true).create(true).truncate(false),
            )
            .and_then(|file| file.set_modified(SystemTime::now()))
            .map_err(|error| io_error(&path, "written", error))
        };
        if let Err(error) = touch() {
            eprintln!("cairn hook: {error}");
        }
    }
    record
}

/// A Claude Code session ended. Keep any liveness written since that hook entered.
pub(crate) fn end_worker(
    config: &Config,
    agent: &str,
    session_id: &str,
    entered: SystemTime,
) -> Result<(), String> {
    let Some(dir) = state_dir(config).filter(|_| agent == "claude") else {
        return Ok(());
    };
    let path = live_path(config, &dir, session_id);
    if fs::metadata(&path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) {
        return Ok(());
    }
    let _lock = lock_live(config, &dir)?;
    match fs::metadata(&path).and_then(|meta| meta.modified()) {
        Ok(modified) if modified <= entered => match fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(io_error(&path, "removed", error))
            }
            _ => Ok(()),
        },
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(io_error(&path, "read", error))
        }
        _ => Ok(()),
    }
}

/// What the worker record says about one session.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Worker {
    pub automated: bool,
    /// It was automated in a `.cairnignore` folder, so the server never saw it.
    pub ignored: bool,
}

/// "Not found" is the only answer that means no: any other error is for the caller to refuse.
pub(crate) fn worker(config: &Config, agent: &str, session_id: &str) -> Result<Worker, String> {
    let Some(dir) = state_dir(config).filter(|_| valid_session_id(session_id)) else {
        return Ok(Worker::default());
    };
    let has = |suffix: &str| {
        let path = worker_path(&dir, agent, session_id, suffix);
        match fs::metadata(&path) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(io_error(&path, "read", error)),
        }
    };
    let ignored = has("ignored")?;
    Ok(Worker {
        automated: ignored || has("auto")?,
        ignored,
    })
}

/// Some automated Claude Code session of this server had a hook event in the last day and did not
/// end. An entry that cannot be checked counts as running.
pub(crate) fn claude_worker_live(config: &Config) -> Result<bool, String> {
    let Some(dir) = state_dir(config) else {
        return Ok(false);
    };
    let folder = live_folder(config, &dir);
    let entries = match fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io_error(&folder, "listed", error)),
    };
    let now = SystemTime::now();
    for entry in entries {
        let fresh = match entry
            .and_then(|entry| entry.metadata())
            .and_then(|meta| meta.modified())
        {
            Ok(modified) => {
                now.duration_since(modified)
                    .unwrap_or_else(|ahead| ahead.duration())
                    < LIVE
            }
            Err(_) => true,
        };
        if fresh {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Deserialize)]
struct CallLink {
    session: String,
}

/// The session in a call link, or why it cannot be read.
fn read_call(path: &Path) -> Result<String, String> {
    let body = fs::read(path).map_err(|error| io_error(path, "read", error))?;
    serde_json::from_slice::<CallLink>(&body)
        .ok()
        .map(|link| link.session)
        .filter(|session| valid_session_id(session))
        .ok_or_else(|| io_error(path, "read", std::io::Error::other("malformed")))
}

/// Remembers that `session_id` made the Claude Code call `tool_use_id`. The first writer wins. The
/// same session again changes nothing; another session, or a link that cannot be read, adds
/// `<C>.ambiguous`, and nothing links to that call afterwards.
pub(crate) fn record_claude_call(
    config: &Config,
    tool_use_id: &str,
    session_id: &str,
) -> Result<(), String> {
    let Some(dir) = state_dir(config) else {
        return Ok(());
    };
    if !valid_session_id(tool_use_id) || !valid_session_id(session_id) {
        return Ok(());
    }
    let path = call_path(&dir, tool_use_id);
    let written = |error| io_error(&path, "written", error);
    match create_new(&path).map_err(written)? {
        Some(mut file) => file
            .write_all(
                serde_json::json!({"session": session_id})
                    .to_string()
                    .as_bytes(),
            )
            .and_then(|()| file.sync_all())
            .map_err(written),
        None if read_call(&path).is_ok_and(|earlier| earlier == session_id) => Ok(()),
        None => mark_claude_call_ambiguous(config, tool_use_id),
    }
}

/// Makes a Claude call unlinked even when its link already exists.
pub(crate) fn mark_claude_call_ambiguous(config: &Config, tool_use_id: &str) -> Result<(), String> {
    let Some(dir) = state_dir(config).filter(|_| valid_session_id(tool_use_id)) else {
        return Ok(());
    };
    let path = call_path(&dir, tool_use_id).with_extension("ambiguous");
    create_new(&path)
        .map(drop)
        .map_err(|error| io_error(&path, "written", error))
}

/// The session that made this call. `None`: unknown or ambiguous. A link that cannot be read is
/// an error, and is never rewritten.
pub(crate) fn claude_call(config: &Config, tool_use_id: &str) -> Result<Option<String>, String> {
    let Some(dir) = state_dir(config).filter(|_| valid_session_id(tool_use_id)) else {
        return Ok(None);
    };
    let path = call_path(&dir, tool_use_id);
    let ambiguous = path.with_extension("ambiguous");
    match fs::metadata(&ambiguous) {
        Ok(_) => return Ok(None),
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(io_error(&ambiguous, "read", error));
        }
        _ => {}
    }
    match fs::metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => read_call(&path).map(Some),
    }
}

/// `CAIRN_SESSION_ORIGIN=automation` marks the whole session. A Claude subagent payload does
/// not: those events use the parent session id.
pub(crate) fn env_automated() -> bool {
    std::env::var("CAIRN_SESSION_ORIGIN").ok().as_deref() == Some("automation")
}

/// Whether the stored state of this session says it is automated: the hook's own record, which no
/// save reads. A missing or damaged file says no.
pub(crate) fn session_automated(dir: &Path, key: &str) -> bool {
    fs::read(dir.join(format!("{key}.json")))
        .ok()
        .and_then(|body| serde_json::from_slice::<SessionState>(&body).ok())
        .is_some_and(|state| state.automated)
}

fn lock_state(
    dir: &Path,
    filename: &str,
    description: &str,
    wait: Duration,
) -> Result<File, String> {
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
    let wait = super::budget::local(wait);
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if started.elapsed() < wait => {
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
    /// Does not wait: a busy lock means another hook of the session is delivering the brief, and
    /// the next event asks again if that hook fails. The process exit drops the file, which
    /// releases the lock.
    pub fn acquire(dir: &Path, key: &str) -> Result<Self, String> {
        let lock = lock_state(
            dir,
            &format!("{key}.brief.lock"),
            "hook brief",
            Duration::ZERO,
        )?;
        Ok(Self { _lock: lock })
    }
}

/// One session's rule poll, held until what it printed is recorded. Does not wait: a busy lock
/// means another hook of the session has the poll. Nothing else takes it, so a slow reader of one
/// hook's output holds no capture or recall back.
pub fn rules_lock(dir: &Path, key: &str) -> Result<File, String> {
    lock_state(
        dir,
        &format!("{key}.rules.lock"),
        "rule poll",
        Duration::ZERO,
    )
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
    /// `<key>.json.<milliseconds>.damaged`, and the session starts over empty so hook events keep
    /// working. The separate worker record still provides save evidence.
    pub fn open(dir: &Path, key: &str) -> Result<Self, String> {
        Self::open_with_wait(dir, key, LOCK_WAIT)
    }

    pub fn try_open(dir: &Path, key: &str) -> Result<Self, String> {
        Self::open_with_wait(dir, key, Duration::ZERO)
    }

    fn open_with_wait(dir: &Path, key: &str, wait: Duration) -> Result<Self, String> {
        let lock = lock_state(dir, &format!("{key}.lock"), "hook state", wait)?;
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

/// Keeps a damaged state file beside it under `<key>.json.<milliseconds>.damaged`, never
/// replacing an earlier copy, and starts the session empty. The session lock makes the name unique.
fn set_aside(dir: &Path, key: &str, path: &Path) -> Result<SessionState, String> {
    let at = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    fs::rename(path, dir.join(format!("{key}.json.{at}.damaged")))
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
/// state file is fresh). It also drops Claude Code call links after seven days and liveness files
/// after a day. In `worker/` it removes only `.prompt` markers older than 30 days; the other facts stay.
pub fn sweep(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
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
    forget_older(&dir.join("claude-call"), STALE);
    for server in fs::read_dir(dir.join("worker-live"))
        .into_iter()
        .flatten()
        .flatten()
    {
        forget_older(&server.path(), LIVE);
    }
    for marker in fs::read_dir(dir.join("worker"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = marker.path();
        if path.extension().is_some_and(|ext| ext == "prompt")
            && age(&path).is_some_and(|marker_age| marker_age > PROMPT_MARKER)
        {
            let _ = fs::remove_file(path);
        }
    }
}

/// Removes the files of `dir` that are older than `limit`.
fn forget_older(dir: &Path, limit: Duration) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if age(&entry.path()).is_some_and(|file_age| file_age > limit) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn state_of(config: &Config) -> PathBuf {
        state_dir(config).unwrap()
    }

    /// Sets a file's modification time to `seconds` ago, or ahead when `ahead`.
    fn set_time(path: &Path, seconds: u64, ahead: bool) {
        let span = Duration::from_secs(seconds);
        let time = if ahead {
            SystemTime::now() + span
        } else {
            SystemTime::now() - span
        };
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[test]
    fn worker_facts_are_added_once_and_survive_session_end() {
        let dir = dir("facts");
        let config = config_in(&dir, "t1");
        assert_eq!(worker(&config, "codex", "s").unwrap(), Worker::default());
        for _ in 0..2 {
            note_worker(&config, "codex", "s", false).unwrap();
        }
        note_worker(&config, "claude", "c", false).unwrap();
        end_worker(&config, "codex", "s", SystemTime::now()).unwrap();
        end_worker(&config, "claude", "c", SystemTime::now()).unwrap();
        for (agent, session) in [("codex", "s"), ("claude", "c")] {
            let found = worker(&config, agent, session).unwrap();
            assert!(found.automated && !found.ignored, "{agent}");
        }
        assert_eq!(names(&state_of(&config).join("worker")).len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ignored_stays_whatever_folder_comes_next() {
        let dir = dir("ignored");
        let config = config_in(&dir, "t1");
        note_worker(&config, "claude", "s", true).unwrap();
        note_worker(&config, "claude", "s", false).unwrap();
        end_worker(&config, "claude", "s", SystemTime::now()).unwrap();
        // A rotation changes the credential, not the record.
        let rotated = config_in(&dir, "t2");
        assert_eq!(
            worker(&rotated, "claude", "s").unwrap(),
            Worker {
                automated: true,
                ignored: true
            }
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_hosts_with_one_session_id_have_two_records() {
        let dir = dir("hosts");
        let config = config_in(&dir, "t1");
        note_worker(&config, "claude", "same", true).unwrap();
        assert_eq!(worker(&config, "codex", "same").unwrap(), Worker::default());
        assert!(worker(&config, "claude", "same").unwrap().ignored);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn liveness_ends_with_session_end_and_counts_only_within_a_day_either_way() {
        let dir = dir("live");
        let config = config_in(&dir, "t1");
        let path = live_path(&config, &state_of(&config), "s");
        assert!(!claude_worker_live(&config).unwrap());
        // Another host's worker is not a Claude Code worker.
        note_worker(&config, "codex", "other", false).unwrap();
        assert!(!claude_worker_live(&config).unwrap());
        note_worker(&config, "claude", "s", false).unwrap();
        assert!(claude_worker_live(&config).unwrap());
        // Another server does not see it.
        let elsewhere = Config::new("https://other.test", "t1").unwrap();
        let mut elsewhere_path = dir.clone();
        elsewhere_path.push("config.json");
        elsewhere.save(&elsewhere_path).unwrap();
        let elsewhere = Config::load_from(&elsewhere_path).unwrap();
        assert!(!claude_worker_live(&elsewhere).unwrap());
        for (seconds, ahead, live) in [
            (23 * 3600, false, true),
            (23 * 3600, true, true),
            (25 * 3600, false, false),
            (25 * 3600, true, false),
        ] {
            set_time(&path, seconds, ahead);
            assert_eq!(
                claude_worker_live(&config).unwrap(),
                live,
                "{seconds} {ahead}"
            );
        }
        note_worker(&config, "claude", "s", false).unwrap();
        assert!(claude_worker_live(&config).unwrap(), "an event touches it");
        end_worker(&config, "claude", "s", SystemTime::now()).unwrap();
        assert!(!claude_worker_live(&config).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_late_touch_after_session_end_makes_the_session_live_again() {
        // Documented limit: no order between events is kept, so a late hook of an ended session
        // makes it look running until the next end or a day.
        let dir = dir("late");
        let config = config_in(&dir, "t1");
        end_worker(&config, "claude", "s", SystemTime::now()).unwrap();
        note_worker(&config, "claude", "s", false).unwrap();
        assert!(claude_worker_live(&config).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_call_link_names_one_session_and_another_session_makes_it_ambiguous() {
        let dir = dir("call");
        let config = config_in(&dir, "t1");
        assert_eq!(claude_call(&config, "toolu_none").unwrap(), None);
        for (id, first, second) in [("toolu_1", "a", "b"), ("toolu_2", "b", "a")] {
            record_claude_call(&config, id, first).unwrap();
            record_claude_call(&config, id, first).unwrap();
            assert_eq!(claude_call(&config, id).unwrap().as_deref(), Some(first));
            record_claude_call(&config, id, second).unwrap();
            assert_eq!(claude_call(&config, id).unwrap(), None, "{id}");
            // The first session recording again does not undo it.
            record_claude_call(&config, id, first).unwrap();
            assert_eq!(claude_call(&config, id).unwrap(), None, "{id}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_call_link_is_an_error_and_is_left_alone() {
        let dir = dir("call-damaged");
        let config = config_in(&dir, "t1");
        let path = call_path(&state_of(&config), "toolu_x");
        for damage in [&b"{not json"[..], &b""[..]] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, damage).unwrap();
            assert!(claude_call(&config, "toolu_x").is_err());
            assert_eq!(fs::read(&path).unwrap(), damage, "the link was rewritten");
            fs::remove_file(&path).unwrap();
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rotation_does_not_change_a_link() {
        let dir = dir("call-rotation");
        let config = config_in(&dir, "t1");
        record_claude_call(&config, "toolu_r", "s").unwrap();
        let rotated = config_in(&dir, "t2");
        assert_eq!(
            claude_call(&rotated, "toolu_r").unwrap().as_deref(),
            Some("s")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_drops_old_links_and_stale_liveness_and_never_worker_facts() {
        let dir = dir("sweep-record");
        let config = config_in(&dir, "t1");
        let state = state_of(&config);
        for session in ["old", "fresh"] {
            note_worker(&config, "claude", session, true).unwrap();
            record_claude_call(&config, &format!("toolu_{session}"), session).unwrap();
        }
        // An ambiguous call goes with its call.
        record_claude_call(&config, "toolu_old", "other").unwrap();
        for file in names(&state.join("worker")) {
            set_time(&state.join("worker").join(file), 30 * 86_400, false);
        }
        set_time(&live_path(&config, &state, "old"), 25 * 3600, false);
        let old_call = call_path(&state, "toolu_old");
        set_time(&old_call, 8 * 86_400, false);
        set_time(&old_call.with_extension("ambiguous"), 8 * 86_400, false);
        set_time(&call_path(&state, "toolu_fresh"), 6 * 86_400, false);
        sweep(&state);
        assert_eq!(
            names(&state.join("worker")).len(),
            4,
            "worker facts were swept"
        );
        assert!(!live_path(&config, &state, "old").exists());
        assert!(live_path(&config, &state, "fresh").exists());
        assert_eq!(names(&state.join("claude-call")).len(), 1);
        assert_eq!(
            claude_call(&config, "toolu_fresh").unwrap().as_deref(),
            Some("fresh")
        );
        assert_eq!(claude_call(&config, "toolu_old").unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_drops_only_old_first_prompt_markers_from_worker_records() {
        let dir = dir("sweep-prompt");
        let config = config_in(&dir, "t1");
        let state = state_of(&config);
        for session in ["old", "fresh"] {
            assert!(claim_first_prompt(&config, "claude", session).is_ok());
            note_worker(&config, "claude", session, true).unwrap();
        }
        let worker = state.join("worker");
        let (old_marker, fresh_marker) = (
            worker_path(&state, "claude", "old", "prompt"),
            worker_path(&state, "claude", "fresh", "prompt"),
        );
        for file in names(&worker) {
            let path = worker.join(file);
            let days = if path == old_marker {
                31
            } else if path == fresh_marker {
                29
            } else {
                60
            };
            set_time(&path, days * 86_400, false);
        }
        sweep(&state);
        let left = names(&worker);
        assert!(
            !worker_path(&state, "claude", "old", "prompt").exists(),
            "{left:?}"
        );
        assert!(
            worker_path(&state, "claude", "fresh", "prompt").exists(),
            "{left:?}"
        );
        assert_eq!(
            left.iter()
                .filter(|name| !name.ends_with(".prompt"))
                .count(),
            4,
            "other worker facts were swept: {left:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_damaged_state_keeps_the_first_copy() {
        let dir = dir("set-aside");
        fs::create_dir_all(&dir).unwrap();
        assert!(!session_automated(&dir, "k"));
        let mut first = Locked::open(&dir, "k").unwrap();
        first.state.automated = true;
        first.save().unwrap();
        drop(first);
        assert!(session_automated(&dir, "k"));
        let path = dir.join("k.json");
        let copies = |dir: &Path| -> Vec<PathBuf> {
            names(dir)
                .into_iter()
                .filter(|name| name.ends_with(".damaged"))
                .map(|name| dir.join(name))
                .collect()
        };
        for (round, damage) in ["{first", "{second", "unreadable"].into_iter().enumerate() {
            let _ = fs::remove_file(&path);
            if damage == "unreadable" {
                fs::create_dir(&path).unwrap();
            } else {
                fs::write(&path, damage).unwrap();
            }
            assert!(!session_automated(&dir, "k"), "{damage}");
            // The hook opens it: it starts empty and the damaged copy is kept.
            let mut open = Locked::open(&dir, "k").unwrap();
            assert!(!open.state.automated, "{damage}");
            open.state.generation = 1;
            open.save().unwrap();
            drop(open);
            assert_eq!(copies(&dir).len(), round + 1, "{damage}");
            // The millisecond in the name is the only thing that tells two copies apart.
            std::thread::sleep(Duration::from_millis(2));
        }
        let kept: Vec<Vec<u8>> = copies(&dir)
            .iter()
            .filter(|copy| copy.is_file())
            .map(|copy| fs::read(copy).unwrap())
            .collect();
        assert!(kept.contains(&b"{first".to_vec()) && kept.contains(&b"{second".to_vec()));
        let _ = fs::remove_dir_all(&dir);
    }
}
