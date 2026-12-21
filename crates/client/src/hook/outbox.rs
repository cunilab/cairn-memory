//! The offline outbox (apps/docs/content/technical/hooks/index.md#outbox). Events that could not
//! be delivered wait in two files bound to one origin and device: the capture file
//! (`outbox.json`, or `outbox.<device>.json` when the main file belongs to another device),
//! which stays version 3 so a 0.1.20 client reads it, and `<capture file>.closes.json` (version
//! 4) for session closes, which 0.1.20 never opens. Replay merges both by `queued_at` into one
//! queue. A file lock is held only to read or write a file, never while a request is in flight.
//! An event that finds its lock busy goes to a spill file beside its target, written without the
//! lock; the next locked section folds the spill files in.

use super::{OBSERVE, SESSION_END, budget};
use crate::{Client, Config, Error, create_private_dir, write_private};
use cairn_core::account::ClientKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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
const BOUND: &str = "outbox is bound to another server or device";
/// `<target file name>.spill.<queued_at>-<pid>-<n>.json`: one event, written whole or not at all.
const SPILL: &str = ".spill.";
const CLOSES: &str = ".closes.json";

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
    /// Nanoseconds since the epoch when the event was durably queued; 0 for a 0.1.20 entry,
    /// which counts as oldest. Orders the two files and the spill files into one queue.
    #[serde(default)]
    queued_at: u64,
}

/// Strictly increasing within the process, so two events of one hook never share a stamp. A
/// wall clock that steps backwards can still reorder events queued within that step.
fn now_nanos() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_nanos()).ok())
        .unwrap_or(0);
    let mut last = LAST.load(Ordering::SeqCst);
    loop {
        let next = wall.max(last + 1);
        match LAST.compare_exchange_weak(last, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return next,
            Err(seen) => last = seen,
        }
    }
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

/// What a hook may print or store about a failed call: the status, a fixed category and a local
/// hint, never the server's own text, which can quote the request (capture content, a session
/// id). Transport errors are local text already.
pub(super) fn safe(error: &Error, config_path: Option<&Path>) -> String {
    let Error::Status { status, .. } = error else {
        return error.to_string();
    };
    match status {
        401 => format!("HTTP 401 (unauthorized); {}", crate::auth_hint(config_path)),
        403 => "HTTP 403 (forbidden); this device may not do this, see `cairn doctor`".to_owned(),
        429 => "HTTP 429 (rate limited)".to_owned(),
        400..=499 => format!("HTTP {status} (rejected)"),
        _ => format!("HTTP {status} (server error)"),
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

fn warn(message: &str) {
    eprintln!("cairn hook: {message}");
}

/// Creates `path` with `body`, whole, and never replaces a file already there
/// (`ErrorKind::AlreadyExists`): staged under another name, then linked into place.
fn write_new(path: &Path, body: &[u8]) -> std::io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".new");
    let staged = path.with_file_name(name);
    write_private(&staged, body)?;
    let linked = fs::hard_link(&staged, path);
    let _ = fs::remove_file(&staged);
    linked
}

/// Whether `name` is a spill file of the target whose name plus `SPILL` is `prefix`.
fn is_spill(name: &OsStr, prefix: &OsStr) -> bool {
    // Bytes, not a lossy copy: a name that is not UTF-8 must still find its own spills.
    let name = name.as_encoded_bytes();
    name.starts_with(prefix.as_encoded_bytes()) && name.ends_with(b".json")
}

/// The spill files that loaded as ours, each with its path.
type Spills = Vec<(PathBuf, Queue)>;

/// What a file on disk turned out to be: an absent file is an empty queue of ours.
enum Loaded {
    Ours(Queue),
    Foreign,
    Unreadable(String),
}

/// Merges the spill files into `queue` by `queued_at` (a 0.1.20 entry counts as oldest),
/// skipping an event the queue already holds, so a retry keeps its place and attempts. The
/// spills are ordered by their events' stamps, not their names, which differ by prefix: of two
/// copies of one event the earlier stamp is met first and kept. Returns the files merged; the
/// caller removes them only after it has written `queue`.
fn fold(queue: &mut Queue, spills: Vec<(PathBuf, Queue)>) -> Vec<PathBuf> {
    let (mut files, mut loose) = (Vec::new(), Vec::new());
    for (file, spill) in spills {
        files.push(file);
        loose.extend(spill.events);
    }
    loose.sort_by_key(|pending| pending.queued_at);
    for pending in loose {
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
        queue.events.insert(at, pending);
    }
    files
}

/// The two files as one queue: each keeps its own order, and the next entry is whichever head
/// was queued first (the capture file on a tie). An event id appears once.
fn merge(captures: Vec<Pending>, closes: Vec<Pending>) -> Vec<Pending> {
    let (mut captures, mut closes) = (
        captures.into_iter().peekable(),
        closes.into_iter().peekable(),
    );
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    loop {
        let capture_first = match (captures.peek(), closes.peek()) {
            (None, None) => break,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (Some(capture), Some(close)) => capture.queued_at <= close.queued_at,
        };
        let next = if capture_first {
            captures.next()
        } else {
            closes.next()
        };
        if let Some(next) = next
            && seen.insert(next.event_id.clone())
        {
            merged.push(next);
        }
    }
    merged
}

/// One prefix of the merged queue, at most `REPLAY_LIMIT`. A chat entry waits for a caller that
/// confirmed chat support, and so does everything later of its session: a close never goes ahead
/// of a capture that could not be sent.
fn select(events: Vec<Pending>, chat_ok: bool) -> Vec<Pending> {
    let mut held = HashSet::new();
    let mut batch = Vec::new();
    for pending in events {
        let session = pending.body["session_id"].as_str().map(str::to_owned);
        let chat =
            pending.body["context"].get("chat").is_some() || pending.body.get("chat").is_some();
        if (chat && !chat_ok) || session.as_ref().is_some_and(|id| held.contains(id)) {
            held.extend(session);
        } else if batch.len() < REPLAY_LIMIT {
            batch.push(pending);
        } else {
            break;
        }
    }
    batch
}

/// The capture file (`closes == false`) or the closes file of one origin and device.
#[derive(Clone)]
pub struct Outbox {
    path: PathBuf,
    origin: String,
    device: String,
    closes: bool,
    /// Set when the main file cannot be read, so its owner is unknown: this is then the device
    /// file's pair, used only for holding spills. Nothing is written into main or its names, and
    /// nothing is sent, until main can be read again.
    uncertain: Option<String>,
}

impl Outbox {
    /// `$CAIRN_OUTBOX` or `<config_dir>/outbox.json`; a readable queue bound to another origin or
    /// device is left alone and `outbox.<device>.json` beside it is used instead. `None` when that
    /// one is foreign too. A main file that cannot be read or is no queue has an unknown owner: it
    /// is neither claimed nor skipped for good. The device file's pair is returned with
    /// `uncertain` set, so new work waits in holding spills named with this device's digest and
    /// nothing is sent; whichever pair is selected once main reads again folds those spills.
    pub fn open(config: &Config, config_dir: &Path) -> Option<Self> {
        let digest = Sha256::digest(format!("cairn-outbox-v3\0{}", config.token));
        let device = format!("{digest:x}")[..32].to_owned();
        let main = match std::env::var_os("CAIRN_OUTBOX").filter(|value| !value.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => config_dir.join("outbox.json"),
        };
        let alternative = main.with_file_name(format!("outbox.{device}.json"));
        let at = |path| Self {
            path,
            origin: config.url.clone(),
            device: device.clone(),
            closes: false,
            uncertain: None,
        };
        let (main, alternative) = (at(main), at(alternative));
        let device_file = |uncertain| {
            (!matches!(alternative.load(&alternative.path), Loaded::Foreign)).then(|| Self {
                uncertain,
                ..alternative.clone()
            })
        };
        match main.load(&main.path) {
            Loaded::Ours(_) => Some(main),
            Loaded::Foreign => device_file(None),
            Loaded::Unreadable(message) => device_file(Some(message)),
        }
    }

