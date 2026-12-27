use super::journal::{Admission, Journal, Kind, Record, lock};
use super::{Spool, create_tree, fault, invalid, optional, read, replace, state_root, sync_dir};
use crate::hook::outbox::LegacyQueue;
use crate::setup::managed;
use cairn_core::capture::redact_sensitive_content as redact;
use cairn_core::id::{hex, sha256_hex};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File, TryLockError};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Deserialize, Serialize)]
struct Launcher {
    host: String,
    path: PathBuf,
    version: Option<String>,
}

fn remember(spool: &Spool, launcher: &Launcher) -> io::Result<()> {
    if !launcher.path.is_absolute() {
        return Err(invalid());
    }
    let inventory = spool.dir.join("launchers");
    create_tree(&inventory)?;
    let path = inventory.join(sha256_hex(&[
        &launcher.host,
        &launcher.path.to_string_lossy(),
    ]));
    if !path.exists()
        || launcher.version.as_ref().is_some_and(|version| {
            read::<Launcher>(&path)
                .map_or(true, |previous| previous.version.as_ref() != Some(version))
        })
    {
        replace(&path, launcher)?;
    }
    Ok(())
}

/// The program of a managed command line, in each form setup writes: POSIX `'…'`, PowerShell
/// `& '…'`, cmd.exe `@"…"`, or a path that needs no quotes.
fn program_of(command: &str) -> Option<PathBuf> {
    let program = if let Some(rest) = command.strip_prefix("& '") {
        // PowerShell doubles the apostrophes, typographic ones too.
        let mut chars = rest.split_once("' hook ")?.0.chars().peekable();
        let mut program = String::new();
        while let Some(c) = chars.next() {
            if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
                chars.next_if_eq(&c);
            }
            program.push(c);
        }
        program
    } else if let Some(rest) = command.trim_start_matches('@').strip_prefix('"') {
        rest.split_once("\" hook ")?.0.to_owned()
    } else if let Some(mut rest) = command.strip_prefix('\'') {
        // A POSIX word: quoted runs, with each apostrophe written as `'"'"'` between two of them.
        let mut program = String::new();
        loop {
            let (run, after) = rest.split_once('\'')?;
            program.push_str(run);
            let Some(more) = after.strip_prefix(r#""'"'"#) else {
                after.strip_prefix(" hook ")?;
                break program;
            };
            program.push('\'');
            rest = more;
        }
    } else {
        command.split_once(" hook ")?.0.to_owned()
    };
    Some(PathBuf::from(program))
}

/// Collects the launcher of every managed command, and in `unread` each command that does not name
/// one by an absolute path: that one holds the cutover. The retired Python hook is exempt.
fn hook_paths<'a>(value: &'a Value, paths: &mut Vec<PathBuf>, unread: &mut Vec<&'a str>) {
    match value {
        Value::Array(values) => values
            .iter()
            .for_each(|value| hook_paths(value, paths, unread)),
        Value::Object(fields) => {
            let exec = fields.contains_key("args");
            // Codex runs `commandWindows` on Windows and `command` elsewhere: each on its own.
            for key in ["command", "commandWindows"] {
                let Some(line) = fields.get(key).and_then(Value::as_str) else {
                    continue;
                };
                // Claude Code's exec form: `command` is the program itself.
                let exec_form = exec && key == "command";
                if !(managed(value) && exec_form || !exec_form && line.contains(" --cairn-managed"))
                {
                    continue;
                }
                let program = if exec_form {
                    Some(PathBuf::from(line))
                } else {
                    program_of(line)
                };
                match program.filter(|program| program.is_absolute()) {
                    Some(program) => paths.push(program),
                    None if line.contains("cairn_hook.py") => {}
                    None => unread.push(line),
                }
            }
            fields
                .values()
                .for_each(|value| hook_paths(value, paths, unread));
        }
        _ => {}
    }
}

