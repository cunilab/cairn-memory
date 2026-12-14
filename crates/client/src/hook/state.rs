//! Per-session hook state: delivery flags, repeat hashes and injection counters, never
//! credentials. One JSON file per session under `<config_dir>/hook-state/`, changed
//! only while holding `<file>.lock` (apps/docs/content/technical/hooks/index.md).

use crate::{Config, create_private_dir, write_private};
use cairn_core::id::{now_seconds, sha256_hex};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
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
const SAVE_CALLS_MAX: usize = 256;
const SAVE_CALL_SECONDS: i64 = 600;
const AUTOMATED_KEY: &str = "claude-automated";
const AUTOMATED_MAX: usize = 256;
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
}

/// What the save index says about a Claude save call.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SaveLink {
    Session(String),
    /// An automated session saves from an ignored folder: the server cannot hold it.
    IgnoredFolder,
    Unlinked,
}

#[derive(Serialize, Deserialize)]
struct AutomatedMark {
    /// The server, so a lookup finds only its own.
    scope: String,
    key: String,
    /// The newest hook event of the session that was applied.
    seen_at: i64,
    /// `SessionEnd` ran at `seen_at`: a tombstone, so a hook that started earlier cannot recreate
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

fn claude_mark() -> bool {
    true
}

/// A shared index file: a bounded list, and until when it may have forgotten a live entry.
#[derive(Serialize, Deserialize)]
struct Index<T> {
    entries: Vec<T>,
    /// A full list dropped a live entry that would have lasted until this time. A lookup that
    /// finds nothing cannot be trusted before then.
    #[serde(default)]
    overflow_until: i64,
}

impl<T> Default for Index<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            overflow_until: 0,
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
    /// dropped entry that was still live (`lasts_until`) is remembered in `overflow_until`.
    fn push_bounded(&mut self, entry: T, max: usize, lasts_until: impl Fn(&T) -> Option<i64>) {
        while self.entries.len() >= max {
            let at = self
                .entries
                .iter()
                .position(|entry| lasts_until(entry).is_none())
                .unwrap_or(0);
            if let Some(until) = lasts_until(&self.entries.remove(at)) {
                self.overflow_until = self.overflow_until.max(until);
            }
        }
        self.entries.push(entry);
    }
}

fn mark_lasts_until(mark: &AutomatedMark) -> Option<i64> {
    (!mark.ended).then_some(mark.seen_at + AUTOMATED_SECONDS)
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
                overflow_until: 0,
            }),
            Err(_) => Err(format!("{name} is malformed")),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Index::default()),
        Err(error) => Err(format!("{name} cannot be read: {error}")),
    }
}

/// Remembers that `session_id` made the Claude save call `tool_use_id`. A live entry from
/// another session makes the id ambiguous: nothing links to it until it expires.
/// `ignored_automated`: an automated session made it from a `.cairnignore` folder.
pub(crate) fn record_claude_save(
    config: &Config,
    tool_use_id: &str,
    session_id: &str,
    ignored_automated: bool,
    now: i64,
) -> Result<(), String> {
    let Some(dir) = state_dir(config) else {
        return Ok(());
    };
    if !valid_session_id(tool_use_id) || !valid_session_id(session_id) {
        return Ok(());
    }
    let key = key(&config.url, &config.token, "claude-save", tool_use_id);
    edit_index(
        &dir,
        SAVE_CALLS_KEY,
        "hook save index",
        |index: &mut Index<SaveCall>| {
            index
                .entries
                .retain(|call| call.recorded_at > now - SAVE_CALL_SECONDS);
            let earlier = index.entries.iter().find(|call| call.key == key);
            // A full index may have dropped a live entry for this id: it cannot be told apart
            // from another session's, so it links to nothing.
            let ambiguous = earlier.map_or(index.overflow_until > now, |call| {
                call.ambiguous || call.session_id != session_id
            });
            let ignored = ignored_automated || earlier.is_some_and(|call| call.ignored);
            index.entries.retain(|call| call.key != key);
            let call = SaveCall {
                key,
                session_id: session_id.to_owned(),
                recorded_at: now,
                ambiguous,
                ignored,
            };
            index.push_bounded(call, SAVE_CALLS_MAX, |call| {
                Some(call.recorded_at + SAVE_CALL_SECONDS)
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
                SaveLink::Session(call.session_id)
            }
        }))
}

