//! The offline outbox: captures that could not be delivered wait in
//! `<config_dir>/outbox.json`, bound to one origin and device, and are replayed after the next
//! successful POST (apps/docs/content/technical/hooks/index.md#outbox). The lock is held only to read or write the file, never
//! while a request is in flight, so a capture that fails during a replay is still kept. An event
//! that finds the lock busy past its wait goes to a spill file beside the outbox, written without
//! the lock; `replay` folds the spill files into the queue in the order they were queued.

use super::{OBSERVE, SESSION_END, budget};
use crate::{Client, Config, Error, create_private_dir, write_private};
use cairn_core::account::ClientKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CAPTURE_VERSION: u32 = 3;
const CLOSE_VERSION: u32 = 4;
const CAP: usize = 256;
const MAX_ATTEMPTS: u32 = 10;
const REPLAY_LIMIT: usize = 20;
const REPLAY_BUDGET: Duration = Duration::from_secs(2);
const LOCK_WAIT: Duration = Duration::from_secs(1);
/// A capture that cannot be sent waits at least this long for the lock, past the hook budget: the
/// host reserve covers it, and losing the capture is worse than a late exit.
const ENQUEUE_FLOOR: Duration = Duration::from_millis(300);
const BUSY: &str = "outbox is busy";
/// `<outbox file name>.spill.<queued_at>-<pid>.json`: one event, written whole or not at all.
const SPILL: &str = ".spill.";

#[derive(Serialize, Deserialize)]
struct Queue {
    version: u32,
    origin: String,
    device: String,
    events: Vec<Pending>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HookError {
    pub class: String,
    pub at: i64,
    #[serde(default)]
    nonce: String,
}

#[derive(Serialize, Deserialize)]
struct Pending {
    event_id: String,
    /// The redacted request body; never the token.
    body: Value,
    attempts: u32,
    last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<Close>,
    /// Nanoseconds since the epoch when the event was durably queued; 0 for a 0.1.20 entry.
    /// Places a spilled event among the queue's.
    #[serde(default)]
    queued_at: u64,
}

fn now_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_nanos()).ok())
        .unwrap_or(0)
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) enum Close {
    #[serde(rename = "/cairn-memory/session/end")]
    SessionEnd,
}

/// A transient failure worth queueing: no answer, 429 or 5xx.
pub fn retryable(error: &Error) -> bool {
    match error {
        Error::Request(_) => true,
        Error::Status { status, .. } => *status == 429 || *status >= 500,
        _ => false,
    }
}

/// Cuts the captures to `CAP`, oldest first; returns how many went. A close is never dropped
/// and does not count: it is tiny and there is one per session.
fn cap(queue: &mut Queue) -> usize {
    let captures = queue.events.iter().filter(|e| e.path.is_none()).count();
    let dropped = captures.saturating_sub(CAP);
    let mut left = dropped;
    queue.events.retain(|e| {
        let drop = left > 0 && e.path.is_none();
        left -= usize::from(drop);
        !drop
    });
    dropped
}

pub struct Outbox {
    path: PathBuf,
    origin: String,
    device: String,
}

impl Outbox {
    /// `$CAIRN_OUTBOX` or `<config_dir>/outbox.json`; a file bound to another origin or device
    /// (or not an outbox) is left alone and `outbox.<device>.json` beside it is used instead.
    /// `None` when that one is foreign too.
    pub fn open(config: &Config, config_dir: &Path) -> Option<Self> {
        let digest = Sha256::digest(format!("cairn-outbox-v3\0{}", config.token));
        let device = format!("{digest:x}")[..32].to_owned();
        let main = match std::env::var_os("CAIRN_OUTBOX").filter(|value| !value.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => config_dir.join("outbox.json"),
        };
        let alternative = main.with_file_name(format!("outbox.{device}.json"));
        [main, alternative]
            .into_iter()
            .map(|path| Self {
                path,
                origin: config.url.clone(),
                device: device.clone(),
            })
            .find(|outbox| outbox.read().is_some())
    }