/// Records the executables the managed hook commands name. A file that cannot be read is reported
/// after the other hosts are recorded: it must not lose theirs.
fn read_launchers(spool: &Spool) -> io::Result<()> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .ok_or_else(invalid)?;
    let mut unreadable = Ok(());
    for (host, file) in crate::setup::hook_files(Path::new(&home)) {
        match launcher_paths(host, &file) {
            Ok(paths) => {
                for path in paths {
                    let host = host.to_owned();
                    let version = None;
                    remember(
                        spool,
                        &Launcher {
                            host,
                            path,
                            version,
                        },
                    )?;
                }
            }
            Err(error) => {
                let what = format!("{} ({error})", file.display());
                unreadable = Err(io::Error::new(error.kind(), what));
            }
        }
    }
    unreadable
}

fn launcher_paths(host: &str, file: &Path) -> io::Result<Vec<PathBuf>> {
    let content = match fs::read_to_string(file) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut paths = Vec::new();
    match host {
        "opencode" => {
            if let Some(value) = content
                .lines()
                .find_map(|line| line.strip_prefix("const EXE = "))
            {
                paths.push(serde_json::from_str(value).map_err(io::Error::other)?);
            }
        }
        "hermes" => {
            if let Some(value) = content
                .lines()
                .find_map(|line| line.strip_prefix("EXE, CONFIG = "))
            {
                let [exe, _]: [PathBuf; 2] =
                    serde_json::from_str(value).map_err(io::Error::other)?;
                paths.push(exe);
            }
        }
        _ => {
            if content.contains("--cairn-managed") {
                let value: Value = serde_json::from_str(&content).map_err(io::Error::other)?;
                let mut unread = Vec::new();
                hook_paths(&value, &mut paths, &mut unread);
                if let Some(command) = unread.first() {
                    let what = format!("cannot read the program of: {}", redact(command));
                    return Err(io::Error::new(io::ErrorKind::InvalidData, what));
                }
            }
        }
    }
    if matches!(host, "opencode" | "hermes")
        && content.contains(" --cairn-managed")
        && paths.is_empty()
    {
        return Err(invalid());
    }
    Ok(paths)
}

pub(super) fn record_paths(spool: &Spool) -> io::Result<()> {
    remember(
        spool,
        &Launcher {
            host: "hook".to_owned(),
            path: std::env::current_exe()?,
            version: Some(crate::update::VERSION.to_owned()),
        },
    )?;
    let mut sources = Vec::new();
    if let Some(config) = spool.config.path()
        && let Some(parent) = config.parent()
    {
        sources.push(parent.join("outbox.json"));
    }
    if let Some(path) = std::env::var_os("CAIRN_OUTBOX").filter(|path| !path.is_empty()) {
        sources.push(PathBuf::from(path));
    }
    let root = spool.dir.join("legacy-paths");
    create_tree(&root)?;
    for path in sources {
        let path = std::path::absolute(path)?;
        let key = root.join(sha256_hex(&[&path.to_string_lossy()]));
        if !key.exists() {
            replace(&key, &path)?;
        }
    }
    Ok(())
}

pub(super) fn register_before_refresh(spool: &Spool) -> io::Result<()> {
    record_paths(spool)?;
    read_launchers(spool)
}

pub(super) fn executable_digest(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 32768];
    loop {
        let len = file.read(&mut buffer)?;
        if len == 0 {
            return Ok(digest.finalize().into());
        }
        digest.update(&buffer[..len]);
    }
}

/// Says what could not be checked: a bare I/O error would not tell the user where to look.
fn unchecked(what: impl std::fmt::Display) -> impl FnOnce(io::Error) -> io::Error {
    move |error| io::Error::new(error.kind(), format!("{what} ({error})"))
}

