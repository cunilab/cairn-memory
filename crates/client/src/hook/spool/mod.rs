//! The hook admits into a fixed private journal. The drainer owns delivery and retirement.

mod cards;
mod detach;
mod handover;
mod journal;
mod sender;
mod transfer;
pub(super) use self::cards::{CardRoute, POLL as CARDS};
pub(crate) use transfer::{forget_killed_processes, register_process};

pub(super) use self::journal::Kind;
use self::journal::{Admission, Journal, Owner, Record, invalid, private_options};
use crate::{Config, Error, create_private_dir};
use cairn_core::id::{hex, new_id, sha256_hex};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_WAITING: usize = 256;
const SHORT_WRITE: &str = "retained a non-admitted short write";

/// Where the outbox of this user is, for every server.
pub(crate) fn state_root() -> io::Result<PathBuf> {
    let absolute_env = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let home = absolute_env("HOME").or_else(|| absolute_env("USERPROFILE"));
    let base = if cfg!(windows) {
        absolute_env("LOCALAPPDATA").or_else(|| home.map(|path| path.join("AppData/Local")))
    } else {
        absolute_env("XDG_STATE_HOME").or_else(|| home.map(|path| path.join(".local/state")))
    };
    Ok(base
        .ok_or_else(|| io::Error::other("no private state directory"))?
        .join("cairn"))
}

fn read<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    serde_json::from_slice(&fs::read(path)?).map_err(io::Error::other)
}

fn optional<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match read(path) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return fs::File::open(path)?.sync_all();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x02000000;
        private_options()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?
            .sync_all()
    }
}

fn replace(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let temporary = path.with_extension(new_id("write"));
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    let mut file = private_options()
        .create_new(true)
        .write(true)
        .open(&temporary)?;
    let result = file.write_all(&bytes).and_then(|()| file.sync_all());
    drop(file);
    result
        .and_then(|()| fs::rename(&temporary, path))
        .and_then(|()| sync_dir(path.parent().ok_or_else(invalid)?))
        .inspect_err(|_| {
            let _ = fs::remove_file(&temporary);
        })
}

fn create_tree(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let parent = path.parent().ok_or_else(invalid)?;
    create_tree(parent)?;
    create_private_dir(path)?;
    sync_dir(parent)
}

fn fault(point: &str) {
    if cfg!(debug_assertions) && std::env::var("CAIRN_TEST_OUTBOX_FAULT").as_deref() == Ok(point) {
        std::process::exit(86);
    }
}