    /// Removes every file; `false` when one stays, with a warning that names it and the OS
    /// error but nothing of the request. A file already gone is fine.
    fn remove_all(&self, files: Vec<PathBuf>) -> bool {
        files.into_iter().fold(true, |clean, file| {
            let stays = fs::remove_file(&file).is_err_and(|error| {
                let gone = error.kind() == std::io::ErrorKind::NotFound;
                if !gone {
                    let name = file.file_name().unwrap_or_default().to_string_lossy();
                    eprintln!(
                        "cairn hook: cannot remove outbox file {name} ({error}); it blocks the replay until it is gone"
                    );
                }
                !gone
            });
            clean && !stays
        })
    }

    /// The queue on disk; an absent file is an empty queue; `None` when it is not ours.
    fn read(&self) -> Option<Queue> {
        self.load(&self.path)
    }

    fn load(&self, path: &Path) -> Option<Queue> {
        let empty = || Queue {
            version: CAPTURE_VERSION,
            origin: self.origin.clone(),
            device: self.device.clone(),
            events: Vec::new(),
        };
        let Ok(text) = fs::read_to_string(path) else {
            return (!path.exists()).then(empty);
        };
        let mut queue: Queue = serde_json::from_str(&text).ok()?;
        if !matches!(queue.version, CAPTURE_VERSION | CLOSE_VERSION)
            || queue.origin != self.origin
            || queue.device != self.device
        {
            return None;
        }
        // An older gateway may have queued a capture before sender metadata was removed.
        for event in &mut queue.events {
            if let Some(chat) = event
                .body
                .pointer_mut("/context/chat")
                .and_then(Value::as_object_mut)
            {
                chat.remove("sender_id_hash");
                chat.remove("owner");
            }
        }
        Some(queue)
    }

    /// Waits up to `wait` for the lock; the holder only reads or writes one small file.
    fn lock(&self, wait: Duration) -> Result<File, String> {
        self.lock_file(".lock", wait, Duration::ZERO)
    }

