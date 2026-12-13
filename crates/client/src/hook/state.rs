//! Per-session hook state: delivery flags, repeat hashes and injection counters, never
//! credentials. One JSON file per session under `<config_dir>/hook-state/`, changed
//! only while holding `<file>.lock` (apps/docs/content/technical/hooks/index.md).

use crate::{Config, create_private_dir, write_private};
use cairn_core::id::{now_seconds, sha256_hex};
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
const SAVE_CALLS_MAX: usize = 64;
const SAVE_CALL_SECONDS: i64 = 600;

#[derive(Serialize, Deserialize)]
struct SaveCall {
    key: String,
    session_id: String,
    recorded_at: i64,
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
    /// The person's other projects (name, about) from the brief, for name recall.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<(String, String)>,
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

pub(crate) fn record_claude_save(
    config: &Config,
    tool_use_id: &str,
    session_id: &str,
) -> Result<(), String> {
    let Some(dir) = config.path().and_then(Path::parent) else {
        return Ok(());
    };
    if !valid_session_id(tool_use_id) || !valid_session_id(session_id) {
        return Ok(());
    }
    let key = key(&config.url, &config.token, "claude-save", tool_use_id);
    let now = now_seconds();
    let dir = dir.join("hook-state");
    let _lock = lock_state(&dir, &format!("{SAVE_CALLS_KEY}.lock"), "hook save index")?;
    let path = dir.join(format!("{SAVE_CALLS_KEY}.json"));
    let mut calls = save_calls(&path);
    calls.retain(|call| call.key != key && call.recorded_at > now - SAVE_CALL_SECONDS);
    calls.drain(..(calls.len() + 1).saturating_sub(SAVE_CALLS_MAX));
    calls.push(SaveCall {
        key,
        session_id: session_id.to_owned(),
        recorded_at: now,
    });
    let body = serde_json::to_vec(&calls).map_err(|error| error.to_string())?;
    write_private(&path, &body).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

pub(crate) fn claude_save_session(config: &Config, tool_use_id: &str) -> Option<String> {
    if !valid_session_id(tool_use_id) {
        return None;
    }
    let dir = config.path()?.parent()?.join("hook-state");
    let path = dir.join(format!("{SAVE_CALLS_KEY}.json"));
    // Writers replace the file atomically. A lookup does not need to acquire the write lock.
    let key = key(&config.url, &config.token, "claude-save", tool_use_id);
    let fresh_after = now_seconds() - SAVE_CALL_SECONDS;
    save_calls(&path).into_iter().find_map(|call| {
        (call.key == key && call.recorded_at > fresh_after && valid_session_id(&call.session_id))
            .then_some(call.session_id)
    })
}

fn save_calls(path: &Path) -> Vec<SaveCall> {
    fs::read(path)
        .ok()
        .and_then(|body| serde_json::from_slice(&body).ok())
        .unwrap_or_default()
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
}