    /// The closes file next to this capture file.
    fn closes_side(&self) -> Self {
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(CLOSES);
        Self {
            path: self.path.with_file_name(name),
            closes: true,
            ..self.clone()
        }
    }

    /// This file under the device's holding name, `outbox.<device>.json` (plus `.closes.json`):
    /// a name only this device can own, scanned by every file pair this device may select.
    fn held(&self) -> Self {
        let mut name = OsString::from(format!("outbox.{}.json", self.device));
        if self.closes {
            name.push(CLOSES);
        }
        Self {
            path: self.path.with_file_name(name),
            ..self.clone()
        }
    }

    /// Whether this capture file exists and is ours: only then may spills carry its name.
    fn bound(&self) -> bool {
        fs::metadata(&self.path).is_ok() && matches!(self.load(&self.path), Loaded::Ours(_))
    }

    fn version(&self) -> u32 {
        if self.closes {
            CLOSE_VERSION
        } else {
            CAPTURE_VERSION
        }
    }

    fn empty(&self) -> Queue {
        Queue {
            version: self.version(),
            origin: self.origin.clone(),
            device: self.device.clone(),
            events: Vec::new(),
        }
    }

    /// Removes every file; the error names each one that stays and the OS error but nothing
    /// of the request. A file already gone is fine. What stays is also written to the marker
    /// `cairn doctor` reads (basename and error category only), and a clean pass removes it.
    fn remove_all(&self, files: Vec<PathBuf>) -> Result<(), String> {
        let stays: Vec<(String, String, String)> = files
            .into_iter()
            .filter_map(|file| {
                let error = fs::remove_file(&file).err()?;
                (error.kind() != std::io::ErrorKind::NotFound).then(|| {
                    let name = file.file_name().unwrap_or_default().to_string_lossy();
                    (
                        name.into_owned(),
                        error.kind().to_string(),
                        error.to_string(),
                    )
                })
            })
            .collect();
        if stays.is_empty() {
            let _ = fs::remove_file(self.stuck_path());
            return Ok(());
        }
        let marker: Vec<(&String, &String)> =
            stays.iter().map(|(name, kind, _)| (name, kind)).collect();
        if let Ok(body) = serde_json::to_vec(&marker) {
            let _ = write_private(&self.stuck_path(), &body);
        }
        Err(stays
            .iter()
            .map(|(name, _, error)| {
                format!("cannot remove outbox file {name} ({error}); it blocks the replay until it is gone")
            })
            .collect::<Vec<_>>()
            .join("; "))
    }

    /// `<file>.stuck`: the spill files that were folded in but could not be removed.
    fn stuck_path(&self) -> PathBuf {
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(".stuck");
        self.path.with_file_name(name)
    }

    /// The queue on disk; `None` when it is not ours or cannot be read.
    fn read(&self) -> Option<Queue> {
        match self.load(&self.path) {
            Loaded::Ours(queue) => Some(queue),
            _ => None,
        }
    }