    /// The wait is cut to the hook budget, but never below `floor`.
    fn lock_file(&self, suffix: &str, wait: Duration, floor: Duration) -> Result<File, String> {
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(suffix);
        let lock_path = self.path.with_file_name(name);
        if let Some(dir) = lock_path.parent() {
            create_private_dir(dir)
                .map_err(|error| format!("cannot create outbox directory: {error}"))?;
        }
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let lock = options
            .open(&lock_path)
            .map_err(|error| format!("cannot open outbox lock: {error}"))?;
        let started = Instant::now();
        let wait = budget::local(wait).max(floor);
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(lock),
                Err(TryLockError::WouldBlock) if started.elapsed() < wait => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return Err(BUSY.to_owned()),
            }
        }
    }

    fn write(&self, queue: &Queue) -> Result<(), String> {
        let body = serde_json::to_vec(queue).map_err(|error| error.to_string())?;
        write_private(&self.path, &body).map_err(|error| format!("cannot write outbox: {error}"))
    }

    /// Appends one event to this queue. In the file beside the outbox, which a 0.1.20 client of
    /// this device must keep reading as version 3, a close and every later event of its session
    /// go to `outbox.<device>.closes.json` instead, which replay sends after that file.
    pub fn enqueue(
        &self,
        event_id: &str,
        body: &Value,
        error: &Error,
        path: Option<Close>,
    ) -> Result<usize, String> {
        let closes = (self.path == self.device_file("").path)
            .then(|| self.device_file(".closes"))
            .filter(|closes| {
                path.is_some()
                    || body["session_id"].as_str().is_some_and(|session| {
                        closes.queued().is_some_and(|events| {
                            events
                                .iter()
                                .any(|e| e.path.is_some() && e.body["session_id"] == session)
                        })
                    })
            });
        closes
            .as_ref()
            .unwrap_or(self)
            .enqueue_here(event_id, body, error, path)
    }

    /// Under the lock the spill files that are ours are folded in first, then the event is added
    /// unless the folded set holds it, and the whole set is cut to 256, oldest first.
    /// `Ok(dropped)` counts those.
    fn enqueue_here(
        &self,
        event_id: &str,
        body: &Value,
        error: &Error,
        path: Option<Close>,
    ) -> Result<usize, String> {
        let mut pending = Pending {
            event_id: event_id.to_owned(),
            body: body.clone(),
            attempts: 0,
            last_error: Some(error.to_string().chars().take(200).collect()),
            path,
            queued_at: 0,
        };
        let _lock = match self.lock_file(".lock", LOCK_WAIT, ENQUEUE_FLOOR) {
            Ok(lock) => lock,
            Err(busy) if busy == BUSY => return self.spill(pending).map(|()| 0),
            Err(other) => return Err(other),
        };
        let mut queue = self
            .read()
            .ok_or("outbox is bound to another server or device")?;
        let folded = self.fold(&mut queue);
        // After the fold: a spilled copy of this event must count once, not twice, against the cap.
        if queue
            .events
            .iter()
            .any(|pending| pending.event_id == event_id)
        {
            if folded.is_empty() {
                return Ok(0);
            }
        } else {
            pending.queued_at = now_nanos();
            queue.events.push(pending);
            if path.is_some() {
                queue.version = CLOSE_VERSION;
            }
        }
        let dropped = cap(&mut queue);
        self.write(&queue)?;
        // A file that stays is skipped by the next fold, and replay waits until it is gone.
        self.remove_all(folded);
        Ok(dropped)
    }

    /// The lock stayed busy: the event gets a file of its own, written without the lock and
    /// renamed into place whole (`write_private`), so replay never sees half of it. Nothing is
    /// deleted here: the files may be another device's or a torn one, and the 256 cap is applied
    /// only when a locked fold merges them into the queue, so a spill overflow is temporary.
    fn spill(&self, mut pending: Pending) -> Result<(), String> {
        pending.queued_at = now_nanos();
        let queue = Queue {
            version: if pending.path.is_some() {
                CLOSE_VERSION
            } else {
                CAPTURE_VERSION
            },
            origin: self.origin.clone(),
            device: self.device.clone(),
            events: vec![pending],
        };
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(
            "{SPILL}{:020}-{}.json",
            queue.events[0].queued_at,
            std::process::id()
        ));
        let body = serde_json::to_vec(&queue).map_err(|error| error.to_string())?;
        write_private(&self.path.with_file_name(name), &body)
            .map_err(|error| format!("cannot write outbox spill file: {error}"))
    }

    /// The spill files, oldest first. Names sort by queue time; a `.tmp` left by a crash does not
    /// end in `.json` and is never read.
    fn spills(&self) -> Vec<PathBuf> {
        let mut prefix = self.path.file_name().unwrap_or_default().to_os_string();
        prefix.push(SPILL);
        let prefix = prefix.to_string_lossy().into_owned();
        let dir = self
            .path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut found: Vec<PathBuf> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".json"))
            })
            .collect();
        found.sort();
        found
    }

    /// The spill files that are ours; an unreadable, torn or foreign one is skipped and kept.
    fn spilled(&self) -> Vec<(PathBuf, Queue)> {
        self.spills()
            .into_iter()
            .filter_map(|path| Some((path.clone(), self.load(&path)?)))
            .collect()
    }

    /// Every event waiting, spilled ones included; `None` when the queue file is not ours.
    fn queued(&self) -> Option<Vec<Pending>> {
        let mut events = self.read()?.events;
        events.extend(
            self.spilled()
                .into_iter()
                .flat_map(|(_, queue)| queue.events),
        );
        Some(events)
    }

    /// Merges the spill files that are ours into `queue` by `queued_at` (a 0.1.20 entry counts as
    /// oldest), skipping an event the queue already holds. Returns the files merged; the caller
    /// removes them only after it has written `queue`.
    fn fold(&self, queue: &mut Queue) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for (file, spill) in self.spilled() {
            files.push(file);
            for pending in spill.events {
                if queue
                    .events
                    .iter()
                    .any(|queued| queued.event_id == pending.event_id)
                {
                    continue;
                }
                let at = queue
                    .events
                    .iter()
                    .position(|queued| queued.queued_at > pending.queued_at)
                    .unwrap_or(queue.events.len());
                if pending.path.is_some() {
                    queue.version = CLOSE_VERSION;
                }
                queue.events.insert(at, pending);
            }
        }
        files
    }

    /// Folds the spill files into `queue`, cuts it to 256 oldest first, writes it, and only then
    /// removes the files, so a crash between the two leaves an event in both and the next fold
    /// skips it. `false` when the write failed or a file stays: the caller must not send, since
    /// that event would go out again from the file.
    fn absorb(&self, queue: &mut Queue) -> bool {
        let files = self.fold(queue);
        if files.is_empty() {
            return true;
        }
        let dropped = cap(queue);
        if self.write(queue).is_err() {
            return false;
        }
        if dropped > 0 {
            eprintln!("cairn hook: outbox full; dropped {dropped} oldest request(s)");
        }
        self.remove_all(files)
    }

    /// `outbox.<device><suffix>.json` beside this queue file.
    fn device_file(&self, suffix: &str) -> Self {
        Self {
            path: self
                .path
                .with_file_name(format!("outbox.{}{suffix}.json", self.device)),
            origin: self.origin.clone(),
            device: self.device.clone(),
        }
    }

    /// The files replay sends after this one: the file beside it, where a 0.1.20 binary queues
    /// when this one holds a close, then the closes file (see `enqueue`).
    fn after(&self) -> Vec<Self> {
        let (beside, closes) = (self.device_file(""), self.device_file(".closes"));
        if self.path == closes.path {
            Vec::new()
        } else if self.path == beside.path {
            vec![closes]
        } else {
            vec![beside, closes]
        }
    }

    /// Every event waiting: this queue file and its spill files, then the files after it.
    fn waiting(&self) -> Option<Vec<Pending>> {
        let mut events = self.queued()?;
        for file in self.after() {
            events.extend(file.queued().unwrap_or_default());
        }
        Some(events)
    }

    pub(super) fn pending_session(&self, session_id: &str) -> bool {
        self.waiting().is_some_and(|events| {
            events
                .iter()
                .any(|entry| entry.body["session_id"] == session_id)
        })
    }

    pub(super) fn pending_close(&self, session_id: Option<&str>) -> bool {
        self.waiting().is_some_and(|events| {
            events.iter().any(|entry| {
                entry.path.is_some() && session_id.is_none_or(|id| entry.body["session_id"] == id)
            })
        })
    }

    fn health_path(&self) -> PathBuf {
        let digest = Sha256::digest(format!("{}\0{}", self.origin, self.device));
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{digest:x}.health"));
        self.path.with_file_name(name)
    }

    pub fn health(&self) -> Option<(usize, Option<HookError>)> {
        let _lock = self.lock(LOCK_WAIT).ok()?;
        let waiting = self.waiting()?;
        let depth = waiting
            .iter()
            .map(|pending| &pending.event_id)
            .collect::<HashSet<_>>()
            .len();
        let error = fs::read(self.health_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Some((depth, error))
    }

    pub fn failure(&self, error: &Error) {
        let class = match error {
            Error::Status { status: 409, .. } => return,
            Error::Status {
                status: 401 | 403, ..
            } => "auth",
            Error::Status { status, .. } if *status >= 500 => "server",
            Error::Request(message)
                if message.contains("invalid JSON") || message.contains("cannot read response") =>
            {
                "parse"
            }
            Error::Request(_) => "network",
            _ => "parse",
        };
        let Ok(_lock) = self.lock(LOCK_WAIT) else {
            return;
        };
        let error = HookError {
            class: class.into(),
            at: cairn_core::id::now_seconds(),
            nonce: cairn_core::id::new_id("err"),
        };
        if let Ok(body) = serde_json::to_vec(&error) {
            let _ = write_private(&self.health_path(), &body);
        }
    }

    pub fn clear_error(&self, sent: &Option<HookError>) {
        let Ok(_lock) = self.lock(LOCK_WAIT) else {
            return;
        };
        let stored: Option<HookError> = fs::read(self.health_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if stored == *sent && sent.is_some() {
            let _ = fs::remove_file(self.health_path());
        }
    }

    /// Best effort after a delivered capture: oldest first, at most 20 events, at most 2 s,
    /// skipping the event just sent. Never an error. The lock covers the read and the final
    /// write only; an event queued meanwhile stays, and one delivered twice is dropped by the
    /// server (same event id). Chat captures wait for a caller that confirmed chat support.
    pub fn replay(&self, config: &Config, agent: &str, chat_ok: bool) {
        if !self.replay_file(config, agent, chat_ok) {
            return;
        }
        for next in self.after() {
            if !next.replay_file(config, agent, chat_ok) {
                return;
            }
        }
    }

    /// `false` when a failed request or the budget stopped the replay, so the files after it wait.
    fn replay_file(&self, config: &Config, agent: &str, chat_ok: bool) -> bool {
        if !self.path.exists() && self.spills().is_empty() {
            return true;
        }
        // A close must be acknowledged before a second process replays past it.
        let Ok(_replay) = self.lock_file(".replay.lock", Duration::ZERO, Duration::ZERO) else {
            return true;
        };
        let batch: Vec<Pending> = {
            let Ok(_lock) = self.lock(Duration::ZERO) else {
                return true;
            };
            let Some(mut queue) = self.read() else {
                return true;
            };
            if !self.absorb(&mut queue) {
                return true;
            }
            queue
                .events
                .into_iter()
                .filter(|pending| {
                    chat_ok
                        || (pending.body["context"].get("chat").is_none()
                            && pending.body.get("chat").is_none())
                })
                .take(REPLAY_LIMIT)
                .collect()
        };
        let deadline = Instant::now() + REPLAY_BUDGET;
        let mut done = HashSet::new();
        let mut failed: Option<(String, String)> = None;
        let mut stopped = false;
        for pending in batch {
            let left = budget::network(deadline.saturating_duration_since(Instant::now()));
            if left.is_zero() {
                stopped = true;
                break;
            }
            let client = Client::identified(config.clone(), left, agent, ClientKind::Hook);
            let (depth, health) = self.health().unwrap_or_default();
            let mut body = pending.body;
            let path = if pending.path.is_some() {
                SESSION_END
            } else {
                body["outbox_depth"] = serde_json::json!(depth);
                if let Some(error) = &health {
                    body["hook_error_class"] = serde_json::json!(error.class);
                    body["hook_error_at"] = serde_json::json!(error.at);
                }
                OBSERVE
            };
            match client.post(path, &body) {
                Ok(_) => {
                    self.clear_error(&health);
                    done.insert(pending.event_id);
                }
                Err(error) => {
                    self.failure(&error);
                    match error {
                        Error::Status { status: 401, .. } => {
                            stopped = true;
                            break;
                        }
                        error if retryable(&error) => {
                            stopped = true;
                            if !budget::network(Duration::from_millis(20)).is_zero() {
                                failed = Some((
                                    pending.event_id,
                                    error.to_string().chars().take(200).collect(),
                                ));
                            }
                            break;
                        }
                        _ => {
                            done.insert(pending.event_id);
                        }
                    }
                }
            }
        }
        if done.is_empty() && failed.is_none() {
            return !stopped;
        }
        let Ok(_lock) = self.lock(LOCK_WAIT) else {
            return !stopped;
        };
        let Some(mut queue) = self.read() else {
            return !stopped;
        };
        queue.events.retain_mut(|pending| {
            if done.contains(&pending.event_id) {
                return false;
            }
            match &failed {
                Some((id, error)) if *id == pending.event_id => {
                    pending.attempts += 1;
                    pending.last_error = Some(error.clone());
                    pending.attempts < MAX_ATTEMPTS
                }
                _ => true,
            }
        });
        if queue.events.iter().all(|pending| pending.path.is_none()) {
            queue.version = CAPTURE_VERSION;
        }
        let _ = self.write(&queue);
        !stopped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enqueue_waits_for_a_busy_lock_even_when_the_hook_budget_is_spent() {
        let dir = std::env::temp_dir().join(format!("cairn-outbox-busy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let outbox = Outbox {
            path: dir.join("outbox.json"),
            origin: "http://127.0.0.1:1".to_owned(),
            device: "d".repeat(32),
        };
        let holder = outbox.lock(Duration::ZERO).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(holder);
        });
        budget::shorten(Duration::ZERO);
        let result = outbox.enqueue(
            "hk_a",
            &serde_json::json!({}),
            &Error::Request("x".into()),
            None,
        );
        release.join().unwrap();
        assert_eq!(result, Ok(0));
        assert_eq!(outbox.read().unwrap().events.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    fn outbox_in(name: &str) -> (Outbox, PathBuf) {
        let dir = std::env::temp_dir().join(format!("cairn-outbox-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let outbox = Outbox {
            path: dir.join("outbox.json"),
            origin: "http://127.0.0.1:1".to_owned(),
            device: "d".repeat(32),
        };
        (outbox, dir)
    }

    fn pending(id: &str, session: &str, close: bool) -> Pending {
        Pending {
            event_id: id.to_owned(),
            body: serde_json::json!({"session_id": session}),
            attempts: 0,
            last_error: None,
            path: close.then_some(Close::SessionEnd),
            queued_at: 0,
        }
    }

    #[test]
    fn a_busy_lock_spills_the_event_and_the_pending_checks_see_it() {
        let (outbox, dir) = outbox_in("spill");
        let _holder = outbox.lock(Duration::ZERO).unwrap();
        let started = Instant::now();
        let result = outbox.enqueue(
            "hk_a",
            &serde_json::json!({"session_id": "s1"}),
            &Error::Request("x".into()),
            None,
        );
        assert_eq!(result, Ok(0));
        assert!(started.elapsed() >= ENQUEUE_FLOOR);
        assert!(outbox.read().unwrap().events.is_empty());
        assert_eq!(outbox.spills().len(), 1);
        assert!(outbox.pending_session("s1"));
        assert!(!outbox.pending_close(Some("s1")));
        outbox
            .spill(pending("end_a", "s1", true))
            .expect("a close spills too");
        assert!(outbox.pending_close(Some("s1")));
        assert!(!outbox.pending_close(Some("s2")));
        let _ = fs::remove_dir_all(&dir);
    }

    fn queue_file(path: &Path, device: &str, events: Vec<Pending>) {
        let queue = Queue {
            version: CAPTURE_VERSION,
            origin: "http://127.0.0.1:1".to_owned(),
            device: device.to_owned(),
            events,
        };
        write_private(path, &serde_json::to_vec(&queue).unwrap()).unwrap();
    }

    fn at(queued_at: u64, event: Pending) -> Pending {
        Pending { queued_at, ..event }
    }

    #[test]
    fn spilling_never_deletes_another_devices_spill_or_a_torn_one() {
        let (outbox, dir) = outbox_in("spill-keep");
        let foreign = dir.join(format!("outbox.json{SPILL}{:020}-1.json", 1));
        queue_file(
            &foreign,
            &"e".repeat(32),
            vec![pending("other", "s", false)],
        );
        let torn = dir.join(format!("outbox.json{SPILL}{:020}-2.json", 2));
        fs::write(&torn, r#"{"version":3,"origin":"http://127.0.0.1:1","dev"#).unwrap();
        for i in 0..CAP + 5 {
            outbox
                .spill(pending(&format!("hk_{i:03}"), "s", false))
                .unwrap();
        }
        assert!(foreign.exists() && torn.exists(), "kept however many spill");
        assert_eq!(outbox.spilled().len(), CAP + 5, "an overflow is allowed");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_fold_over_the_cap_drops_the_oldest_of_the_queue_and_the_spills_together() {
        let (outbox, dir) = outbox_in("spill-cap");
        let old: Vec<Pending> = (0..CAP as u64)
            .map(|i| at(1000 + i, pending(&format!("old_{i:03}"), "s", false)))
            .collect();
        queue_file(&outbox.path, &outbox.device, old);
        for i in 0..=CAP {
            outbox
                .spill(pending(&format!("new_{i:03}"), "s", false))
                .unwrap();
        }
        assert_eq!(outbox.spilled().len(), CAP + 1, "no spill went missing");
        let mut queue = outbox.read().unwrap();
        assert!(outbox.absorb(&mut queue));
        let ids: Vec<&str> = queue.events.iter().map(|e| e.event_id.as_str()).collect();
        assert_eq!(ids.len(), CAP);
        assert_eq!(
            ids[0], "new_001",
            "the 256 old entries and new_000 went first"
        );
        assert_eq!(ids[CAP - 1], format!("new_{CAP:03}"));
        assert_eq!(outbox.read().unwrap().events.len(), CAP);
        assert!(outbox.spills().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_event_that_is_both_spilled_and_enqueued_counts_once_against_the_cap() {
        // The spill landed, the process died before remembering its hash, and the hook runs the
        // same event again with the lock free: 255 distinct events plus X is 256, not 257.
        let (outbox, dir) = outbox_in("dup-cap");
        let old: Vec<Pending> = (0..CAP as u64 - 1)
            .map(|i| at(1000 + i, pending(&format!("old_{i:03}"), "s", false)))
            .collect();
        queue_file(&outbox.path, &outbox.device, old);
        outbox.spill(pending("hk_x", "s", false)).unwrap();
        let again = |id: &str| {
            outbox
                .enqueue(
                    id,
                    &serde_json::json!({}),
                    &Error::Request("x".into()),
                    None,
                )
                .unwrap()
        };
        assert_eq!(again("hk_x"), 0, "X counts once");
        let queue = outbox.read().unwrap();
        assert_eq!(queue.events.len(), CAP);
        assert_eq!(
            queue.events[0].event_id, "old_000",
            "no unique capture lost"
        );
        assert_eq!(
            queue.events.iter().filter(|e| e.event_id == "hk_x").count(),
            1
        );
        assert!(outbox.spills().is_empty(), "the fold is still cleaned up");
        assert_eq!(again("hk_x"), 0, "a third time changes nothing");
        assert_eq!(again("hk_y"), 1, "a new event still drops the oldest");
        assert_eq!(outbox.read().unwrap().events[0].event_id, "old_001");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_enqueue_cuts_the_queue_and_the_older_spills_as_one_set() {
        let (outbox, dir) = outbox_in("enqueue-cap");
        let main: Vec<Pending> = (0..CAP as u64)
            .map(|i| at(1000 + i, pending(&format!("main_{i:03}"), "s", false)))
            .collect();
        queue_file(&outbox.path, &outbox.device, main);
        let spill = dir.join(format!("outbox.json{SPILL}{:020}-1.json", 5));
        queue_file(
            &spill,
            &outbox.device,
            vec![at(5, pending("spilled", "s", false))],
        );
        let dropped = outbox
            .enqueue(
                "hk_new",
                &serde_json::json!({}),
                &Error::Request("x".into()),
                None,
            )
            .unwrap();
        assert_eq!(dropped, 2, "the spill and the oldest main entry");
        let queue = outbox.read().unwrap();
        assert_eq!(queue.events.len(), CAP);
        assert_eq!(queue.events[0].event_id, "main_001");
        assert_eq!(queue.events[CAP - 1].event_id, "hk_new");
        assert!(!spill.exists(), "folded in, then removed");
        let _ = fs::remove_dir_all(&dir);
    }

    fn enqueue_one(outbox: &Outbox, id: &str, session: &str, close: bool) -> usize {
        outbox
            .enqueue(
                id,
                &serde_json::json!({"session_id": session}),
                &Error::Request("x".into()),
                close.then_some(Close::SessionEnd),
            )
            .unwrap()
    }

    #[test]
    fn a_queued_close_never_evicts_and_the_cap_drops_only_captures() {
        let (outbox, dir) = outbox_in("close-cap");
        let mut events = vec![at(1, pending("old_close", "gone", true))];
        events
            .extend((0..CAP as u64).map(|i| at(10 + i, pending(&format!("c_{i:03}"), "s", false))));
        queue_file(&outbox.path, &outbox.device, events);
        assert_eq!(
            enqueue_one(&outbox, "end_s", "s", true),
            0,
            "a close drops nothing"
        );
        let queue = outbox.read().unwrap();
        assert_eq!(queue.events.len(), CAP + 2);
        assert_eq!(queue.events[1].event_id, "c_000", "no capture was dropped");
        assert_eq!(queue.version, CLOSE_VERSION);
        assert_eq!(enqueue_one(&outbox, "c_new", "s", false), 1);
        let ids: Vec<String> = outbox
            .read()
            .unwrap()
            .events
            .into_iter()
            .map(|e| e.event_id)
            .collect();
        assert_eq!(ids[0], "old_close", "the oldest event is a close and stays");
        assert_eq!(ids[1], "c_001", "the oldest capture went");
        assert_eq!(ids.last().map(String::as_str), Some("c_new"));
        assert!(ids.contains(&"end_s".to_owned()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_depth_counts_each_event_id_once() {
        let (outbox, dir) = outbox_in("depth");
        queue_file(
            &outbox.path,
            &outbox.device,
            vec![
                at(1, pending("x", "s", false)),
                at(2, pending("y", "s", false)),
            ],
        );
        // A spill that could not be removed after its event was folded in.
        let copy = dir.join(format!("outbox.json{SPILL}{:020}-1.json", 1));
        queue_file(&copy, &outbox.device, vec![at(1, pending("x", "s", false))]);
        assert_eq!(outbox.health().unwrap().0, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_close_in_the_file_beside_the_outbox_goes_to_its_own_closes_file() {
        // The file beside the outbox is where a 0.1.20 client queues: it must stay version 3.
        let (main, dir) = outbox_in("closes");
        let beside = main.device_file("");
        enqueue_one(&beside, "cap_a", "s1", false);
        enqueue_one(&beside, "cap_b", "s2", false);
        enqueue_one(&beside, "end_1", "s1", true);
        enqueue_one(&beside, "cap_c", "s1", false);
        enqueue_one(&beside, "cap_d", "s2", false);
        let ids = |outbox: &Outbox| -> Vec<String> {
            outbox
                .read()
                .unwrap()
                .events
                .into_iter()
                .map(|e| e.event_id)
                .collect()
        };
        assert_eq!(ids(&beside), ["cap_a", "cap_b", "cap_d"]);
        assert_eq!(beside.read().unwrap().version, CAPTURE_VERSION);
        let closes = Outbox {
            path: dir.join(format!("outbox.{}.closes.json", beside.device)),
            origin: beside.origin.clone(),
            device: beside.device.clone(),
        };
        assert_eq!(
            ids(&closes),
            ["end_1", "cap_c"],
            "a later capture follows the close"
        );
        assert!(beside.pending_close(Some("s1")) && !beside.pending_close(Some("s2")));
        assert_eq!(beside.health().unwrap().0, 5);
        let _ = fs::remove_dir_all(&dir);
    }
}