pub(super) fn blockers(spool: &Spool) -> io::Result<Option<String>> {
    record_paths(spool).map_err(unchecked("legacy outbox locations cannot be recorded"))?;
    if let Err(error) = read_launchers(spool) {
        return Ok(Some(format!(
            "cutover waits for readable managed hook configuration: {error}"
        )));
    }
    let current_digest = std::env::current_exe()
        .and_then(|current| executable_digest(&current))
        .map_err(unchecked("this executable cannot be read"))?;
    let mut seen = BTreeSet::new();
    let launchers = spool.dir.join("launchers");
    let unread = || {
        format!(
            "a launcher record cannot be read in {}",
            launchers.display()
        )
    };
    for entry in fs::read_dir(&launchers).map_err(unchecked(unread()))? {
        let launcher: Launcher = entry
            .and_then(|entry| read(&entry.path()))
            .map_err(unchecked(unread()))?;
        if !seen.insert(launcher.path.clone()) {
            continue;
        }
        match executable_digest(&launcher.path) {
            Ok(digest) if digest == current_digest => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            _ => {
                return Ok(Some(format!(
                    "cutover waits for {}: old or unverifiable executable at {}",
                    launcher.host,
                    launcher.path.display()
                )));
            }
        }
    }
    let fixture = cfg!(debug_assertions) && std::env::var_os("CAIRN_TEST_OUTBOX_MANUAL").is_some();
    // Each process records itself under its own state folder.
    let mut folders = spool.other_folders();
    folders.push(state_root()?);
    if !fixture
        && let Some(pid) = older_writer(&seen, &folders)
            .map_err(unchecked("running processes cannot be listed"))?
    {
        return Ok(Some(format!(
            "cutover waits for possible legacy hook process {pid} to exit"
        )));
    }
    Ok(None)
}

/// A lock held for this process's life on a file named by its process ID and executable: the
/// cutover check's proof that the process runs this executable, and is not an older hook.
pub(crate) struct Running {
    path: PathBuf,
    _lock: File,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// The record of process `pid` below `folder`, if it runs the executable this process was started
/// from.
fn running_file(folder: &Path, pid: u32) -> io::Result<PathBuf> {
    let file = std::env::current_exe()?.metadata()?;
    let modified = file
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    #[cfg(unix)]
    let replaced = {
        use std::os::unix::fs::MetadataExt;
        format!("{}.{}.{}", file.ino(), file.ctime(), file.ctime_nsec())
    };
    #[cfg(not(unix))]
    let replaced = "";
    let name = format!("{pid}-{}-{}-{replaced}", file.len(), modified.as_nanos());
    Ok(folder.join("running").join(name))
}

/// Without the record this process only counts as possibly old, so a failure is not an error.
pub(crate) fn register_process() -> Option<Running> {
    let path = running_file(&state_root().ok()?, std::process::id()).ok()?;
    create_tree(path.parent()?).ok()?;
    let _lock = lock(&path).ok()??;
    Some(Running { path, _lock })
}

/// Removes the records killed processes left. The lock is shared, so a cutover check that looks at
/// one meanwhile still sees that nothing runs.
pub(crate) fn forget_killed_processes() {
    let Ok(folder) = state_root() else {
        return;
    };
    for record in fs::read_dir(folder.join("running"))
        .into_iter()
        .flatten()
        .flatten()
    {
        // A new process creates its record a moment before it locks it.
        let new = record
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age.as_secs() < 60));
        if !new && File::open(record.path()).is_ok_and(|file| file.try_lock_shared().is_ok()) {
            let _ = fs::remove_file(record.path());
        }
    }
}

/// A record that nothing holds was left by a killed process and proves nothing.
fn runs_this_executable(folders: &[PathBuf], pid: u32) -> bool {
    folders.iter().any(|folder| {
        running_file(folder, pid)
            .and_then(File::open)
            .is_ok_and(|file| matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)))
    })
}