    /// Only a file that is really absent is an empty queue. One that is another origin's or
    /// device's is `Foreign`; one that cannot be read or has the wrong version or kind for this
    /// side is `Unreadable`.
    fn load(&self, path: &Path) -> Loaded {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Loaded::Ours(self.empty());
            }
            Err(error) => {
                return Loaded::Unreadable(format!(
                    "cannot read outbox file {name} ({})",
                    error.kind()
                ));
            }
        };
        let mut queue: Queue = match serde_json::from_str(&text) {
            Ok(queue) => queue,
            // Never the serde message: it can quote the request text it choked on.
            Err(error) => {
                let category = match error.classify() {
                    serde_json::error::Category::Io => "io",
                    serde_json::error::Category::Syntax => "syntax",
                    serde_json::error::Category::Data => "data",
                    serde_json::error::Category::Eof => "unexpected end",
                };
                return Loaded::Unreadable(format!(
                    "outbox file {name} is unreadable ({category} error at line {} column {})",
                    error.line(),
                    error.column()
                ));
            }
        };
        if queue.origin != self.origin || queue.device != self.device {
            return Loaded::Foreign;
        }
        if queue.version != self.version()
            || queue
                .events
                .iter()
                .any(|event| event.path.is_some() != self.closes)
        {
            return Loaded::Unreadable(format!(
                "outbox file {name} has an unexpected version or kind"
            ));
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
        Loaded::Ours(queue)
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

    /// The capture-file lock, then the closes-file lock without waiting, always in that order.
    /// When the second is busy the first is released and retried until `wait` is spent.
    fn lock_both(&self, wait: Duration) -> Result<(File, File), String> {
        let started = Instant::now();
        loop {
            let first = self.lock(wait.saturating_sub(started.elapsed()))?;
            match self.closes_side().lock(Duration::ZERO) {
                Ok(second) => return Ok((first, second)),
                Err(_) if started.elapsed() < wait => {
                    drop(first);
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(busy) => return Err(busy),
            }
        }
    }

    fn write(&self, queue: &Queue) -> Result<(), String> {
        let body = serde_json::to_vec(queue).map_err(|error| error.to_string())?;
        write_private(&self.path, &body).map_err(|error| format!("cannot write outbox: {error}"))
    }

    /// Creates the empty version 3 capture file if there is none, so a close written first keeps
    /// the device on this file pair: another device cannot claim the main file meanwhile.
    fn bind(&self) -> Result<(), String> {
        if self.path.exists() {
            return Ok(());
        }
        if let Some(dir) = self.path.parent() {
            create_private_dir(dir)
                .map_err(|error| format!("cannot create outbox directory: {error}"))?;
        }
        let body = serde_json::to_vec(&self.empty()).map_err(|error| error.to_string())?;
        match write_new(&self.path, &body) {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
                Err(format!("cannot write outbox: {error}"))
            }
            _ => Ok(()),
        }
    }

    /// Appends one event: a capture to the capture file, a close to the closes file. Under the
    /// target's lock its spill files are folded in first, then the event is added unless either
    /// file or their spills already hold its id, and the captures are cut to 256, oldest first.
    /// `Ok(dropped)` counts those. Anything of this device that cannot be read is warned about and
    /// the event goes to a fresh spill file instead, so it is never lost nor placed blindly.
    pub fn enqueue(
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
            last_error: Some(safe(error, None)),
            path,
            queued_at: 0,
        };
        let (target, other) = if path.is_some() {
            (self.closes_side(), self.clone())
        } else {
            (self.clone(), self.closes_side())
        };
        if let Some(message) = &self.uncertain {
            warn(message);
            return target.spill(pending).map(|()| 0);
        }
        // A spill carries the target's own name only while the capture file is bound to this
        // device; otherwise the device's holding name, which no other device owns and every
        // file pair of this device scans, so a later token change cannot strand it.
        let spill = |pending: Pending| {
            let file = if self.bound() {
                target.clone()
            } else {
                target.held()
            };
            file.spill(pending).map(|()| 0)
        };
        if path.is_some() && !self.path.exists() {
            // Bind under the capture lock, so no two first closes share a staging name.
            match self.lock_file(".lock", LOCK_WAIT, ENQUEUE_FLOOR) {
                Ok(_lock) => self.bind()?,
                Err(message) => {
                    if message != BUSY {
                        warn(&message);
                    }
                    return spill(pending);
                }
            }
        }
        // Any lock that cannot be taken, busy or not, sends the event to a spill file: it is
        // written without the lock and folded by the next locked section.
        let _lock = match target.lock_file(".lock", LOCK_WAIT, ENQUEUE_FLOOR) {
            Ok(lock) => lock,
            Err(message) => {
                if message != BUSY {
                    warn(&message);
                }
                return spill(pending);
            }
        };
        let (mut queue, spills) = match target.gather() {
            Ok(gathered) => gathered,
            Err(message) if message == BOUND => return Err(message),
            Err(message) => {
                warn(&message);
                return spill(pending);
            }
        };
        let folded = fold(&mut queue, spills);
        let known = |events: &[Pending]| events.iter().any(|queued| queued.event_id == event_id);
        // After the fold: a spilled copy of this event counts once, not twice, against the cap.
        if known(&queue.events) || known(&other.scan().0) {
            if folded.is_empty() {
                return Ok(0);
            }
        } else {
            pending.queued_at = now_nanos();
            queue.events.push(pending);
        }
        let dropped = cap(&mut queue);
        target.write(&queue)?;
        // A file that stays is skipped by the next fold, and replay waits until it is gone.
        if let Err(message) = target.remove_all(folded) {
            warn(&message);
        }
        Ok(dropped)
    }

    /// The lock stayed busy, or something of this device is unreadable: the event gets a file
    /// of its own, written without the lock and linked into place whole, never over another
    /// file. Nothing is deleted here: the files may be another device's or a broken one, and the
    /// 256 cap is applied only when a locked fold merges them into the queue.
    fn spill(&self, mut pending: Pending) -> Result<(), String> {
        pending.queued_at = now_nanos();
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(
            "{SPILL}{:020}-{}-{}.json",
            pending.queued_at,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let mut queue = self.empty();
        queue.events.push(pending);
        let body = serde_json::to_vec(&queue).map_err(|error| error.to_string())?;
        write_new(&self.path.with_file_name(name), &body)
            .map_err(|error| format!("cannot write outbox spill file: {error}"))
    }

    /// The spill files of this file, oldest first: those named after it, and those named after
    /// this device's own file pair, which no other device can own. The second kind is where new
    /// work waits while main is unreadable, so whichever pair is selected later folds it. Names
    /// sort by queue time; a `.tmp` or `.new` left by a crash does not end in `.json` and is never
    /// read. `Err` when the directory cannot be listed; a missing directory has no spill files.
    fn spills(&self) -> Result<Vec<PathBuf>, String> {
        let own = self.path.file_name().unwrap_or_default().to_os_string();
        let holding = self
            .held()
            .path
            .file_name()
            .unwrap_or_default()
            .to_os_string();
        let prefixes: Vec<OsString> = [own, holding]
            .into_iter()
            .map(|mut name| {
                name.push(SPILL);
                name
            })
            .collect();
        let dir = self
            .path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let cannot =
            |error: std::io::Error| format!("cannot list the outbox directory ({})", error.kind());
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(cannot(error)),
        };
        let mut found = Vec::new();
        for entry in entries {
            let path = entry.map_err(cannot)?.path();
            if path
                .file_name()
                .is_some_and(|name| prefixes.iter().any(|prefix| is_spill(name, prefix)))
            {
                found.push(path);
            }
        }
        found.sort();
        Ok(found)
    }

    /// The spill files that are ours and what could not be read; a foreign one is skipped and
    /// kept. `Err` when the directory cannot be listed.
    fn spill_scan(&self) -> Result<(Spills, Vec<String>), String> {
        let (mut ours, mut problems) = (Vec::new(), Vec::new());
        for path in self.spills()? {
            match self.load(&path) {
                Loaded::Ours(queue) => ours.push((path, queue)),
                Loaded::Foreign => {}
                Loaded::Unreadable(message) => problems.push(message),
            }
        }
        Ok((ours, problems))
    }

    /// The spill files that are ours; an unreadable one is an error: it may hold work of any
    /// session.
    fn spilled(&self) -> Result<Vec<(PathBuf, Queue)>, String> {
        let (ours, problems) = self.spill_scan()?;
        match problems.into_iter().next() {
            Some(message) => Err(message),
            None => Ok(ours),
        }
    }

    /// The file and its spill files, for a locked section; `Err` when either cannot be used.
    fn gather(&self) -> Result<(Queue, Vec<(PathBuf, Queue)>), String> {
        let queue = match self.load(&self.path) {
            Loaded::Ours(queue) => queue,
            Loaded::Foreign => return Err(BOUND.to_owned()),
            Loaded::Unreadable(message) => return Err(message),
        };
        Ok((queue, self.spilled()?))
    }

    /// Folds the spill files into the file, cuts the captures to 256 oldest first, writes it, and
    /// only then removes the files, so a crash between the two leaves an event in both and the
    /// next fold skips it. `Err` when anything cannot be read, written or removed: the caller
    /// must not send, since a stuck event would go out again from its file.
    fn absorb(&self) -> Result<Queue, String> {
        let (queue, spills) = self.gather()?;
        self.absorb_gathered(queue, spills)
    }

    /// `absorb` on a queue and spill list the caller already gathered under the lock.
    fn absorb_gathered(
        &self,
        mut queue: Queue,
        spills: Vec<(PathBuf, Queue)>,
    ) -> Result<Queue, String> {
        let files = fold(&mut queue, spills);
        if !files.is_empty() {
            let dropped = cap(&mut queue);
            self.write(&queue)?;
            if dropped > 0 {
                warn(&format!("outbox full; dropped {dropped} oldest request(s)"));
            }
        }
        self.remove_all(files)?;
        Ok(queue)
    }

    /// The events of this file and its spill files that can be read, and what cannot. A foreign
    /// file is left alone and is no problem.
    fn scan(&self) -> (Vec<Pending>, Vec<String>) {
        let (mut events, mut problems) = (Vec::new(), Vec::new());
        match self.load(&self.path) {
            Loaded::Ours(queue) => events.extend(queue.events),
            Loaded::Foreign => {}
            Loaded::Unreadable(message) => problems.push(message),
        }
        // One spill that cannot be read must not hide the others.
        match self.spill_scan() {
            Ok((spills, more)) => {
                events.extend(spills.into_iter().flat_map(|(_, queue)| queue.events));
                problems.extend(more);
            }
            Err(message) => problems.push(message),
        }
        (events, problems)
    }

    /// Every event waiting in both files and their spill files, and what could not be read.
    fn waiting(&self) -> (Vec<Pending>, Vec<String>) {
        let (mut events, mut problems) = self.scan();
        let (more, also) = self.closes_side().scan();
        events.extend(more);
        problems.extend(also);
        // An unreadable main is unknown work.
        problems.extend(self.uncertain.clone());
        (events, problems)
    }

    /// Provably nothing here: the file is absent (not merely unreadable) and no spill file exists.
    fn absent(&self) -> bool {
        matches!(fs::metadata(&self.path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
            && self.spills().is_ok_and(|spills| spills.is_empty())
    }

    /// Whether an event matching `matches` waits. Unreadable work is unknown, and unknown counts
    /// as waiting, with a warning that names the file. The reads run under both locks, capture
    /// first and never waiting: a fold in flight can hide a queued event between two reads, so a
    /// busy lock counts as waiting too. Both are released before this returns, so before any POST.
    fn any_waiting(&self, matches: impl Fn(&Pending) -> bool) -> bool {
        let locks = self
            .lock(Duration::ZERO)
            .and_then(|first| Ok((first, self.closes_side().lock(Duration::ZERO)?)));
        // A lock that cannot be taken, busy or not, may hide a fold in flight: that is pending.
        // The one exception keeps live delivery in a read-only folder: nothing queued at all.
        if let Err(message) = &locks
            && (message == BUSY || !(self.absent() && self.closes_side().absent()))
        {
            if message != BUSY {
                warn(message);
            }
            return true;
        }
        let (events, problems) = self.waiting();
        drop(locks);
        problems.iter().for_each(|message| warn(message));
        !problems.is_empty() || events.iter().any(matches)
    }

    pub(super) fn pending_session(&self, session_id: &str) -> bool {
        self.any_waiting(|entry| entry.body["session_id"] == session_id)
    }

    pub(super) fn pending_close(&self, session_id: Option<&str>) -> bool {
        self.any_waiting(|entry| {
            entry.path.is_some() && session_id.is_none_or(|id| entry.body["session_id"] == id)
        })
    }

    /// What blocks this outbox, one sentence each, for `cairn doctor`. It reads and probes only:
    /// no file is created, waited for or deleted, and nothing names request data.
    /// - Files that cannot be read (basename and error category): nothing queued is sent and live
    ///   captures wait in new spill files, until the file is fixed or removed.
    /// - A lock held right now: replay and live captures wait for it, nothing to fix.
    /// - A folded spill file that could not be removed: replay stops until it is gone.
    pub fn blocked(&self) -> Vec<String> {
        let mut said = Vec::new();
        let unreadable = self.waiting().1;
        if !unreadable.is_empty() {
            said.push(format!(
                "{}. Nothing queued is sent, and live captures wait in new spill files instead of being sent, until the file is fixed or removed",
                unreadable.join("; ")
            ));
        }
        said.extend(self.lock_problems());
        for side in [self.clone(), self.closes_side()] {
            let stuck = fs::read(side.stuck_path())
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Vec<(String, String)>>(&bytes).ok());
            if let Some(stuck) = stuck {
                for (name, kind) in stuck {
                    said.push(format!(
                        "outbox file {name} was folded in but cannot be removed ({kind}); nothing queued is sent until it is gone"
                    ));
                }
            }
        }
        said
    }

    /// The existing lock files that are held right now or cannot be opened the way their writer
    /// opens them. Each is opened for writing, as `lock_file` does, and shared try-locked: never
    /// waits, never creates a file. A lock that cannot be opened stops every writer and the
    /// replay, which a read-only probe would not see.
    fn lock_problems(&self) -> Vec<String> {
        let closes = self.closes_side();
        [(self, ".lock"), (self, ".replay.lock"), (&closes, ".lock")]
            .into_iter()
            .filter_map(|(side, suffix)| {
                let mut name = side.path.file_name().unwrap_or_default().to_os_string();
                name.push(suffix);
                let name = name.to_string_lossy().into_owned();
                match OpenOptions::new()
                    .write(true)
                    .open(side.path.with_file_name(&name))
                {
                    Ok(file) => matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
                        .then(|| format!("outbox lock {name} is busy: another process holds it, so nothing queued is sent while it does and live captures wait in new spill files; it clears when that process exits")),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                    Err(error) => Some(format!("outbox lock {name} is not writable ({}): nothing queued is sent and new work waits in spill files until its permissions allow writing, or it is removed while no cairn hook runs", error.kind())),
                }
            })
            .collect()
    }

    fn health_path(&self) -> PathBuf {
        let digest = Sha256::digest(format!("{}\0{}", self.origin, self.device));
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{digest:x}.health"));
        self.path.with_file_name(name)
    }

    pub fn health(&self) -> Option<(usize, Option<HookError>)> {
        let _lock = self.lock(LOCK_WAIT).ok()?;
        let depth = self
            .waiting()
            .0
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

    /// Both files locked in order, the spill files folded in, and one prefix of the merged queue.
    fn snapshot(&self, chat_ok: bool) -> Result<Vec<Pending>, String> {
        self.snapshot_with(chat_ok, || {}, || {})
    }

    /// `checked` runs after the close spills are listed and before they are folded; `between`
    /// runs after both folds and before the capture spills are checked again. Each is a window in
    /// which a spill writer, which no lock excludes, can publish.
    fn snapshot_with(
        &self,
        chat_ok: bool,
        checked: impl FnOnce(),
        between: impl FnOnce(),
    ) -> Result<Vec<Pending>, String> {
        if let Some(message) = &self.uncertain {
            return Err(message.clone());
        }
        let _locks = self.lock_both(Duration::ZERO)?;
        let captures = self.absorb()?;
        let closes = self.closes_side();
        // Folding a close spill creates the closes file; the capture file must already be ours,
        // or a later token could claim main and strand that file. Same binding as `enqueue`,
        // under the capture lock held here; an empty snapshot binds nothing. The list checked here
        // is the list folded: a close spill that arrives later waits for the next replay.
        let (closes_queue, close_spills) = closes.gather()?;
        if !self.path.exists() && !close_spills.is_empty() {
            self.bind()?;
        }
        checked();
        let closes = closes.absorb_gathered(closes_queue, close_spills)?;
        between();
        // No lock excludes a spill writer. A capture that ran out of lock wait can publish after
        // the capture fold, and its session can then end and publish a close spill that the
        // close fold takes: a close without its earlier capture. A stable snapshot sees no new
        // capture spill; if one is there (or unreadable), send nothing this time.
        let (late, problems) = self.spill_scan()?;
        if let Some(message) = problems.into_iter().next() {
            return Err(message);
        }
        if !late.is_empty() {
            return Err(BUSY.to_owned());
        }
        Ok(select(merge(captures.events, closes.events), chat_ok))
    }

    /// Best effort after a delivered capture: the merged queue oldest first, at most 20 events,
    /// at most 2 s, skipping the event just sent. Never an error. A `.replay.lock` is held across
    /// the whole replay; the file locks cover the snapshot and the final write only, never a
    /// request, so an event queued meanwhile stays, and one delivered twice is dropped by the
    /// server (same event id). If either file, a spill file or the locks cannot be used, nothing
    /// is sent. `true` when a busy lock stopped it before it sent anything, so the caller may try
    /// once more later in the same hook.
    pub fn replay(&self, config: &Config, agent: &str, chat_ok: bool) -> bool {
        let idle = |side: &Self| {
            !side.path.exists() && side.spills().is_ok_and(|spills| spills.is_empty())
        };
        if idle(self) && idle(&self.closes_side()) {
            return false;
        }
        // A close must be acknowledged before a second process replays past it.
        let _replay = match self.lock_file(".replay.lock", Duration::ZERO, Duration::ZERO) {
            Ok(lock) => lock,
            Err(message) => return message == BUSY,
        };
        let batch = match self.snapshot(chat_ok) {
            Ok(batch) => batch,
            Err(message) => {
                if message != BUSY {
                    warn(&message);
                }
                return message == BUSY;
            }
        };
        let deadline = Instant::now() + REPLAY_BUDGET;
        let mut done = HashSet::new();
        let mut failed: Option<(String, String)> = None;
        for pending in batch {
            // The health read can wait for a lock: the time left is taken after it.
            let (depth, health) = self.health().unwrap_or_default();
            let left = budget::network(deadline.saturating_duration_since(Instant::now()));
            if left.is_zero() {
                break;
            }
            let client = Client::identified(config.clone(), left, agent, ClientKind::Hook);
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
                        Error::Status {
                            status: 401 | 403, ..
                        } => break,
                        error if retryable(&error) => {
                            if !budget::network(Duration::from_millis(20)).is_zero() {
                                failed = Some((pending.event_id, safe(&error, None)));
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
            return false;
        }
        // Reread both files under their locks and apply only what was acknowledged, so an event
        // another client queued during the requests is kept.
        let Ok(_locks) = self.lock_both(LOCK_WAIT) else {
            return false;
        };
        for side in [self.clone(), self.closes_side()] {
            let Some(mut queue) = side.read() else {
                continue;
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
            let _ = side.write(&queue);
        }
        false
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
            closes: false,
            uncertain: None,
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
            closes: false,
            uncertain: None,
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
        let holder = outbox.lock(Duration::ZERO).unwrap();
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
        assert_eq!(outbox.spills().unwrap().len(), 1);
        drop(holder);
        assert!(outbox.pending_session("s1"));
        assert!(!outbox.pending_close(Some("s1")));
        outbox
            .closes_side()
            .spill(pending("end_a", "s1", true))
            .expect("a close spills to the closes file's own spills");
        assert!(outbox.pending_close(Some("s1")));
        assert!(!outbox.pending_close(Some("s2")));
        let _ = fs::remove_dir_all(&dir);
    }

    fn queue_file(path: &Path, device: &str, events: Vec<Pending>) {
        let queue = Queue {
            version: if events.iter().any(|e| e.path.is_some()) {
                CLOSE_VERSION
            } else {
                CAPTURE_VERSION
            },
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
        assert_eq!(
            outbox.spills().unwrap().len(),
            CAP + 7,
            "an overflow is allowed"
        );
        assert!(outbox.spilled().is_err(), "the torn file is unknown work");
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
        assert_eq!(
            outbox.spilled().unwrap().len(),
            CAP + 1,
            "no spill went missing"
        );
        let queue = outbox.absorb().unwrap();
        let ids: Vec<&str> = queue.events.iter().map(|e| e.event_id.as_str()).collect();
        assert_eq!(ids.len(), CAP);
        assert_eq!(
            ids[0], "new_001",
            "the 256 old entries and new_000 went first"
        );
        assert_eq!(ids[CAP - 1], format!("new_{CAP:03}"));
        assert_eq!(outbox.read().unwrap().events.len(), CAP);
        assert!(outbox.spills().unwrap().is_empty());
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
        assert!(
            outbox.spills().unwrap().is_empty(),
            "the fold is still cleaned up"
        );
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

    fn closes_file(outbox: &Outbox) -> Outbox {
        let mut name = outbox.path.file_name().unwrap().to_os_string();
        name.push(".closes.json");
        Outbox {
            path: outbox.path.with_file_name(name),
            origin: outbox.origin.clone(),
            device: outbox.device.clone(),
            closes: true,
            uncertain: None,
        }
    }

    fn ids(outbox: &Outbox) -> Vec<String> {
        outbox
            .read()
            .unwrap()
            .events
            .into_iter()
            .map(|e| e.event_id)
            .collect()
    }

    #[test]
    fn a_close_goes_to_its_own_file_and_the_capture_file_stays_version_3() {
        let (outbox, dir) = outbox_in("own-file");
        enqueue_one(&outbox, "cap_a", "s1", false);
        enqueue_one(&outbox, "end_1", "s1", true);
        enqueue_one(&outbox, "cap_b", "s1", false);
        let captures = outbox.read().unwrap();
        assert_eq!(captures.version, CAPTURE_VERSION);
        assert_eq!(ids(&outbox), ["cap_a", "cap_b"]);
        let closes = closes_file(&outbox).read().unwrap();
        assert_eq!(closes.version, CLOSE_VERSION);
        assert_eq!(closes.events.len(), 1);
        let (a, e, b) = (
            captures.events[0].queued_at,
            closes.events[0].queued_at,
            captures.events[1].queued_at,
        );
        assert!(
            a < e && e < b,
            "a resumed capture is stamped after the close"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_first_close_binds_the_device_with_an_empty_version_3_capture_file() {
        let (outbox, dir) = outbox_in("bind");
        assert!(!outbox.path.exists());
        enqueue_one(&outbox, "end_1", "s1", true);
        let bound = outbox.read().unwrap();
        assert!(outbox.path.exists(), "the capture file exists");
        assert_eq!(bound.version, CAPTURE_VERSION);
        assert!(bound.events.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn closes_never_evict_and_the_cap_drops_only_captures() {
        let (outbox, dir) = outbox_in("close-cap");
        queue_file(
            &closes_file(&outbox).path,
            &outbox.device,
            vec![at(1, pending("old_close", "gone", true))],
        );
        let captures: Vec<Pending> = (0..CAP as u64)
            .map(|i| at(10 + i, pending(&format!("c_{i:03}"), "s", false)))
            .collect();
        queue_file(&outbox.path, &outbox.device, captures);
        assert_eq!(enqueue_one(&outbox, "end_s", "s", true), 0);
        assert_eq!(ids(&outbox).len(), CAP, "the capture file is untouched");
        assert_eq!(ids(&closes_file(&outbox)), ["old_close", "end_s"]);
        assert_eq!(enqueue_one(&outbox, "c_new", "s", false), 1);
        assert_eq!(ids(&outbox)[0], "c_001", "the oldest capture went");
        assert_eq!(ids(&closes_file(&outbox)).len(), 2, "no close went");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_retried_capture_keeps_its_place_and_attempts_and_evicts_nothing_when_full() {
        let (outbox, dir) = outbox_in("retry");
        let mut events: Vec<Pending> = (0..CAP as u64)
            .map(|i| at(1000 + i, pending(&format!("c_{i:03}"), "s", false)))
            .collect();
        events[100].attempts = 3;
        queue_file(&outbox.path, &outbox.device, events);
        assert_eq!(enqueue_one(&outbox, "c_100", "s", false), 0);
        let queue = outbox.read().unwrap();
        assert_eq!(queue.events.len(), CAP);
        assert_eq!(queue.events[0].event_id, "c_000", "nothing was evicted");
        assert_eq!(queue.events[100].event_id, "c_100");
        assert_eq!(queue.events[100].attempts, 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_capture_spill_fails_closed_and_the_new_event_is_kept_in_a_new_spill() {
        let (outbox, dir) = outbox_in("torn");
        let torn = dir.join(format!("outbox.json{SPILL}{:020}-2.json", 2));
        fs::write(&torn, r#"{"version":3,"origin":"http://127.0.0.1:1","dev"#).unwrap();
        assert!(
            outbox.pending_session("nobody"),
            "unknown work counts as pending"
        );
        assert!(outbox.pending_close(None));
        assert_eq!(enqueue_one(&outbox, "cap_a", "s1", false), 0);
        assert_eq!(
            outbox.spills().unwrap().len(),
            2,
            "the torn file and a fresh spill"
        );
        assert!(outbox.read().unwrap().events.is_empty());
        assert!(torn.exists(), "never deleted");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn spills_written_in_a_tight_loop_never_overwrite_each_other() {
        let (outbox, dir) = outbox_in("unique");
        for i in 0..300 {
            outbox
                .spill(pending(&format!("hk_{i:03}"), "s", false))
                .unwrap();
        }
        assert_eq!(outbox.spills().unwrap().len(), 300);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_first_close_creates_a_missing_outbox_directory_too() {
        let (outbox, dir) = outbox_in("bind-dir");
        let nested = Outbox {
            path: dir.join("new").join("outbox.json"),
            ..outbox
        };
        enqueue_one(&nested, "end_1", "s1", true);
        assert!(nested.path.exists());
        assert_eq!(ids(&nested.closes_side()), ["end_1"]);
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- Batch 14: fixes for the batch 13 review ----

    const TORN: &str = r#"{"version":3,"origin":"http://127.0.0.1:1","dev"#;

    #[test]
    fn a_pending_check_counts_a_busy_lock_as_pending_and_frees_both_locks() {
        // A fold runs under the capture lock (or the closes lock): the files can look empty
        // between its steps, so the check must not trust a read taken while either is held.
        let (outbox, dir) = outbox_in("pending-lock");
        assert!(!outbox.pending_session("s1"), "nothing waits, no lock held");
        assert!(!outbox.pending_close(None));
        drop(outbox.lock_both(Duration::ZERO).unwrap());
        let fold = outbox.lock(Duration::ZERO).unwrap();
        assert!(outbox.pending_session("s1"), "capture lock busy");
        assert!(outbox.pending_close(Some("s1")));
        drop(fold);
        let fold = outbox.closes_side().lock(Duration::ZERO).unwrap();
        assert!(outbox.pending_session("s1"), "closes lock busy");
        assert!(outbox.pending_close(None));
        drop(fold);
        assert!(!outbox.pending_session("s1"));
        drop(outbox.lock_both(Duration::ZERO).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_spill_that_cannot_be_read_does_not_hide_the_readable_ones() {
        let (outbox, dir) = outbox_in("blocked-count");
        let torn = dir.join(format!("outbox.json{SPILL}{:020}-1.json", 1));
        fs::write(&torn, TORN).unwrap();
        for (at, id) in [(2, "x"), (3, "y")] {
            let spill = dir.join(format!("outbox.json{SPILL}{at:020}-{at}.json"));
            queue_file(&spill, &outbox.device, vec![at_stamp(at, id)]);
        }
        assert_eq!(outbox.health().unwrap().0, 2, "the readable spills count");
        assert_eq!(outbox.waiting().1.len(), 1, "the torn one is a problem");
        assert!(outbox.waiting().1[0].contains("outbox.json.spill."));
        assert!(torn.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    fn at_stamp(queued_at: u64, id: &str) -> Pending {
        at(queued_at, pending(id, "s", false))
    }

    #[test]
    fn an_unreadable_file_is_named_but_never_quoted() {
        let (outbox, dir) = outbox_in("no-quote");
        let origin = &outbox.origin;
        let device = &outbox.device;
        let bad_number = format!(
            r#"{{"version":3,"origin":"{origin}","device":"{device}","events":[{{"event_id":"a","body":{{}},"attempts":"SENTINEL_FIELD","last_error":null}}]}}"#
        );
        let bad_variant = format!(
            r#"{{"version":4,"origin":"{origin}","device":"{device}","events":[{{"event_id":"a","body":{{}},"attempts":0,"last_error":null,"path":"SENTINEL_VARIANT"}}]}}"#
        );
        for (name, text, sentinel) in [
            ("outbox.json", bad_number, "SENTINEL_FIELD"),
            ("outbox.json.closes.json", bad_variant, "SENTINEL_VARIANT"),
            (
                "outbox.json.spill.1.json",
                "{\"x\": SENTINEL_SYNTAX}".into(),
                "SENTINEL_SYNTAX",
            ),
        ] {
            let path = dir.join(name);
            fs::write(&path, text).unwrap();
            let Loaded::Unreadable(message) = outbox.load(&path) else {
                panic!("{name} should be unreadable");
            };
            assert!(!message.contains(sentinel), "{message}");
            assert!(message.contains(name), "the basename: {message}");
            assert!(
                message.contains("line") && message.contains("column"),
                "{message}"
            );
            assert!(
                !message.contains(dir.to_str().unwrap()),
                "no directory: {message}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_spill_name_is_matched_on_its_bytes_not_on_a_lossy_copy() {
        use std::os::unix::ffi::OsStrExt;
        let prefix = OsStr::from_bytes(b"outbox\xff.json.spill.");
        let named = |bytes: &[u8]| is_spill(OsStr::from_bytes(bytes), prefix);
        assert!(named(
            b"outbox\xff.json.spill.00000000000000000001-1-0.json"
        ));
        assert!(!named(
            b"outbox\xfe.json.spill.00000000000000000001-1-0.json"
        ));
        assert!(!named(
            b"outbox\xff.json.spill.00000000000000000001-1-0.json.tmp"
        ));
        assert!(!named(b"outbox\xff.json"));
    }

    #[cfg(unix)]
    #[test]
    fn a_target_whose_name_is_not_utf8_still_finds_its_own_spills() {
        use std::os::unix::ffi::OsStrExt;
        let (outbox, dir) = outbox_in("non-utf8");
        let outbox = Outbox {
            path: dir.join(OsStr::from_bytes(b"outbox\xff.json")),
            ..outbox
        };
        if let Err(message) = outbox.spill(pending("hk_a", "s1", false)) {
            // APFS refuses a name that is not UTF-8 (EILSEQ); Linux filesystems take it.
            assert!(message.contains("os error 92"), "{message}");
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        assert_eq!(outbox.spills().unwrap().len(), 1, "the spill is found");
        assert!(outbox.pending_session("s1"), "an online end would queue");
        assert_eq!(outbox.health().unwrap().0, 1, "and the depth counts it");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_main_file_is_never_claimed_and_only_a_foreign_one_gives_way() {
        use std::os::unix::fs::PermissionsExt;
        let (outbox, dir) = outbox_in("open-main");
        let config = Config::new(&outbox.origin, "cdt_testtoken1234567890").unwrap();
        let mine = |dir: &Path| Outbox::open(&config, dir).unwrap().path;
        let device = Outbox::open(&config, &dir).unwrap().device;
        let main = dir.join("outbox.json");
        let origin = config.url.clone();
        queue_file(&main, &device, vec![at_stamp(1, "a")]);
        assert_eq!(mine(&dir), main, "readable and ours");
        // An unknown owner is neither claimed nor skipped for good: the device file's pair, in
        // holding mode, with the reason main cannot be used.
        let holding = |dir: &Path| {
            let outbox = Outbox::open(&config, dir).unwrap();
            assert_eq!(outbox.path, dir.join(format!("outbox.{device}.json")));
            outbox.uncertain.is_some()
        };
        fs::write(&main, "not a queue").unwrap();
        assert!(holding(&dir), "a file that is no queue has no known owner");
        fs::write(&main, TORN).unwrap();
        assert!(holding(&dir));
        queue_file(&main, &device, vec![at_stamp(1, "a")]);
        fs::set_permissions(&main, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&main).is_ok() {
            return; // root reads anything
        }
        assert!(
            holding(&dir),
            "unreadable: fail closed, write nothing to main"
        );
        fs::set_permissions(&main, fs::Permissions::from_mode(0o600)).unwrap();
        let foreign = Queue {
            version: CAPTURE_VERSION,
            origin,
            device: "e".repeat(32),
            events: Vec::new(),
        };
        write_private(&main, &serde_json::to_vec(&foreign).unwrap()).unwrap();
        assert_eq!(mine(&dir), dir.join(format!("outbox.{device}.json")));
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- Batch 15: fixes for the batch 14 review ----

    #[cfg(unix)]
    fn can_write_despite_permissions(path: &Path) -> bool {
        // root ignores the permission bits these tests rely on
        OpenOptions::new().write(true).open(path).is_ok()
    }

    #[cfg(unix)]
    #[test]
    fn an_unwritable_lock_makes_the_pending_check_say_pending() {
        use std::os::unix::fs::PermissionsExt;
        let (outbox, dir) = outbox_in("pending-unwritable");
        queue_file(&outbox.path, &outbox.device, vec![at_stamp(1, "x")]);
        let lock = dir.join("outbox.json.closes.json.lock");
        fs::write(&lock, "").unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o400)).unwrap();
        if can_write_despite_permissions(&lock) {
            return;
        }
        // The queue holds nothing of "other", but the second lock could not be taken, so a fold
        // may be hiding something: not provably empty means pending.
        let (session, close) = (outbox.pending_session("other"), outbox.pending_close(None));
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(session, "the closes lock cannot be opened");
        assert!(close);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn locks_that_cannot_be_opened_are_no_reason_to_wait_only_when_nothing_is_queued() {
        use std::os::unix::fs::PermissionsExt;
        let (outbox, dir) = outbox_in("pending-readonly");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
        if can_write_despite_permissions(&dir.join("probe")) {
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
            return;
        }
        let empty = outbox.pending_session("s1");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        queue_file(&outbox.path, &outbox.device, vec![at_stamp(1, "x")]);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
        let queued = outbox.pending_session("s1");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(!empty, "provably nothing queued: live delivery goes on");
        assert!(queued, "a queue that exists is not provably empty");
        let _ = fs::remove_dir_all(&dir);
    }

    fn marker_files(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "stuck"))
            .collect()
    }

    #[test]
    fn a_failed_cleanup_leaves_a_marker_with_the_basename_and_category_until_it_succeeds() {
        let (outbox, dir) = outbox_in("stuck-marker");
        let trap = dir.join("trap.json");
        fs::create_dir(&trap).unwrap(); // remove_file cannot remove a directory
        assert!(outbox.blocked().is_empty());
        outbox.remove_all(vec![trap.clone()]).unwrap_err();
        let said = outbox.blocked();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("trap.json"), "{said:?}");
        let markers = marker_files(&dir);
        assert_eq!(markers.len(), 1);
        let text = fs::read_to_string(&markers[0]).unwrap();
        assert!(text.contains("trap.json"), "{text}");
        assert!(
            !text.contains(dir.to_str().unwrap()),
            "the basename only: {text}"
        );
        fs::remove_dir(&trap).unwrap();
        outbox.remove_all(vec![trap]).unwrap();
        assert!(outbox.blocked().is_empty(), "cleared on success");
        assert!(marker_files(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_held_lock_is_reported_as_busy_without_creating_or_removing_anything() {
        let (outbox, dir) = outbox_in("doctor-busy");
        assert!(outbox.blocked().is_empty());
        let holder = outbox.lock(Duration::ZERO).unwrap();
        let before = names(&dir);
        let said = outbox.blocked();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("busy"), "{said:?}");
        assert!(
            !said[0].contains("unreadable") && !said[0].contains("remove"),
            "{said:?}"
        );
        assert_eq!(names(&dir), before, "no file was created or deleted");
        drop(holder);
        assert!(outbox.blocked().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_main_is_never_written_to_and_its_holding_spills_follow_either_recovery() {
        use std::os::unix::fs::PermissionsExt;
        for foreign in [false, true] {
            let (outbox, dir) = outbox_in(if foreign { "hold-foreign" } else { "hold-own" });
            let config = Config::new(&outbox.origin, "cdt_testtoken1234567890").unwrap();
            let device = Outbox::open(&config, &dir).unwrap().device;
            let main = dir.join("outbox.json");
            queue_file(&main, &device, vec![at_stamp(1, "a")]);
            fs::set_permissions(&main, fs::Permissions::from_mode(0o000)).unwrap();
            if fs::read(&main).is_ok() {
                return; // root reads anything
            }
            let mine = Outbox::open(&config, &dir).unwrap();
            enqueue_one(&mine, "cap_b", "s1", false);
            enqueue_one(&mine, "end_1", "s1", true);
            for name in names(&dir) {
                assert!(
                    name == "outbox.json" || name.contains(&device),
                    "{name} is in the namespace of a file whose owner is unknown"
                );
            }
            assert!(mine.pending_session("s1") && mine.pending_close(None));
            assert_eq!(mine.health().unwrap().0, 2, "the holding spills count");
            assert_eq!(mine.blocked().len(), 1, "{:?}", mine.blocked());
            // Recovery: main is readable again, ours or another device's.
            fs::set_permissions(&main, fs::Permissions::from_mode(0o600)).unwrap();
            if foreign {
                let other = Queue {
                    version: CAPTURE_VERSION,
                    origin: outbox.origin.clone(),
                    device: "e".repeat(32),
                    events: Vec::new(),
                };
                write_private(&main, &serde_json::to_vec(&other).unwrap()).unwrap();
            }
            let selected = Outbox::open(&config, &dir).unwrap();
            assert!(
                selected.pending_session("s1"),
                "the holding spills are seen"
            );
            let captures = selected.absorb().unwrap();
            let closes = selected.closes_side().absorb().unwrap();
            let mut ids: Vec<&str> = captures
                .events
                .iter()
                .map(|e| e.event_id.as_str())
                .collect();
            ids.extend(closes.events.iter().map(|e| e.event_id.as_str()));
            let want: &[&str] = if foreign {
                &["cap_b", "end_1"]
            } else {
                &["a", "cap_b", "end_1"]
            };
            assert_eq!(ids, want, "foreign: {foreign}");
            assert!(selected.spills().unwrap().is_empty());
            assert!(selected.closes_side().spills().unwrap().is_empty());
            assert!(selected.blocked().is_empty());
            let _ = fs::remove_dir_all(&dir);
        }
    }

    // ---- batch 16: the whole-module review ------------------------------------------------

    fn close_event(outbox: &Outbox, id: &str, session: &str) -> Result<usize, String> {
        outbox.enqueue(
            id,
            &serde_json::json!({"session_id": session}),
            &Error::Request("x".into()),
            Some(Close::SessionEnd),
        )
    }

    #[test]
    fn simultaneous_first_closes_are_all_kept() {
        use std::sync::{Arc, Barrier};
        for round in 0..30 {
            let (outbox, dir) = outbox_in(&format!("bind-race-{round}"));
            let gate = Arc::new(Barrier::new(6));
            let runs: Vec<_> = (0..6)
                .map(|i| {
                    let (outbox, gate) = (outbox.clone(), gate.clone());
                    std::thread::spawn(move || {
                        gate.wait();
                        close_event(&outbox, &format!("end_{i}"), &format!("s{i}"))
                    })
                })
                .collect();
            for run in runs {
                run.join()
                    .unwrap()
                    .unwrap_or_else(|message| panic!("round {round}: a close was lost: {message}"));
            }
            let kept: HashSet<String> = outbox
                .closes_side()
                .scan()
                .0
                .into_iter()
                .map(|event| event.event_id)
                .collect();
            assert_eq!(kept.len(), 6, "round {round}: {kept:?}");
            assert_eq!(outbox.read().unwrap().version, CAPTURE_VERSION);
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_capture_spill_published_during_the_snapshot_aborts_it() {
        for torn in [false, true] {
            let (outbox, dir) = outbox_in(if torn { "stable-torn" } else { "stable" });
            queue_file(
                &outbox.path,
                &outbox.device,
                vec![at(1, pending("cap_old", "s1", false))],
            );
            queue_file(
                &closes_file(&outbox).path,
                &outbox.device,
                vec![at(3, pending("end_1", "s1", true))],
            );
            // A capture that ran out of lock wait publishes between the two folds.
            let sent = outbox.snapshot_with(
                true,
                || {},
                || {
                    if torn {
                        let name = format!("outbox.json{SPILL}{:020}-9-9.json", u64::MAX - 1);
                        fs::write(dir.join(name), r#"{"version":3,"origin":"http://12"#).unwrap();
                    } else {
                        outbox.spill(pending("cap_late", "s1", false)).unwrap();
                    }
                },
            );
            assert!(
                sent.is_err(),
                "torn {torn}: a snapshot that missed a capture must not send"
            );
            if !torn {
                let all: Vec<String> = outbox
                    .snapshot(true)
                    .unwrap()
                    .into_iter()
                    .map(|event| event.event_id)
                    .collect();
                assert_eq!(
                    all.len(),
                    3,
                    "the next snapshot is stable and has all: {all:?}"
                );
                assert!(
                    all.iter().position(|id| id == "cap_late")
                        < all.iter().position(|id| id == "end_1")
                        || all.last().map(String::as_str) == Some("cap_late")
                );
            }
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_spill_with_no_main_binding_waits_under_the_device_name_so_a_token_swap_cannot_strand_it() {
        let (probe, dir) = outbox_in("rotate");
        let (a, b) = (
            Config::new(&probe.origin, "cdt_testtoken1234567890").unwrap(),
            Config::new(&probe.origin, "cdt_testtoken0987654321").unwrap(),
        );
        let mine = Outbox::open(&a, &dir).unwrap();
        let holder = mine.lock(Duration::ZERO).unwrap();
        enqueue_one(&mine, "cap_a", "s1", false);
        drop(holder);
        assert!(!mine.path.exists(), "main was never bound");
        // Another token takes over the config and queues into the free main file.
        let theirs = Outbox::open(&b, &dir).unwrap();
        enqueue_one(&theirs, "cap_b", "t1", false);
        assert!(theirs.pending_session("t1"));
        // Back to the first token: main is foreign now, so the device file's pair is selected.
        let back = Outbox::open(&a, &dir).unwrap();
        assert_ne!(back.path, mine.path);
        assert!(back.pending_session("s1"), "{:?}", names(&dir));
        assert_eq!(ids_of(&back.absorb().unwrap()), ["cap_a"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_first_close_folded_before_any_capture_file_binds_main_so_a_token_swap_cannot_strand_it() {
        let (probe, dir) = outbox_in("fold-bind");
        let (a, b) = (
            Config::new(&probe.origin, "cdt_testtoken1234567890").unwrap(),
            Config::new(&probe.origin, "cdt_testtoken0987654321").unwrap(),
        );
        let mine = Outbox::open(&a, &dir).unwrap();
        // A's first offline close spills under the device name while another hook holds the lock.
        let holder = mine.lock(Duration::ZERO).unwrap();
        close_event(&mine, "end_a", "s1").unwrap();
        drop(holder);
        assert!(!mine.path.exists(), "main was never bound");
        // A's replay folds the close, then is killed before it sends anything.
        mine.snapshot(true).unwrap();
        // Another token queues a capture, then the first token comes back.
        let theirs = Outbox::open(&b, &dir).unwrap();
        enqueue_one(&theirs, "cap_b", "t1", false);
        let back = Outbox::open(&a, &dir).unwrap();
        let ids = |outbox: &Outbox| {
            outbox
                .snapshot(true)
                .map(|batch| batch.into_iter().map(|e| e.event_id).collect::<Vec<_>>())
        };
        assert_eq!(
            ids(&back),
            Ok(vec!["end_a".to_owned()]),
            "{:?}",
            names(&dir)
        );
        assert_eq!(ids(&theirs), Ok(vec!["cap_b".to_owned()]));
        // An empty snapshot binds nothing.
        let (idle, idle_dir) = outbox_in("fold-bind-idle");
        idle.snapshot(true).unwrap();
        assert!(!idle.path.exists());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&idle_dir);
    }

    #[test]
    fn a_first_close_spill_that_arrives_after_the_check_waits_for_the_next_replay() {
        for swap in [false, true] {
            let (probe, dir) = outbox_in(if swap {
                "late-close-swap"
            } else {
                "late-close"
            });
            let (a, b) = (
                Config::new(&probe.origin, "cdt_testtoken1234567890").unwrap(),
                Config::new(&probe.origin, "cdt_testtoken0987654321").unwrap(),
            );
            let mine = Outbox::open(&a, &dir).unwrap();
            // The check sees no close spill. A's first close then runs out of lock wait and spills
            // under the device name, after the check and before the fold.
            let first = mine
                .snapshot_with(
                    true,
                    || {
                        close_event(&mine, "end_a", "s1").unwrap();
                    },
                    || {},
                )
                .unwrap();
            assert!(
                first.is_empty(),
                "swap {swap}: folded an unchecked close: {:?}",
                first.iter().map(|e| &e.event_id).collect::<Vec<_>>()
            );
            assert!(
                !mine.path.exists() && !mine.closes_side().path.exists(),
                "swap {swap}: nothing bound or written for a spill that was not checked: {:?}",
                names(&dir)
            );
            let ids = |outbox: &Outbox| {
                outbox
                    .snapshot(true)
                    .map(|batch| batch.into_iter().map(|e| e.event_id).collect::<Vec<_>>())
            };
            if swap {
                // Another token claims main, then the first token comes back.
                let theirs = Outbox::open(&b, &dir).unwrap();
                enqueue_one(&theirs, "cap_b", "t1", false);
                let back = Outbox::open(&a, &dir).unwrap();
                assert_eq!(
                    ids(&back),
                    Ok(vec!["end_a".to_owned()]),
                    "{:?}",
                    names(&dir)
                );
                assert_eq!(ids(&theirs), Ok(vec!["cap_b".to_owned()]));
            } else {
                assert_eq!(
                    ids(&mine),
                    Ok(vec!["end_a".to_owned()]),
                    "{:?}",
                    names(&dir)
                );
            }
            let _ = fs::remove_dir_all(&dir);
        }
    }

    fn ids_of(queue: &Queue) -> Vec<String> {
        queue.events.iter().map(|e| e.event_id.clone()).collect()
    }

    /// One canned reply per request, in order; each is `(status line and headers, body, then
    /// hold the connection this long)`. Returns the base URL and how many requests it saw.
    fn script(
        replies: Vec<Box<dyn FnOnce() -> (String, Duration) + Send>>,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(AtomicUsize::new(0));
        let count = seen.clone();
        std::thread::spawn(move || {
            for reply in replies {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut buffer = [0u8; 8192];
                let _ = stream.read(&mut buffer);
                count.fetch_add(1, Ordering::SeqCst);
                let (text, hold) = reply();
                let _ = stream.write_all(text.as_bytes());
                std::thread::sleep(hold);
            }
        });
        (url, seen)
    }

    use std::sync::atomic::AtomicUsize;

    #[test]
    fn a_denial_whose_body_cannot_be_read_charges_no_attempt_and_stays_queued() {
        let (url, seen) = script(vec![Box::new(|| {
            (
                "HTTP/1.1 403 Forbidden\r\ncontent-length: 100\r\n\r\nabc".to_owned(),
                Duration::ZERO,
            )
        })]);
        let dir = std::env::temp_dir().join(format!("cairn-outbox-denied-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let config = Config::new(&url, "cdt_testtoken1234567890").unwrap();
        let outbox = Outbox::open(&config, &dir).unwrap();
        enqueue_one(&outbox, "cap_a", "s1", false);
        outbox.replay(&config, "claude", false);
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        let queue = outbox.read().unwrap();
        assert_eq!(ids_of(&queue), ["cap_a"], "a denied row stays queued");
        assert_eq!(queue.events[0].attempts, 0, "a denial charges no attempt");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_replay_time_is_recomputed_after_the_health_wait() {
        let dir = std::env::temp_dir().join(format!("cairn-outbox-time-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let probe = Config::new("http://127.0.0.1:1", "cdt_testtoken1234567890").unwrap();
        let hook_outbox = Outbox::open(&probe, &dir).unwrap();
        // The first reply takes the capture lock before it answers, so the replay's own health
        // reads wait; the second request must not be sent once the 2 s are spent waiting.
        let holder = hook_outbox.clone();
        let (url, seen) = script(vec![
            Box::new(move || {
                let lock = holder.lock(Duration::ZERO).unwrap();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(2600));
                    drop(lock);
                });
                (
                    "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}".to_owned(),
                    Duration::ZERO,
                )
            }),
            Box::new(|| {
                (
                    "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}".to_owned(),
                    Duration::from_secs(2),
                )
            }),
        ]);
        let config = Config::new(&url, "cdt_testtoken1234567890").unwrap();
        let outbox = Outbox::open(&config, &dir).unwrap();
        enqueue_one(&outbox, "cap_a", "s1", false);
        enqueue_one(&outbox, "cap_b", "s1", false);
        let started = Instant::now();
        outbox.replay(&config, "claude", false);
        assert_eq!(
            seen.load(Ordering::SeqCst),
            1,
            "the budget was spent in the health waits; no second request ({:?})",
            started.elapsed()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn doctor_names_a_lock_it_cannot_open_for_writing_apart_from_a_busy_one() {
        use std::os::unix::fs::PermissionsExt;
        for mode in [0o400, 0o000] {
            let (outbox, dir) = outbox_in(&format!("doctor-mode-{mode:o}"));
            drop(outbox.lock(Duration::ZERO).unwrap());
            let lock = dir.join("outbox.json.lock");
            fs::set_permissions(&lock, fs::Permissions::from_mode(mode)).unwrap();
            if OpenOptions::new().write(true).open(&lock).is_ok() {
                return; // root writes anything
            }
            let before = names(&dir);
            let said = outbox.blocked();
            assert_eq!(said.len(), 1, "mode {mode:o}: {said:?}");
            assert!(said[0].contains("not writable"), "{said:?}");
            assert!(!said[0].contains("busy"), "{said:?}");
            assert_eq!(names(&dir), before, "nothing was created");
            fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
            assert!(outbox.blocked().is_empty());
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_duplicate_in_the_main_and_the_holding_spills_keeps_the_older_copy() {
        let (outbox, dir) = outbox_in("spill-order");
        // The holding name sorts before the main name, so a name-ordered fold met the later
        // copy of X (stamp 30) first and dropped the earlier one (stamp 10) behind Y.
        let holding = format!("outbox.{}.json{SPILL}{:020}-1.json", outbox.device, 30);
        queue_file(
            &dir.join(holding),
            &outbox.device,
            vec![at(30, pending("x", "s1", false))],
        );
        let main = format!("outbox.json{SPILL}{:020}-1.json", 10);
        queue_file(
            &dir.join(main),
            &outbox.device,
            vec![at(10, pending("x", "s1", false))],
        );
        queue_file(
            &outbox.path,
            &outbox.device,
            vec![
                Pending {
                    attempts: 3,
                    ..at(5, pending("w", "s1", false))
                },
                at(20, pending("y", "s1", false)),
            ],
        );
        let queue = outbox.absorb().unwrap();
        assert_eq!(ids_of(&queue), ["w", "x", "y"]);
        assert_eq!(
            queue.events[0].attempts, 3,
            "an existing row keeps its attempts"
        );
        assert!(outbox.spills().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