fn barrier(point: &str) -> io::Result<()> {
    if cfg!(debug_assertions)
        && std::env::var("CAIRN_TEST_OUTBOX_FAULT").as_deref() == Ok(point)
        && let Some(path) = std::env::var_os("CAIRN_TEST_OUTBOX_BARRIER")
    {
        let file = private_options().read(true).write(true).open(path)?;
        eprintln!("outbox fixture reached {point}");
        file.lock()?;
    }
    Ok(())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// The name a device token goes by in the spool: a digest, never the token.
fn fingerprint(token: &str) -> String {
    let digest = Sha256::digest(format!("cairn-outbox-v3\0{token}"));
    hex(&digest)[..32].to_owned()
}

#[derive(Clone, Deserialize, Serialize)]
struct Route {
    owner: Owner,
    epoch: Option<i64>,
    max_entries: usize,
    max_bytes: usize,
    observed_at: u64,
    /// Devices this computer replaced with this one: their work moves here.
    #[serde(default)]
    replaced: Vec<String>,
    /// Why another device's work cannot move here, by device.
    #[serde(default)]
    unmoved: BTreeMap<String, String>,
    /// Those of them that a later try may still move.
    #[serde(default)]
    pending: BTreeSet<String>,
    /// The server offers confirmed rule cards.
    #[serde(default)]
    rule_cards: bool,
}

pub(crate) struct Spool {
    dir: PathBuf,
    installation: PathBuf,
    fingerprint: String,
    config: Config,
    warned: std::cell::Cell<bool>,
    agent: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
struct Depth {
    captures: usize,
    #[serde(default)]
    pending: usize,
    exact: bool,
    held: Vec<String>,
    #[serde(default)]
    oldest: Option<u64>,
}

/// The installation proof a server accepted from a folder, or may have, by its digest only.
#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct Accepted {
    device: String,
    proof: String,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct HealthError {
    class: String,
    at: u64,
    id: String,
}

impl Spool {
    pub fn open(config: &Config) -> io::Result<Self> {
        let state = state_root()?;
        let origin = sha256_hex(&[config.url()]);
        Ok(Self {
            dir: state.join("spool").join(origin),
            installation: state.join("hook-installation"),
            fingerprint: fingerprint(&config.token),
            config: config.clone(),
            warned: std::cell::Cell::new(false),
            agent: None,
        })
    }

    /// Records `agent` with every admission this handle makes.
    pub fn for_agent(mut self, agent: &str) -> Self {
        self.agent = (!agent.is_empty()).then(|| agent.to_owned());
        self
    }

    fn sessions(&self) -> PathBuf {
        self.dir.join("sessions")
    }

    fn journal(&self, session: &str) -> Journal {
        Journal::new(&self.sessions(), session)
    }

    pub fn has_chain(&self, session: &str) -> bool {
        self.journal(session).dir.join("initial").exists()
    }

    pub fn has_pending(&self, session: &str) -> bool {
        let journal = self.journal(session);
        self.has_chain(session)
            && journal
                .checkpoint()
                .and_then(|state| journal.has_pending(&state))
                .unwrap_or(true)
    }

    fn route(&self) -> io::Result<Option<Route>> {
        optional(&self.dir.join("owners").join(&self.fingerprint))
    }

    fn health_path(&self) -> PathBuf {
        self.dir.join("health").join(&self.fingerprint)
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
        let path = self.health_path();
        let Some(dir) = path.parent() else {
            return;
        };
        if create_tree(dir).is_ok()
            && let Ok(Some(_lock)) = journal::lock(&path.with_extension("lock"))
        {
            let _ = replace(
                &path,
                &HealthError {
                    class: class.to_owned(),
                    at: now(),
                    id: new_id("failure"),
                },
            );
        }
    }

    fn add_health(&self, body: &mut Value) -> Option<HealthError> {
        let error = read::<HealthError>(&self.health_path()).ok();
        let count = read::<Depth>(&self.dir.join("depth")).map_or(0, |depth| depth.captures);
        body["outbox_depth"] = json!(count);
        if let Some(error) = &error {
            body["hook_error_class"] = json!(error.class);
            body["hook_error_at"] = json!(error.at);
        }
        error
    }

    fn clear_health(&self, sent: Option<HealthError>) {
        let path = self.health_path();
        if let Some(sent) = sent
            && let Ok(Some(_lock)) = journal::lock(&path.with_extension("lock"))
            && read::<HealthError>(&path).is_ok_and(|stored| stored == sent)
        {
            let _ = fs::remove_file(path);
        }
    }

    fn proof(&self) -> io::Result<String> {
        if let Some(proof) = optional(&self.installation)? {
            return Ok(proof);
        }
        let directory = self.installation.parent().ok_or_else(invalid)?;
        create_tree(directory)?;
        let candidate = directory.join(new_id("proof"));
        replace(
            &candidate,
            &format!("{}{}", new_id("installation"), new_id("proof")),
        )?;
        let result = fs::hard_link(&candidate, &self.installation);
        fs::remove_file(candidate)?;
        match result {
            Ok(()) => sync_dir(directory)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
        read(&self.installation)
    }

    fn accept(&self, device: &str, proof: &str) -> io::Result<()> {
        let accepted = Accepted {
            device: device.to_owned(),
            proof: sha256_hex(&[proof]),
        };
        let path = self.dir.join("accepted");
        if read::<Accepted>(&path).ok().as_ref() != Some(&accepted) {
            replace(&path, &accepted)?;
        }
        Ok(())
    }

    /// Records that `proof` goes to the server now. The server may accept it and its reply be
    /// lost, so it counts as accepted until the server refuses it.
    fn offer(&self, device: &str, proof: &str) -> io::Result<()> {
        let offered = Accepted {
            device: device.to_owned(),
            proof: sha256_hex(&[proof]),
        };
        replace(&self.dir.join("offered"), &offered)
    }

    fn withdraw_offer(&self) -> io::Result<()> {
        match fs::remove_file(self.dir.join("offered")) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Whether any server accepted `proof` here, or may have: one proof serves every server of a
    /// folder.
    fn was_accepted(&self, proof: &str) -> bool {
        let digest = sha256_hex(&[proof]);
        self.dir
            .parent()
            .and_then(|spools| fs::read_dir(spools).ok())
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|server| {
                ["accepted", "offered"]
                    .map(|record| read::<Accepted>(&server.path().join(record)).ok())
            })
            .flatten()
            .any(|accepted| accepted.proof == digest)
    }

    /// This folder's proof, when this server accepted it for `device`.
    fn accepted_proof(&self, device: &str) -> Option<String> {
        let proof = read::<String>(&self.installation).ok()?;
        let accepted = read::<Accepted>(&self.dir.join("accepted")).ok()?;
        (accepted.device == device && accepted.proof == sha256_hex(&[&proof])).then_some(proof)
    }

    pub fn record_paths(&self) -> io::Result<()> {
        let _ = self.record_folder();
        let _ = self.note_config();
        transfer::record_paths(self)
    }

    /// Beside the config file, so it is found whatever `XDG_STATE_HOME` says.
    fn folder_records(&self) -> Option<PathBuf> {
        Some(self.config.path()?.parent()?.join("state-folders"))
    }

    fn record_folder(&self) -> io::Result<()> {
        let (Some(records), Some(folder)) = (self.folder_records(), self.installation.parent())
        else {
            return Ok(());
        };
        let record = records.join(sha256_hex(&[&folder.to_string_lossy()]));
        if !record.exists() {
            create_tree(&records)?;
            replace(&record, &folder)?;
        }
        Ok(())
    }

    /// The other state folders this profile has used: only recorded ones, never a disk search.
    fn other_folders(&self) -> Vec<PathBuf> {
        let same = |a: &Path, b: &Path| {
            a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
        };
        let mut folders: Vec<PathBuf> = self
            .folder_records()
            .and_then(|records| fs::read_dir(records).ok())
            .into_iter()
            .flatten()
            .flatten()
            // A name with an extension is a record still being written.
            .filter(|record| record.path().extension().is_none())
            .filter_map(|record| read::<PathBuf>(&record.path()).ok())
            .filter(|folder| {
                !self
                    .installation
                    .parent()
                    .is_some_and(|own| same(own, folder))
            })
            .collect();
        folders.sort();
        folders
    }

    /// This server's spool in another state folder.
    fn at(&self, folder: &Path) -> Self {
        Self {
            dir: folder.join("spool").join(sha256_hex(&[self.config.url()])),
            installation: folder.join("hook-installation"),
            fingerprint: self.fingerprint.clone(),
            config: self.config.clone(),
            warned: std::cell::Cell::new(false),
            agent: None,
        }
    }

    pub fn admit(
        &self,
        session: &str,
        chain: &str,
        kind: Kind,
        mut body: Value,
    ) -> io::Result<String> {
        create_tree(&self.sessions())?;
        let journal = self.journal(session);
        let id = new_id("admission");
        if kind == Kind::Close {
            body["close_id"] = json!(new_id("close"));
        }
        journal.append(&Record::Admission(Admission {
            id: id.clone(),
            chain: chain.to_owned(),
            fingerprint: self.fingerprint.clone(),
            at: now(),
            kind,
            body,
            imported: false,
            agent: self.agent.clone(),
        }))?;
        if kind == Kind::Capture {
            let _ = self.record_paths();
            fault("append");
            self.warn_depth();
        }
        Ok(id)
    }

    fn warn_depth(&self) {
        if self.warned.get() {
            return;
        }
        if optional::<Depth>(&self.dir.join("depth"))
            .ok()
            .flatten()
            .is_some_and(|report| report.captures > MAX_WAITING)
        {
            self.warned.set(true);
            eprintln!("cairn hook: outbox retains more than 256 captures");
            return;
        }
        let cutoff = Instant::now() + super::budget::local(Duration::from_millis(10));
        let upper = self.frame_byte_upper_bound(cutoff);
        if upper.map_or(true, |bytes| bytes >= (MAX_WAITING as u64 + 1) * 81) {
            self.warned.set(true);
            eprintln!("cairn hook: outbox count is incomplete and may exceed 256 captures");
        }
    }

    fn frame_byte_upper_bound(&self, cutoff: Instant) -> io::Result<u64> {
        let marks = match fs::read_dir(self.dir.join("unread")) {
            Ok(marks) => marks,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error),
        };
        let mut bytes = 0_u64;
        for mark in marks {
            if Instant::now() >= cutoff {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let name = mark?.file_name();
            let (root, session) = name
                .to_str()
                .and_then(|name| name.split_once('.'))
                .ok_or_else(journal::invalid)?;
            let dir = self.dir.join(root).join(session);
            bytes = bytes.saturating_add(Journal::unread_bytes(&dir)?);
        }
        Ok(bytes)
    }

    pub fn ordered_intent(&self, callback_chain: &str) -> Option<Value> {
        let route = self.route().ok().flatten()?;
        route.epoch?;
        // A rolled back server refuses a field it does not know on recall, and no probe of it
        // would be answered.
        let hold = optional::<Option<String>>(&self.dir.join("cutover-hold"));
        if hold.ok().flatten().flatten().as_deref() == Some(sender::SERVER_ROLLED_BACK) {
            return None;
        }
        let proof = read::<String>(&self.installation).ok()?;
        Some(json!({"installation_proof": proof, "callback_chain": callback_chain}))
    }

    pub fn try_publish(&self, session: &str) {
        let cutoff = Instant::now() + super::budget::local(Duration::from_millis(50));
        if let Err(error) = self.journal(session).try_publish(cutoff)
            && error.kind() != io::ErrorKind::NotFound
        {
            eprintln!("cairn hook: outbox publication deferred ({})", error.kind());
        }
    }

    /// A file of this token's own: two config files have a drainer each.
    fn own(&self, stem: &str) -> PathBuf {
        self.dir.join(format!("{stem}-{}", self.fingerprint))
    }

    /// Whether a drainer was started in the last 15 seconds: hooks then start no other one. A wake
    /// that far in the future is not recent either: the clock was set back.
    fn woken_recently(&self) -> bool {
        optional::<u64>(&self.own("last-wake"))
            .ok()
            .flatten()
            .is_some_and(|at| now().abs_diff(at) < 15)
    }

    /// The length of each journal that may hold unread frames: only saved work makes one longer.
    fn journal_lengths(&self) -> BTreeMap<PathBuf, u64> {
        let mut lengths = BTreeMap::new();
        for mark in fs::read_dir(self.dir.join("unread"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = mark.file_name();
            let Some((root, session)) = name.to_str().and_then(|name| name.split_once('.')) else {
                continue;
            };
            for entry in fs::read_dir(self.dir.join(root).join(session))
                .into_iter()
                .flatten()
                .flatten()
            {
                if entry.path().extension().is_some_and(|end| end == "journal") {
                    let length = entry.metadata().map_or(0, |data| data.len());
                    lengths.insert(entry.path(), length);
                }
            }
        }
        lengths
    }

    /// Whether some journal may hold a frame no pass has read: every append marks its journal.
    fn has_unread(&self) -> bool {
        fs::read_dir(self.dir.join("unread")).is_ok_and(|mut marks| marks.next().is_some())
    }

    /// Nothing for a drainer to do: nothing waits, nothing is held and no cutover is pending.
    fn idle(&self) -> io::Result<bool> {
        let others = self.other_tokens();
        let depth = self.snapshot_without(&others);
        let cutover = optional::<Option<String>>(&self.dir.join("cutover-hold"))?.flatten();
        // A rolled back server takes nothing in order, card records included: with no capture
        // waiting there is nothing to stay for, and the next hook's drainer asks again.
        let rolled_back = cutover.as_deref() == Some(sender::SERVER_ROLLED_BACK);
        // A retained fragment is evidence to keep, not work: nothing ever changes it.
        Ok(depth.exact
            && depth.pending == 0
            && depth.held.iter().all(|line| line.ends_with(SHORT_WRITE))
            && (rolled_back || cutover.is_none() && !cards::waiting(self, &others)))
    }

    pub fn drain_hook(&self, agent: &str, session: &str) {
        self.try_publish(session);
        if super::budget::network(Duration::from_secs(2)) >= Duration::from_millis(300) {
            let _ = sender::hook_pass(self, agent, session);
        }
    }

    /// The same for a session whose agent waits for it, and for no other one.
    pub(crate) fn drain_session(&self, agent: &str, session: &str, at_once: bool) {
        self.try_publish(session);
        let _ = sender::session_pass(self, agent, session, at_once);
    }

    fn snapshot(&self) -> Depth {
        self.snapshot_without(&BTreeSet::new())
    }

    /// The backlog, leaving out what waits for the drainer of a token in `others`.
    fn snapshot_without(&self, others: &BTreeSet<String>) -> Depth {
        let route = self.route().ok().flatten().filter(|_| !others.is_empty());
        let mut depth = Depth {
            exact: true,
            ..Depth::default()
        };
        let mut counted = HashSet::new();
        for dir in [self.dir.join("imported"), self.sessions()] {
            let entries = match fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => {
                    depth.exact = false;
                    continue;
                }
            };
            for entry in entries {
                let Ok(entry) = entry else {
                    depth.exact = false;
                    continue;
                };
                let locator = entry
                    .file_name()
                    .to_string_lossy()
                    .chars()
                    .take(12)
                    .collect::<String>();
                let journal = match Journal::open(entry.path()) {
                    Ok(journal) => journal,
                    Err(_) => {
                        depth.exact = false;
                        depth.held.push(format!(
                            "session {locator}: journal evidence requires recovery"
                        ));
                        continue;
                    }
                };
                let state = match journal.checkpoint() {
                    Ok(state) => state,
                    Err(_) => {
                        depth.exact = false;
                        depth.held.push(format!(
                            "session {locator}: journal evidence requires recovery"
                        ));
                        continue;
                    }
                };
                if route.as_ref().is_some_and(|route| {
                    sender::theirs(self, &journal, &state, route, others).unwrap_or(false)
                }) {
                    continue;
                }
                if let Some(reason) = state.reason.as_ref() {
                    depth.held.push(format!("session {locator}: {reason}"));
                }
                let mut oldest = None;
                let mut queued_before = 0;
                if let Ok(entries) = fs::read_dir(&journal.dir) {
                    for entry in entries.flatten() {
                        if entry.file_name().to_string_lossy().starts_with("fragment-") {
                            depth.held.push(format!("session {locator}: {SHORT_WRITE}"));
                            break;
                        }
                    }
                }
                let result = journal.scan(&state, |frame| {
                    if let Record::Admission(admission) = &frame.record
                        && counted.insert(admission.id.clone())
                    {
                        depth.pending += 1;
                        if admission.kind == Kind::Capture {
                            depth.captures += 1;
                            queued_before += usize::from(admission.imported);
                            oldest = Some(
                                oldest.map_or(admission.at, |before: u64| before.min(admission.at)),
                            );
                        }
                    }
                });
                depth.exact &= matches!(result, Ok(true));
                depth.oldest = depth.oldest.into_iter().chain(oldest).min();
                if queued_before > 0
                    && state
                        .reason
                        .as_deref()
                        .is_some_and(|reason| reason.ends_with("outcome is uncertain"))
                    // One queued less than a day ago is still being sent.
                    && !sender::may_resend(Kind::Capture, oldest)
                {
                    depth.held.push(format!(
                        "session {locator}: {queued_before} captures queued by an older release \
                         stay unsent, because they may already have reached the server and a second \
                         send could store them twice; this session's later captures wait behind them"
                    ));
                }
                if let Some(at) = oldest
                    && state.reason.is_some()
                {
                    depth.held.push(format!(
                        "session {locator}: oldest retained capture {} seconds ago",
                        now().saturating_sub(at)
                    ));
                }
            }
        }
        depth
    }
}

/// How many events wait for the server, and whether they should be there by now.
pub(crate) fn waiting(config: &Config) -> io::Result<(usize, bool)> {
    const ON_ITS_WAY: u64 = 60;
    let depth = Spool::open(config)?.snapshot();
    let late = depth
        .oldest
        .is_some_and(|at| now().saturating_sub(at) > ON_ITS_WAY);
    Ok((depth.captures, late || !depth.held.is_empty()))
}

pub(crate) fn diagnostics(config: &Config) -> io::Result<Vec<String>> {
    messages(&Spool::open(config)?)
}

fn messages(spool: &Spool) -> io::Result<Vec<String>> {
    let depth = spool.snapshot();
    let mut messages = depth.held;
    if let Some(reason) = optional::<Option<String>>(&spool.dir.join("cutover-hold"))?.flatten() {
        messages.push(reason);
    }
    if !depth.exact {
        messages.push(format!(
            "at least {} retained captures; the incomplete count may exceed 256",
            depth.captures
        ));
    } else if depth.captures != 0 {
        messages.push(format!("{} retained captures", depth.captures));
        if depth.captures > MAX_WAITING {
            messages.push("outbox retains more than 256 captures".to_owned());
        }
    }
    messages.extend(cards::held(spool));
    // Work another launcher queued under its own state directory is only sent from there.
    for folder in spool.other_folders() {
        let there = spool.at(&folder);
        let depth = there.snapshot();
        let cards = cards::count(&there);
        let shown = folder.display();
        if depth.pending == 0 && cards == 0 {
            if !depth.exact {
                messages.push(format!("state folder {shown}: cannot be read"));
            }
            continue;
        }
        let mut unsent = Vec::new();
        if depth.pending != 0 {
            let at_least = if depth.exact { "" } else { "at least " };
            unsent.push(match depth.captures {
                0 => format!("{at_least}unsent session ends"),
                1 => format!("{at_least}1 unsent capture"),
                count => format!("{at_least}{count} unsent captures"),
            });
        }
        match cards {
            0 => {}
            1 => unsent.push("1 unconfirmed rule card".to_owned()),
            count => unsent.push(format!("{count} unconfirmed rule cards")),
        }
        let variable = if cfg!(windows) {
            "LOCALAPPDATA"
        } else {
            "XDG_STATE_HOME"
        };
        messages.push(format!(
            "state folder {shown}: {}; to send them, run `cairn outbox drain` with \
             {variable}={}",
            unsent.join(" and "),
            folder.parent().unwrap_or(&folder).display()
        ));
    }
    Ok(messages)
}

pub(crate) fn run() -> Result<(), Error> {
    let config = Config::load()?;
    let spool = Spool::open(&config).map_err(spool_error)?;
    sender::pass(&spool).map_err(spool_error)
}

pub(crate) fn run_scheduled() -> Result<(), Error> {
    let config = Config::load()?;
    let spool = Spool::open(&config).map_err(spool_error)?;
    create_tree(&spool.dir).map_err(spool_error)?;
    // This process stays the binary it started as. Once an update replaced or removed it, it
    // leaves, releasing the lock, and the next hook starts the new drainer.
    let executable = std::env::current_exe().map_err(spool_error)?;
    let digest = transfer::executable_digest(&executable).map_err(spool_error)?;
    // Each binary has a lock of its own: the drainer an update left at work, for up to one retry
    // pause, does not keep the new one out.
    let build: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let schedule_name = format!("schedule-{build}");
    let mut lock_path = spool.own(&schedule_name);
    let Some(mut schedule) = journal::lock(&lock_path).map_err(spool_error)? else {
        return Ok(());
    };
    let pause = std::env::var("CAIRN_TEST_OUTBOX_PAUSE_MS")
        .ok()
        .filter(|_| cfg!(debug_assertions))
        .and_then(|millis| millis.parse().ok())
        .map_or(Duration::from_secs(30), Duration::from_millis);
    while transfer::executable_digest(&executable).is_ok_and(|current| current == digest) {
        if let Ok(config) = Config::load() {
            // Another server is configured now, and its hooks start their own drainer.
            if config.url() != spool.config.url() {
                break;
            }
            let spool = Spool::open(&config).map_err(spool_error)?;
            // The config holds another token now: go on as its drainer, unless it has one.
            if spool.own(&schedule_name) != lock_path {
                drop(schedule);
                lock_path = spool.own(&schedule_name);
                let Some(next) = journal::lock(&lock_path).map_err(spool_error)? else {
                    break;
                };
                schedule = next;
            }
            // Read before the pass, so work saved while it runs counts as new.
            let before = spool.journal_lengths();
            let _ = sender::pass(&spool);
            if spool.idle().map_err(spool_error)? {
                // A hook that saved work this soon after a wake-up started no drainer: watch for
                // it here. The watch is local, so the server is asked again only for work.
                while spool.woken_recently()
                    && (!spool.has_unread() || spool.idle().map_err(spool_error)?)
                {
                    std::thread::sleep(Duration::from_millis(500));
                }
                // Released before the last look: a hook that wakes from here on gets the lock.
                drop(schedule);
                if spool.idle().map_err(spool_error)? {
                    break;
                }
                let Some(again) = journal::lock(&lock_path).map_err(spool_error)? else {
                    break;
                };
                schedule = again;
                continue;
            }
            // The rest is retried after the pause. Work saved meanwhile does not wait for it.
            let retry = Instant::now() + pause;
            while Instant::now() < retry
                && !spool
                    .journal_lengths()
                    .iter()
                    .any(|(path, length)| before.get(path).is_none_or(|was| length > was))
            {
                std::thread::sleep(pause.min(Duration::from_millis(500)));
            }
            continue;
        } else if spool.config.path().is_some_and(|path| !path.exists()) {
            // A removed config: nothing here can send, and the next setup's hooks start anew.
            break;
        }
        std::thread::sleep(pause);
    }
    Ok(())
}

fn spool_error(error: io::Error) -> Error {
    Error::Config(format!(
        "outbox storage or recovery error ({})",
        error.kind()
    ))
}

pub(crate) fn register_before_refresh(config: &Config) -> io::Result<()> {
    transfer::register_before_refresh(&Spool::open(config)?)
}

impl Spool {
    /// Lets the next `kick` start a drainer however recently one was started. A drainer at work
    /// during an update leaves without sending once its binary is replaced.
    pub fn forget_wake(&self) {
        let _ = fs::remove_file(self.own("last-wake"));
    }

    pub fn kick(&self) {
        if cfg!(debug_assertions) && std::env::var_os("CAIRN_TEST_OUTBOX_MANUAL").is_some() {
            return;
        }
        let Some(config) = self.config.path() else {
            return;
        };
        // Read before the lock: this hook's work is saved, so a drainer still inside the window
        // sees it, even while another hook holds the lock.
        if self.woken_recently() || create_tree(&self.dir).is_err() {
            return;
        }
        let Ok(Some(_guard)) = journal::lock(&self.own("wake")) else {
            return;
        };
        if self.woken_recently() {
            return;
        }
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        if replace(&self.own("last-wake"), &now()).is_ok() {
            let _ = detach::start(&mut self.drainer(exe, config));
        }
    }

    /// The detached drainer of `config`.
    fn drainer(&self, executable: PathBuf, config: &Path) -> std::process::Command {
        let mut child = std::process::Command::new(executable);
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut child, 0);
        // It outlives the hook, so it does not stay in the hook's folder, which could then not be
        // deleted or its drive ejected: it runs in its spool, with full paths for what it inherits.
        let full = |path: &Path| std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        if let Some(outbox) = std::env::var_os("CAIRN_OUTBOX").filter(|path| !path.is_empty()) {
            child.env("CAIRN_OUTBOX", full(Path::new(&outbox)));
        }
        child
            .args(["outbox", "drain", "--scheduled"])
            .env("CAIRN_CONFIG", full(config))
            .current_dir(&self.dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        child
    }
}

/// Somebody else holds it: `None`.
pub(crate) fn lock(path: &Path) -> std::io::Result<Option<fs::File>> {
    journal::lock(path)
}

/// Starts this program once more, for work that nobody waits for. It outlives the caller.
pub(crate) fn background(config: &Config, args: &[&str]) -> std::io::Result<()> {
    let path = config
        .path()
        .ok_or_else(|| std::io::Error::other("no settings file"))?;
    let full = std::path::absolute(path)?;
    let mut child = std::process::Command::new(std::env::current_exe()?);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut child, 0);
    child
        .args(args)
        .env("CAIRN_CONFIG", &full)
        .current_dir(full.parent().unwrap_or(Path::new("/")))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    detach::start(&mut child)
}

#[cfg(test)]
mod tests;