fn older_writer(paths: &BTreeSet<PathBuf>, folders: &[PathBuf]) -> io::Result<Option<u32>> {
    let user = std::env::var("USER").unwrap_or_default();
    let output = if cfg!(windows) {
        std::process::Command::new("powershell").args([
            "-NoProfile", "-NonInteractive", "-Command",
            "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId)`t$($_.ExecutablePath)`t$($_.CommandLine)\" }"
        ]).output()?
    } else if user.is_empty() {
        std::process::Command::new("ps")
            .args(["-axo", "pid=,comm="])
            .output()?
    } else {
        std::process::Command::new("ps")
            .args(["-U", &user, "-o", "pid=,comm="])
            .output()?
    };
    if !output.status.success() {
        return Err(io::Error::other("could not verify legacy processes"));
    }
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let listed = if cfg!(windows) {
            windows_process(line).map(|(pid, program, command)| (pid, program, Some(command)))
        } else {
            line.trim()
                .split_once(char::is_whitespace)
                .and_then(|(pid, program)| Some((pid.parse().ok()?, program.trim(), None)))
        };
        let Some((pid, program, command_line)) = listed else {
            continue;
        };
        let path = Path::new(program);
        if pid != std::process::id()
            && (paths.contains(path)
                || path
                    .file_name()
                    .is_some_and(|name| name == "cairn" || name == "cairn.exe"))
            && !runs_this_executable(folders, pid)
            && !runs_mcp(pid, program, command_line)
        {
            return Ok(Some(pid));
        }
    }
    Ok(None)
}

/// An MCP server serves tools and never touches the legacy capture queue. Only its arguments say
/// so: the process name does not (Linux `comm` is `cairn`, the arguments hold the whole path).
fn runs_mcp(pid: u32, program: &str, command_line: Option<&str>) -> bool {
    if let Some(command_line) = command_line {
        return line_runs_mcp(command_line, program);
    }
    if cfg!(target_os = "linux") {
        return fs::read(format!("/proc/{pid}/cmdline"))
            .is_ok_and(|cmdline| cmdline_runs_mcp(&cmdline));
    }
    std::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "args="])
        .output()
        .is_ok_and(|args| line_runs_mcp(&String::from_utf8_lossy(&args.stdout), program))
}

/// Whether the first argument of a printed command line is `mcp`. The executable is removed
/// whole where the line starts with it or quotes it, because its path may hold spaces.
pub(super) fn line_runs_mcp(command_line: &str, program: &str) -> bool {
    let line = command_line.trim();
    let arguments = match line.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"').map(|(_, rest)| rest),
        None => line
            .strip_prefix(program)
            .or_else(|| line.split_once(char::is_whitespace).map(|(_, rest)| rest)),
    };
    arguments.and_then(|arguments| arguments.split_whitespace().next()) == Some("mcp")
}

/// The same for `/proc/<pid>/cmdline`, whose arguments are separated by NUL bytes.
pub(super) fn cmdline_runs_mcp(cmdline: &[u8]) -> bool {
    cmdline.split(|byte| *byte == 0).nth(1) == Some(b"mcp".as_slice())
}

/// One line of the Windows process listing: ID, executable and command line, tab separated.
pub(super) fn windows_process(line: &str) -> Option<(u32, &str, &str)> {
    let mut fields = line.splitn(3, '\t');
    Some((
        fields.next()?.trim().parse().ok()?,
        fields.next()?,
        fields.next()?.trim(),
    ))
}

/// The legacy files at every recorded location, and why one of them could not be searched.
fn inventory(spool: &Spool) -> io::Result<(BTreeSet<PathBuf>, Option<String>)> {
    let mut files = BTreeSet::new();
    let mut unsearched = None;
    for entry in fs::read_dir(spool.dir.join("legacy-paths"))? {
        let Ok(main) = entry.and_then(|entry| read::<PathBuf>(&entry.path())) else {
            unsearched = Some("cutover waits: a legacy location record cannot be read".to_owned());
            continue;
        };
        let parent = main.parent().ok_or_else(invalid)?;
        let base = main
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(invalid)?;
        let listing = match fs::read_dir(parent).and_then(Iterator::collect::<io::Result<Vec<_>>>) {
            Ok(listing) => listing,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                unsearched = Some(format!(
                    "cutover waits: cannot list {} ({error})",
                    parent.display()
                ));
                continue;
            }
        };
        for entry in listing {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".json")
                && (name == base
                    || name.strip_prefix(base).is_some_and(|tail| {
                        tail.starts_with(".closes.") || tail.starts_with(".spill.")
                    })
                    || name.starts_with("outbox.")
                        && name[7..].split('.').next().is_some_and(|part| {
                            part.len() == 32 && part.bytes().all(|byte| byte.is_ascii_hexdigit())
                        }))
            {
                files.insert(entry.path());
            }
        }
    }
    Ok((files, unsearched))
}