/// A mark is keyed by the server's URL, not by the credential: the mark file sits beside the
/// selected config file, and a token rotation or a restarted MCP process must still find it.
/// Save bindings stay credential-specific.
fn mark_key(config: &Config, session_id: &str) -> String {
    key(&config.url, "", AUTOMATED_KEY, session_id)
}

fn automated_scope(config: &Config) -> String {
    mark_key(config, "")
}

/// Notes a hook event of an automated Claude session: its hashed key and the time, no session
/// id and no content.
pub(crate) fn mark_automated(
    config: &Config,
    session_id: &str,
    ignored: bool,
    claude: bool,
    now: i64,
) -> Result<(), String> {
    let Some(dir) = state_dir(config) else {
        return Ok(());
    };
    if !valid_session_id(session_id) {
        return Ok(());
    }
    let key = mark_key(config, session_id);
    let scope = automated_scope(config);
    edit_index(
        &dir,
        AUTOMATED_KEY,
        "hook automated marks",
        |index: &mut Index<AutomatedMark>| {
            // An event older than what the mark already has is stale; one at the moment of a
            // finished session's end started before it.
            if index.entries.iter().any(|mark| {
                mark.key == key && (mark.seen_at > now || (mark.ended && mark.seen_at == now))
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
            let mark = AutomatedMark {
                scope,
                key,
                seen_at: now,
                ended: false,
                ignored,
                claude,
            };
            index.push_bounded(mark, AUTOMATED_MAX, mark_lasts_until);
        },
    )
}

/// The session ended at `now`: its mark becomes a tombstone, so a hook that started earlier
/// cannot bring the mark back. A session with no mark leaves nothing behind. An event newer
/// than `now` means the session went on, and nothing changes.
pub(crate) fn clear_automated(config: &Config, session_id: &str, now: i64) -> Result<(), String> {
    let Some(dir) = state_dir(config) else {
        return Ok(());
    };
    if !dir.join(format!("{AUTOMATED_KEY}.json")).exists() {
        return Ok(());
    }
    let key = mark_key(config, session_id);
    let scope = automated_scope(config);
    edit_index(
        &dir,
        AUTOMATED_KEY,
        "hook automated marks",
        |index: &mut Index<AutomatedMark>| {
            let Some(at) = index.entries.iter().position(|mark| mark.key == key) else {
                return;
            };
            let old = index.entries.remove(at);
            if !old.ended && old.seen_at > now {
                index.entries.insert(at, old);
                return;
            }
            let tombstone = AutomatedMark {
                scope,
                key,
                seen_at: now.max(old.seen_at),
                ended: true,
                ignored: false,
                claude: old.claude,
            };
            index.push_bounded(tombstone, AUTOMATED_MAX, mark_lasts_until);
        },
    )
}

/// Some automated Claude session of this server and credential had a hook event in the last day.
pub(crate) fn claude_automation_active(config: &Config, now: i64) -> Result<bool, String> {
    let Some(dir) = state_dir(config) else {
        return Ok(false);
    };
    let scope = automated_scope(config);
    let index = read_index::<AutomatedMark>(&dir.join(format!("{AUTOMATED_KEY}.json")))?;
    // A full list that dropped a live mark counts as an active session until that mark's day is over.
    Ok(index.overflow_until > now
        || index.entries.iter().any(|mark| {
            mark.scope == scope
                && mark.claude
                && !mark.ended
                && mark.seen_at > now - AUTOMATED_SECONDS
        }))
}

/// The mark list is full and dropped a live mark that has not yet expired. A session with no
/// mark may then be one whose mark was dropped.
pub(crate) fn claude_marks_overflowed(config: &Config, now: i64) -> Result<bool, String> {
    let Some(dir) = state_dir(config) else {
        return Ok(false);
    };
    Ok(
        read_index::<AutomatedMark>(&dir.join(format!("{AUTOMATED_KEY}.json")))?.overflow_until
            > now,
    )
}

/// This session has a live mark that says it started in an ignored folder.
pub(crate) fn session_ignored(config: &Config, session_id: &str, now: i64) -> Result<bool, String> {
    let Some(dir) = state_dir(config) else {
        return Ok(false);
    };
    let key = mark_key(config, session_id);
    Ok(
        read_index::<AutomatedMark>(&dir.join(format!("{AUTOMATED_KEY}.json")))?
            .entries
            .iter()
            .any(|mark| {
                mark.key == key
                    && mark.ignored
                    && !mark.ended
                    && mark.seen_at > now - AUTOMATED_SECONDS
            }),
    )
}

/// This session has a live automated mark.
pub(crate) fn session_marked(config: &Config, session_id: &str, now: i64) -> Result<bool, String> {
    let Some(dir) = state_dir(config) else {
        return Ok(false);
    };
    let key = mark_key(config, session_id);
    Ok(
        read_index::<AutomatedMark>(&dir.join(format!("{AUTOMATED_KEY}.json")))?
            .entries
            .iter()
            .any(|mark| mark.key == key && !mark.ended && mark.seen_at > now - AUTOMATED_SECONDS),
    )
}

/// `CAIRN_SESSION_ORIGIN=automation` marks the whole session. A Claude subagent payload does
/// not: those events use the parent session id.
pub(crate) fn env_automated() -> bool {
    std::env::var("CAIRN_SESSION_ORIGIN").ok().as_deref() == Some("automation")
}

/// The stored state of a session of host `agent` (`codex`, `opencode`, `hermes`) says it is automated.
pub(crate) fn host_session_automated(config: &Config, agent: &str, session_id: &str) -> bool {
    state_dir(config).is_some_and(|dir| {
        session_automated(&dir, &key(&config.url, &config.token, agent, session_id))
    })
}

/// Whether the stored state of this session says it is automated. Reads without the lock:
/// writers replace the file atomically.
pub(crate) fn session_automated(dir: &Path, key: &str) -> bool {
    fs::read_to_string(dir.join(format!("{key}.json")))
        .ok()
        .and_then(|text| serde_json::from_str::<SessionState>(&text).ok())
        .is_some_and(|state| state.automated)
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
    /// Waits up to a second for the lock; a corrupt file starts over empty.
    pub fn open(dir: &Path, key: &str) -> Result<Self, String> {
        let lock = lock_state(dir, &format!("{key}.lock"), "hook state")?;
        let path = dir.join(format!("{key}.json"));
        let state: SessionState = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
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
        let session = |id: &str| SaveLink::Session(id.to_owned());
        record_claude_save(&config, "toolu_1", "worker", false, now).unwrap();
        record_claude_save(&config, "toolu_2", "normal", false, now).unwrap();
        // The same session retrying the same call stays linked.
        record_claude_save(&config, "toolu_1", "worker", false, now + 1).unwrap();
        assert_eq!(
            claude_save_link(&config, "toolu_1", now + 2).unwrap(),
            session("worker")
        );
        // An entry is valid until exactly its ten minutes are over.
        record_claude_save(&config, "toolu_edge", "worker", false, now).unwrap();
        assert_eq!(
            claude_save_link(&config, "toolu_edge", now + SAVE_CALL_SECONDS - 1).unwrap(),
            session("worker")
        );
        assert_eq!(
            claude_save_link(&config, "toolu_edge", now + SAVE_CALL_SECONDS).unwrap(),
            SaveLink::Unlinked
        );
        // Another session using a live id makes it ambiguous, whichever call comes first.
        record_claude_save(&config, "toolu_1", "normal", false, now + 3).unwrap();
        record_claude_save(&config, "toolu_1", "worker", false, now + 4).unwrap();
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
        record_claude_save(&config, "toolu_1", "normal", false, later).unwrap();
        assert_eq!(
            claude_save_link(&config, "toolu_1", later).unwrap(),
            session("normal")
        );
        // An automated session in an ignored folder cannot be held by the server.
        record_claude_save(&config, "toolu_ign", "worker", true, now).unwrap();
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
        mark_automated(&config, "worker", false, true, now).unwrap();
        assert!(claude_automation_active(&config, now).unwrap());
        assert!(session_marked(&config, "worker", now).unwrap());
        assert!(!session_marked(&config, "someone", now).unwrap());
        // Another credential or server has no mark.
        assert!(!claude_automation_active(&other_server, now).unwrap());
        assert!(!claude_automation_active(&other_token, now).unwrap());
        // A later event refreshes it; the day counts from there.
        mark_automated(&config, "worker", false, true, now + 100).unwrap();
        assert!(claude_automation_active(&config, now + 100 + AUTOMATED_SECONDS - 1).unwrap());
        assert!(!claude_automation_active(&config, now + 100 + AUTOMATED_SECONDS).unwrap());
        // SessionEnd clears only that session.
        mark_automated(&config, "second", false, true, now + 200).unwrap();
        clear_automated(&config, "worker", now + 200).unwrap();
        assert!(claude_automation_active(&config, now + 201).unwrap());
        clear_automated(&config, "second", now + 200).unwrap();
        assert!(!claude_automation_active(&config, now + 201).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_indexes_are_bounded_and_prune_expired_entries() {
        let dir = dir("bounds");
        let config = config_in(&dir, "token");
        let now = 9_000_000;
        for index in 0..AUTOMATED_MAX + 5 {
            mark_automated(&config, &format!("s{index}"), false, true, now).unwrap();
        }
        for index in 0..SAVE_CALLS_MAX + 5 {
            record_claude_save(&config, &format!("t{index}"), "s", false, now).unwrap();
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
        mark_automated(&config, "fresh", false, true, now + AUTOMATED_SECONDS).unwrap();
        assert_eq!(count("claude-automated.json"), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_keeps_the_index_locks_and_prunes_their_json_under_the_lock() {
        let dir = dir("index-locks");
        let config = config_in(&dir, "token");
        let state = dir.join("hook-state");
        let now = now_seconds();
        record_claude_save(&config, "old", "s", false, now - 2 * SAVE_CALL_SECONDS).unwrap();
        mark_automated(&config, "old", false, true, now - 2 * AUTOMATED_SECONDS).unwrap();
        mark_automated(&config, "live", false, true, now).unwrap();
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
        mark_automated(&config, "worker", false, true, now).unwrap();
        record_claude_save(&config, "toolu_1", "worker", false, now).unwrap();
        // Each result is whether that call failed, for the marks index and the save index.
        let failures = || {
            [
                claude_automation_active(&config, now).is_err(),
                session_marked(&config, "worker", now).is_err(),
                mark_automated(&config, "other", false, true, now).is_err(),
                clear_automated(&config, "worker", now).is_err(),
                claude_save_link(&config, "toolu_1", now).is_err(),
                record_claude_save(&config, "toolu_2", "worker", false, now).is_err(),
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
        let marked = |at: i64| session_marked(&config, "worker", at).unwrap();
        mark_automated(&config, "worker", false, true, now).unwrap();
        // The SessionEnd hook runs; a refresh that started before it only now takes the lock.
        clear_automated(&config, "worker", now + 10).unwrap();
        mark_automated(&config, "worker", false, true, now + 5).unwrap();
        assert!(!marked(now + 11), "a late refresh brought the mark back");
        // One that started in the same second as the end is not later than it.
        mark_automated(&config, "worker", false, true, now + 10).unwrap();
        assert!(!marked(now + 11));
        // A tombstone is not a live session, and a resumed session marks it again.
        assert!(!claude_automation_active(&config, now + 11).unwrap());
        mark_automated(&config, "worker", false, true, now + 20).unwrap();
        assert!(marked(now + 21));
        // A refresh that started earlier never lowers the newest time, and an end that started
        // before a newer event does not end the session.
        mark_automated(&config, "worker", false, true, now + 15).unwrap();
        clear_automated(&config, "worker", now + 18).unwrap();
        assert!(marked(now + 21), "an older end ended a newer session");
        assert!(marked(now + 20 + AUTOMATED_SECONDS - 1));
        assert!(!marked(now + 20 + AUTOMATED_SECONDS));
        // A session that never had a mark leaves no tombstone behind.
        clear_automated(&config, "never", now + 30).unwrap();
        let state = dir.join("hook-state/claude-automated.json");
        let body: Value = serde_json::from_slice(&fs::read(state).unwrap()).unwrap();
        assert_eq!(body["entries"].as_array().unwrap().len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_full_list_keeps_an_overflow_indicator_until_the_dropped_entries_expire() {
        let dir = dir("overflow");
        let config = config_in(&dir, "token");
        let now = 4_000_000;
        assert!(!claude_marks_overflowed(&config, now).unwrap());
        mark_automated(&config, "first", false, true, now).unwrap();
        for index in 0..AUTOMATED_MAX {
            mark_automated(&config, &format!("s{index}"), false, true, now + 1).unwrap();
        }
        // "first" was dropped to make room, but a session may still be that one.
        assert!(!session_marked(&config, "first", now + 2).unwrap());
        assert!(claude_marks_overflowed(&config, now + 2).unwrap());
        assert!(claude_marks_overflowed(&config, now + AUTOMATED_SECONDS - 1).unwrap());
        assert!(!claude_marks_overflowed(&config, now + AUTOMATED_SECONDS).unwrap());
        // Finished sessions go first and leave no indicator.
        let other = config_in(&dir.join("calm"), "token");
        for index in 0..AUTOMATED_MAX {
            mark_automated(&other, &format!("s{index}"), false, true, now).unwrap();
        }
        clear_automated(&other, "s3", now + 1).unwrap();
        mark_automated(&other, "extra", false, true, now + 2).unwrap();
        assert!(!claude_marks_overflowed(&other, now + 3).unwrap());
        assert!(session_marked(&other, "s0", now + 3).unwrap());
        // The save index: a duplicate of a dropped id is ambiguous, not linked.
        for index in 0..SAVE_CALLS_MAX {
            record_claude_save(&config, &format!("t{index}"), "worker", false, now).unwrap();
        }
        record_claude_save(&config, "toolu_dup", "normal", false, now + 1).unwrap();
        record_claude_save(&config, "t0", "normal", false, now + 2).unwrap();
        assert_eq!(
            claude_save_link(&config, "t0", now + 3).unwrap(),
            SaveLink::Unlinked,
            "t0 was dropped and another session recorded it"
        );
        assert_eq!(
            claude_save_link(&config, "t5", now + 3).unwrap(),
            SaveLink::Session("worker".to_owned())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_ignored_start_stays_through_refreshes_until_the_session_ends_or_the_mark_expires() {
        let dir = dir("ignored-bit");
        let config = config_in(&dir, "token");
        let now = 6_000_000;
        let ignored = |at: i64| session_ignored(&config, "worker", at).unwrap();
        mark_automated(&config, "worker", true, true, now).unwrap();
        mark_automated(&config, "plain", false, true, now).unwrap();
        assert!(ignored(now) && !session_ignored(&config, "plain", now).unwrap());
        // A refresh from a normal folder keeps it.
        mark_automated(&config, "worker", false, true, now + 100).unwrap();
        assert!(ignored(now + 101));
        assert!(ignored(now + 100 + AUTOMATED_SECONDS - 1));
        assert!(!ignored(now + 100 + AUTOMATED_SECONDS));
        // SessionEnd ends it; a resumed session starts without it.
        clear_automated(&config, "worker", now + 200).unwrap();
        assert!(!ignored(now + 201));
        mark_automated(&config, "worker", false, true, now + 300).unwrap();
        assert!(!ignored(now + 301));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mark_is_found_after_a_token_rotation_but_a_binding_is_not_moved() {
        let dir = dir("rotation");
        let before = config_in(&dir, "old-token");
        let now = 7_000_000;
        mark_automated(&before, "worker", true, true, now).unwrap();
        record_claude_save(&before, "toolu_1", "worker", false, now).unwrap();
        let after = config_in(&dir, "new-token");
        assert!(claude_automation_active(&after, now).unwrap());
        assert!(session_marked(&after, "worker", now).unwrap());
        assert!(session_ignored(&after, "worker", now).unwrap());
        assert_eq!(
            claude_save_link(&after, "toolu_1", now).unwrap(),
            SaveLink::Unlinked
        );
        // The session ends under the new credential: the old one sees it too.
        clear_automated(&after, "worker", now + 1).unwrap();
        assert!(!claude_automation_active(&before, now + 2).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }
}