pub(super) fn unretired_sessions(spool: &Spool) -> io::Result<BTreeSet<String>> {
    let mut sessions = BTreeSet::new();
    for file in inventory(spool)?.0 {
        if let Ok(queue) = read::<LegacyQueue>(&file)
            && queue.origin == spool.config.url()
        {
            for event in queue.events {
                if let Some(session) = event.body["session_id"].as_str() {
                    sessions.insert(sha256_hex(&[session]));
                }
            }
        }
    }
    // Retired sources whose records have not reached their session's prefix yet.
    for manifest in unpublished(spool)? {
        if let Ok(record) = read::<Import>(&manifest) {
            sessions.insert(sha256_hex(&[&record.session]));
        }
    }
    Ok(sessions)
}

/// The import manifests that are not published yet, in their order.
fn unpublished(spool: &Spool) -> io::Result<Vec<PathBuf>> {
    let mut manifests = Vec::new();
    let entries = match fs::read_dir(spool.dir.join("legacy-imports")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(manifests),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let manifest = entry?.path();
        if manifest.extension().is_none() && !manifest.with_extension("published").exists() {
            manifests.push(manifest);
        }
    }
    manifests.sort();
    Ok(manifests)
}

fn locks(files: &BTreeSet<PathBuf>) -> io::Result<Option<Vec<File>>> {
    let mut roots: [BTreeSet<PathBuf>; 3] = Default::default();
    for file in files {
        let base = file
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(invalid)?;
        let capture = base.split(".closes.json").next().unwrap_or(base);
        let capture = capture.split(".spill.").next().unwrap_or(capture);
        for (group, suffix) in roots
            .iter_mut()
            .zip([".replay.lock", ".lock", ".closes.json.lock"])
        {
            group.insert(file.with_file_name(format!("{capture}{suffix}")));
        }
    }
    let mut held = Vec::new();
    for path in roots.into_iter().flatten() {
        let Some(guard) = lock(&path)? else {
            return Ok(None);
        };
        held.push(guard);
    }
    Ok(Some(held))
}

#[derive(Deserialize, Serialize)]
struct Import {
    session: String,
    source: PathBuf,
    digest: String,
    admission: Admission,
}

// Records are kept in the manifest and in the retired private source. Manifest identity
// survives a crash before retirement and before or during publication of a prefix.
pub(super) fn import(
    spool: &Spool,
    current: &super::Route,
    pending: &BTreeSet<String>,
) -> io::Result<(bool, Option<String>)> {
    let (files, unsearched) = inventory(spool)?;
    if unsearched.is_some() {
        return Ok((false, unsearched));
    }
    let Some(_legacy_locks) = locks(&files)? else {
        return Ok((
            false,
            Some("cutover waits for a legacy replay or write lock".to_owned()),
        ));
    };
    if files != inventory(spool)?.0 {
        return Ok((
            false,
            Some("legacy inputs changed during cutover".to_owned()),
        ));
    }
    let imports_dir = spool.dir.join("legacy-imports");
    create_tree(&imports_dir)?;
    let mut unseen = false;
    let mut records = BTreeMap::<PathBuf, VecDeque<(u64, bool, Import)>>::new();
    let mut originals = BTreeMap::new();
    let mut paths_by_session = BTreeMap::<String, BTreeSet<PathBuf>>::new();
    for file in files {
        let bytes = match fs::read(&file) {
            Ok(bytes) => bytes,
            Err(_) => {
                unseen = true;
                continue;
            }
        };
        let digest = hex(&Sha256::digest(&bytes));
        let queue: LegacyQueue = match serde_json::from_slice(&bytes) {
            Ok(queue) => queue,
            Err(_) => {
                unseen = true;
                continue;
            }
        };
        if queue.origin != spool.config.url() {
            continue;
        }
        if !matches!(queue.version, 3 | 4) {
            unseen = true;
            continue;
        }
        if !queue.device.bytes().all(|byte| byte.is_ascii_hexdigit()) || queue.device.len() != 32 {
            unseen = true;
            continue;
        }
        let saved = optional::<super::Route>(&spool.dir.join("owners").join(&queue.device))?
            .map(|saved| saved.owner);
        // A token whose replacement is still being checked would be held for good if read now.
        if saved
            .as_ref()
            .and_then(|saved| saved.device.as_ref())
            .is_some_and(|device| pending.contains(device))
        {
            let reason = "cutover waits for a replaced device token's work to be handed over";
            return Ok((false, Some(reason.to_owned())));
        }
        let known = queue.device == spool.fingerprint
            || saved.is_some_and(|saved| {
                saved == current.owner || super::sender::ours(&saved, current)
            });
        // Another config file's own queue: its drainer imports it.
        if !known && spool.other_tokens().contains(&queue.device) {
            continue;
        }
        for mut event in queue.events {
            let Some(session) = event.body["session_id"]
                .as_str()
                .filter(|session| !session.is_empty())
                .map(str::to_owned)
            else {
                unseen = true;
                continue;
            };
            let close =
                queue.version == 4 && event.path.as_deref() == Some("/cairn-memory/session/end");
            if !known || close != (queue.version == 4) || close != event.path.is_some() {
                hold_session(
                    spool,
                    &session,
                    "legacy source ownership or kind is unresolved",
                )?;
                unseen = true;
                continue;
            }
            if let Some(chat) = event
                .body
                .pointer_mut("/context/chat")
                .and_then(Value::as_object_mut)
            {
                chat.remove("sender_id_hash");
                chat.remove("owner");
            }
            // Older releases queue a capture with its delivery report inside. Only `/observe` takes
            // that: an ordered request reports for itself and refuses the capture otherwise.
            if let Some(body) = event.body.as_object_mut() {
                for field in ["outbox_depth", "hook_error_class", "hook_error_at"] {
                    body.remove(field);
                }
            }
            let canonical = file.parent().ok_or_else(invalid)?;
            let sources = paths_by_session.entry(session.clone()).or_default();
            sources.insert(canonical.to_path_buf());
            let entry = serde_json::to_string(&event.body).map_err(io::Error::other)?;
            let id = sha256_hex(&[&queue.device, &session, &event.event_id, &entry]);
            if close {
                event.body["close_id"] = json!(id);
            }
            records.entry(file.clone()).or_default().push_back((
                event.queued_at,
                close,
                Import {
                    session,
                    source: file.clone(),
                    digest: digest.clone(),
                    admission: Admission {
                        id,
                        fingerprint: queue.device.clone(),
                        chain: String::new(),
                        at: event.queued_at / 1_000_000_000,
                        kind: if close { Kind::Close } else { Kind::Capture },
                        body: event.body,
                        imported: true,
                        agent: None,
                    },
                },
            ));
        }
        if known {
            originals.insert(file, digest);
        }
    }
    let mut order = 0_u64;
    let mut added = BTreeSet::new();
    while let Some(queue) = records
        .values_mut()
        .filter(|queue| !queue.is_empty())
        .min_by_key(|queue| queue.front().map(|(at, close, _)| (*at, *close)))
    {
        let (_, _, record) = queue.pop_front().ok_or_else(invalid)?;
        if !added.insert(record.admission.id.clone()) {
            continue;
        }
        if paths_by_session[&record.session].len() > 1 {
            hold_session(
                spool,
                &record.session,
                "independent legacy sources have no proven relative order",
            )?;
        }
        let path = imports_dir.join(format!("{order:016x}-{}", record.admission.id));
        if !path.exists() {
            replace(&path, &record)?;
        }
        order += 1;
    }
    fault("import-manifest");
    for (file, digest) in &originals {
        let current = hex(&Sha256::digest(fs::read(file)?));
        if current != *digest {
            return Ok((
                false,
                Some("legacy inputs changed during cutover".to_owned()),
            ));
        }
    }
    // Publication follows retirement and is resumable even when the last rename already happened.
    for (file, digest) in originals {
        let mut retired = file.as_os_str().to_os_string();
        retired.push(format!(".cairn-retired-{digest}"));
        fs::rename(&file, retired)?;
        sync_dir(file.parent().ok_or_else(invalid)?)?;
    }
    fault("import-retire");
    // A session's records publish in order, so a journal that cannot be read stops only its own:
    // the session stays held while any record of it is unpublished, and a later pass retries.
    let mut waiting = BTreeSet::new();
    for manifest in unpublished(spool)? {
        let record: Import =
            read(&manifest).map_err(unchecked("an import record cannot be read"))?;
        if waiting.contains(&record.session) {
            continue;
        }
        let session = record.session.clone();
        if publish(spool, record).is_err() {
            waiting.insert(session);
            continue;
        }
        fault("import-append");
        replace(&manifest.with_extension("published"), &true)?;
    }
    let note = if !waiting.is_empty() {
        Some("legacy input waits for a session journal that cannot be read")
    } else if unseen {
        Some("legacy inventory contains private unreadable or unattributed input")
    } else {
        None
    };
    Ok((true, note.map(str::to_owned)))
}

/// Appends an imported record to its session's imported prefix, once.
fn publish(spool: &Spool, record: Import) -> io::Result<()> {
    let live = Journal::new(&spool.sessions(), &record.session);
    if live.dir.join("initial").exists() && live.checkpoint()?.ticket > 1 {
        hold_session(
            spool,
            &record.session,
            "legacy input was discovered behind the committed prefix",
        )?;
    }
    let root = spool.dir.join("imported");
    create_tree(&root)?;
    let journal = Journal::new(&root, &record.session);
    let mut exists = false;
    if journal.dir.join("initial").exists() {
        let state = journal.checkpoint()?;
        journal.scan(&state, |frame| {
            if let Record::Admission(admission) = &frame.record {
                exists |= admission.id == record.admission.id;
            }
        })?;
    }
    if !exists {
        journal.append(&Record::Admission(record.admission))?;
    }
    Ok(())
}

fn hold_session(spool: &Spool, session: &str, reason: &str) -> io::Result<()> {
    let holds = spool.dir.join("holds");
    create_tree(&holds)?;
    replace(&holds.join(sha256_hex(&[session])), &reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRIVE: &str = if cfg!(windows) { "C:" } else { "" };

    #[test]
    fn an_exec_form_handler_names_its_launcher() {
        let file = std::env::temp_dir().join(cairn_core::id::new_id("launcher-test"));
        let launcher = format!("{DRIVE}/opt/cairn dir/cairn");
        let handler = json!({"type": "command", "command": launcher,
            "args": ["hook", "Stop", "--agent", "claude", "--config", format!("{DRIVE}/c.json"), "--cairn-managed"]});
        // The user's own exec-form hook is not one of Cairn's launchers.
        let other =
            json!({"type": "command", "command": format!("{DRIVE}/opt/other"), "args": ["hook"]});
        let settings = json!({"hooks": {"Stop": [{"hooks": [handler, other]}]}});
        fs::write(&file, settings.to_string()).unwrap();
        assert_eq!(
            launcher_paths("claude", &file).unwrap(),
            [PathBuf::from(launcher)]
        );
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn every_written_command_form_names_its_launcher() {
        let file = std::env::temp_dir().join(cairn_core::id::new_id("launcher-test"));
        let handlers: Vec<Value> = [
            // POSIX, PowerShell, cmd.exe and a path that needs no quotes.
            format!(r#"'{DRIVE}/opt/o'"'"'brien/cairn' hook Stop --cairn-managed"#),
            format!("& '{DRIVE}/opt/o''neil \u{2019}\u{2019}b/cairn' hook Stop --cairn-managed"),
            format!(r#"@"{DRIVE}/opt/a hook dir/cairn" hook Stop --cairn-managed"#),
            format!("{DRIVE}/opt/plain/cairn hook Stop --cairn-managed"),
            // The quoted word is read whole, whatever it holds.
            format!(r#"'{DRIVE}/opt/my hook o'"'"' hook /cairn' hook Stop --cairn-managed"#),
        ]
        .iter()
        .map(|command| json!({"type": "command", "command": command}))
        .collect();
        fs::write(&file, json!({"Stop": [{"hooks": handlers}]}).to_string()).unwrap();
        assert_eq!(
            launcher_paths("grok", &file).unwrap(),
            [
                "/opt/o'brien/cairn",
                "/opt/o'neil \u{2019}b/cairn",
                "/opt/a hook dir/cairn",
                "/opt/plain/cairn",
                "/opt/my hook o' hook /cairn"
            ]
            .map(|path| PathBuf::from(format!("{DRIVE}{path}")))
        );
        fs::remove_file(file).unwrap();
    }

    /// Codex runs `commandWindows` on Windows: its launcher is checked like `command`'s.
    #[test]
    fn both_codex_command_fields_name_their_launchers() {
        let file = std::env::temp_dir().join(cairn_core::id::new_id("launcher-test"));
        let read = |windows: &str| {
            let handler = json!({"command": format!("'{DRIVE}/opt/a/cairn' hook Stop --cairn-managed"),
                "commandWindows": windows});
            fs::write(&file, json!({"Stop": [{"hooks": [handler]}]}).to_string()).unwrap();
            launcher_paths("codex", &file)
        };
        assert_eq!(
            read(&format!(
                "& '{DRIVE}/opt/b dir/cairn' hook Stop --cairn-managed"
            ))
            .unwrap(),
            ["/opt/a/cairn", "/opt/b dir/cairn"]
                .map(|path| PathBuf::from(format!("{DRIVE}{path}")))
        );
        let error = read("wrapper --cairn-managed").unwrap_err().to_string();
        assert!(error.contains("wrapper --cairn-managed"), "{error}");
        // A line that is not Cairn's names no launcher.
        assert_eq!(
            read("other.exe").unwrap(),
            [PathBuf::from(format!("{DRIVE}/opt/a/cairn"))]
        );
        fs::remove_file(file).unwrap();
    }

    /// Every old launcher is verified before the cutover: one that cannot be named holds it.
    #[test]
    fn a_command_whose_launcher_cannot_be_named_is_an_error_that_names_it() {
        let file = std::env::temp_dir().join(cairn_core::id::new_id("launcher-test"));
        let read = |handler: Value| {
            fs::write(&file, json!({"Stop": [{"hooks": [handler]}]}).to_string()).unwrap();
            launcher_paths("grok", &file)
        };
        for command in [
            "wrapper --cairn-managed",
            "relative hook Stop --cairn-managed",
            &format!("& '{DRIVE}/opt/cairn hook Stop --cairn-managed"),
        ] {
            let error = read(json!({"command": command})).unwrap_err().to_string();
            assert!(error.contains(command), "{error}");
        }
        let exec = json!({"command": "cairn", "args": ["hook", "Stop", "--cairn-managed"]});
        assert!(read(exec).is_err());
        let token = format!("cairn-device-{}", "0".repeat(64));
        let secret = json!({"command": format!("TOKEN={token} wrapper --cairn-managed")});
        let error = read(secret).unwrap_err().to_string();
        assert!(!error.contains(&token), "{error}");
        // The retired Python hook has no launcher to verify.
        let python =
            json!({"command": format!("python3 {DRIVE}/opt/cairn_hook.py --cairn-managed")});
        assert_eq!(read(python).unwrap(), Vec::<PathBuf>::new());
        fs::remove_file(file).unwrap();
    }
}
