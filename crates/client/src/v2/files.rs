//! Files on this computer: those on their way to the server, and copies of those that an agent opened here.
//!
//! A save copies a file at once, because a chat program may delete its attachment. A process of its own sends the
//! copy in parts, and goes on after a break.

use super::here::Here;
use super::tools::Link;
use crate::hook::spool::{self, state_root};
use crate::{Client, Config, Error, create_private_dir, project, write_private};
use cairn_core::account::ClientKind;
use cairn_core::id::{new_id, now_seconds, sha256_hex};
use cairn_core::v2::at::At;
use cairn_core::v2::file::{
    self, Arrived, FileOf, FileState, HEAD, has_secret, holds_keys, holds_secret, is_text, kind_of,
    local_name, size_text,
};
use cairn_core::v2::memory::{MAX_FILES, NewFile};
use cairn_core::v2::reply::Memory;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const BUFFER: usize = 1 << 20;
/// A proxy may refuse larger ones. Below this it refuses everything.
const SMALLEST_PART: usize = 256 * 1024;
/// For one part on a slow line.
const PART_TIME: Duration = Duration::from_secs(900);
const AGAIN: Duration = Duration::from_secs(30);
/// Without any progress for this long the process ends. The next hook starts it again.
const PATIENCE: Duration = Duration::from_secs(600);
/// How often a hook may start it while files wait.
const WAKE: i64 = 60;
const DAY: i64 = 86_400;
/// A copy goes this long after its last use, and a file that the server doesn't want after this long too.
const KEPT: i64 = 30 * DAY;
const MEMORIES: &str = "/cairn-memory/v2/memories";

/// The folder of one server: `out` holds what still has to be sent, `copies` what was opened here.
pub(crate) struct Shelf {
    root: PathBuf,
    config: Config,
}

/// One file in `out`, beside its bytes.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Waiting {
    code: String,
    n: i16,
    name: String,
    hash: String,
    size: u64,
    at: i64,
    /// Since when the server says that it knows no such file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unknown_since: Option<i64>,
}

/// A file that was copied for a memory that isn't saved yet. Dropped, its copy goes.
pub(crate) struct Taken {
    pub file: NewFile,
    folder: PathBuf,
    kept: bool,
}

impl Drop for Taken {
    fn drop(&mut self) {
        if !self.kept {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }
}

fn cannot(what: &str, path: &Path, error: &io::Error) -> Error {
    Error::Input(format!("cannot {what} {}: {error}", path.display()))
}

fn refused(refusal: cairn_core::v2::Refusal) -> Error {
    Error::Input(refusal.to_string())
}

impl Shelf {
    pub fn open(config: &Config) -> io::Result<Self> {
        Ok(Self {
            root: state_root()?
                .join("files")
                .join(&sha256_hex(&[config.url()])[..16]),
            config: config.clone(),
        })
    }

    fn out(&self) -> PathBuf {
        self.root.join("out")
    }

    fn copies(&self) -> PathBuf {
        self.root.join("copies")
    }

    /// Copies each file that an agent names, and counts its hash while it copies.
    pub fn take(&self, here: &Here, paths: &[String]) -> Result<Vec<Taken>, Error> {
        if paths.len() > MAX_FILES {
            return Err(Error::Input(format!(
                "validation: `files` holds at most {MAX_FILES}, and these are {}.",
                paths.len()
            )));
        }
        let mut all: Vec<Taken> = Vec::new();
        for path in paths {
            let taken = self.take_one(here, path)?;
            if !all.iter().any(|one| one.file.hash == taken.file.hash) {
                all.push(taken);
            }
        }
        Ok(all)
    }

    fn take_one(&self, here: &Here, named: &str) -> Result<Taken, Error> {
        let path = find(here, named)
            .ok_or_else(|| Error::Input(format!("validation: There is no file {named} here.")))?;
        let real = path
            .canonicalize()
            .map_err(|error| cannot("read", &path, &error))?;
        let name = name_of(&path);
        if crate::hook::git::ignored(real.parent().unwrap_or(&real), None) {
            return Err(Error::Input(format!(
                "validation: {name} lies in a folder with .cairnignore, so Cairn stays out of it."
            )));
        }
        let mut from = File::open(&real).map_err(|error| cannot("read", &path, &error))?;
        let mut head = Vec::new();
        Read::by_ref(&mut from)
            .take(HEAD as u64)
            .read_to_end(&mut head)
            .and_then(|_| from.seek(SeekFrom::Start(0)))
            .map_err(|error| cannot("read", &path, &error))?;
        let kind = kind_of(&head);
        if [&path, &real]
            .iter()
            .any(|path| holds_keys(&path.to_string_lossy(), kind))
        {
            return Err(refused(holds_secret(&name)));
        }
        let folder = self.out().join(format!("new-{}", new_id("f")));
        create_private_dir(&folder).map_err(|error| cannot("make", &folder, &error))?;
        let mut taken = Taken {
            file: NewFile {
                name: name.clone(),
                hash: String::new(),
                size: 0,
                kind: kind.to_owned(),
                path: None,
                commit: None,
            },
            folder,
            kept: false,
        };
        let to = taken.folder.join("bytes");
        let mut out = private_file(&to, true).map_err(|error| cannot("write", &to, &error))?;
        let mut lines = is_text(&head).then(Lines::default);
        let (mut sha, mut size) = (Sha256::new(), 0);
        each_part(&mut from, |part| {
            sha.update(part);
            size += part.len() as u64;
            if let Some(lines) = &mut lines
                && lines.add(part).is_some_and(|text| has_secret(&text, &name))
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            out.write_all(part)
        })
        .map_err(|error| match (error.kind(), &lines) {
            (io::ErrorKind::PermissionDenied, Some(_)) => refused(holds_secret(&name)),
            _ => cannot("copy", &path, &error),
        })?;
        if lines.is_some_and(|lines| has_secret(&lines.rest(), &name)) {
            return Err(refused(holds_secret(&name)));
        }
        out.sync_all()
            .map_err(|error| cannot("write", &to, &error))?;
        taken.file.hash = hex(&sha.finalize());
        taken.file.size = size;
        (taken.file.path, taken.file.commit) = in_repository(here, &real);
        Ok(taken)
    }

    /// The memory is saved. What the server hasn't got stays here until it is sent.
    pub fn keep(&self, taken: Vec<Taken>, code: &str, files: &[FileOf]) -> Result<(), Error> {
        let mut any = false;
        for mut one in taken {
            let Some(file) = files.iter().find(|file| {
                file.hash == one.file.hash
                    && file.state != FileState::Here
                    && file.state != FileState::Blanked
            }) else {
                continue;
            };
            let waiting = Waiting {
                code: code.to_owned(),
                n: file.n,
                name: one.file.name.clone(),
                hash: one.file.hash.clone(),
                size: one.file.size,
                at: now_seconds(),
                unknown_since: None,
            };
            write_private(
                &one.folder.join("file.json"),
                json!(waiting).to_string().as_bytes(),
            )
            .map_err(|error| cannot("write", &one.folder, &error))?;
            let to = self.out().join(format!("{code}-{}", file.n));
            // The same words were saved twice. One copy is enough.
            if !to.exists() {
                fs::rename(&one.folder, &to).map_err(|error| cannot("keep", &to, &error))?;
                one.kept = true;
            }
            any = true;
        }
        if any {
            self.start(true);
        }
        Ok(())
    }

    fn waiting(&self) -> Vec<(PathBuf, Waiting)> {
        let mut all: Vec<(PathBuf, Waiting)> = fs::read_dir(self.out())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let text = fs::read(entry.path().join("file.json")).ok()?;
                Some((entry.path(), serde_json::from_slice(&text).ok()?))
            })
            .collect();
        all.sort_by_key(|(_, one)| (one.at, one.code.clone(), one.n));
        all
    }

    /// Every hook asks this. It must cost nothing when no file was ever used here.
    pub fn kick(config: &Config) {
        let Ok(shelf) = Self::open(config) else {
            return;
        };
        if !shelf.root.is_dir() {
            return;
        }
        let some = |folder: PathBuf| fs::read_dir(folder).is_ok_and(|mut all| all.next().is_some());
        let tended = || now_seconds() - stamp(&shelf.root.join("tended")) > DAY;
        if some(shelf.out()) || (tended() && some(shelf.copies())) {
            shelf.start(false);
        }
    }

    fn start(&self, now: bool) {
        if cfg!(debug_assertions) && std::env::var_os("CAIRN_TEST_OUTBOX_MANUAL").is_some() {
            return;
        }
        let woken = self.root.join("woken");
        if !now && now_seconds() - stamp(&woken) < WAKE {
            return;
        }
        let _ = write_private(&woken, now_seconds().to_string().as_bytes());
        let _ = spool::background(&self.config, &["files", "send"]);
    }

    /// Sends everything that waits. Only one process does it, and it also takes what comes meanwhile.
    fn send(&self) -> Result<(), Error> {
        create_private_dir(&self.root).map_err(|error| cannot("make", &self.root, &error))?;
        let lock = self.root.join("sending");
        let Ok(Some(_alone)) = spool::lock(&lock) else {
            return Ok(());
        };
        let client = Client::identified(self.config.clone(), PART_TIME, "", ClientKind::Hook);
        let mut sender = Sender {
            client: &client,
            at: At::default().header(),
            part: file::PART,
        };
        let mut moved = Instant::now();
        loop {
            let waiting = self.waiting();
            if waiting.is_empty() {
                break;
            }
            let (mut problem, mut left) = (None, false);
            for (folder, mut one) in waiting {
                match sender.send(&folder, &one) {
                    Ok(()) => {
                        let _ = fs::remove_dir_all(&folder);
                        moved = Instant::now();
                    }
                    Err(Stop::Unknown) => {
                        let since = *one.unknown_since.get_or_insert_with(now_seconds);
                        if now_seconds() - since > KEPT {
                            let _ = fs::remove_dir_all(&folder);
                        } else {
                            let _ = write_private(
                                &folder.join("file.json"),
                                json!(one).to_string().as_bytes(),
                            );
                        }
                    }
                    Err(Stop::Damaged) => {
                        let _ = fs::remove_dir_all(&folder);
                        problem = Some(format!(
                            "the copy of {} on this computer was damaged",
                            one.name
                        ));
                    }
                    Err(Stop::Later(why, went_on)) => {
                        if went_on {
                            moved = Instant::now();
                        }
                        (problem, left) = (Some(why), true);
                        break;
                    }
                }
            }
            self.note(problem.as_deref());
            let once = cfg!(debug_assertions) && std::env::var_os("CAIRN_TEST_ONE_TRY").is_some();
            if !left || once || moved.elapsed() > PATIENCE {
                break;
            }
            std::thread::sleep(AGAIN);
        }
        self.tend(&client);
        Ok(())
    }

    /// For `cairn doctor`: why the last try stopped.
    fn note(&self, problem: Option<&str>) {
        let file = self.root.join("problem");
        let _ = match problem {
            Some(text) => write_private(&file, text.as_bytes()),
            None => fs::remove_file(file),
        };
    }

    /// Once a day: the server may have lost a file that this computer still has. What nobody used for 30 days goes,
    /// but only when the server has it.
    fn tend(&self, client: &Client) {
        let file = self.root.join("tended");
        if now_seconds() - stamp(&file) < DAY {
            return;
        }
        // Copies for a save that never came to an end.
        for entry in fs::read_dir(self.out()).into_iter().flatten().flatten() {
            if !entry.path().join("file.json").exists() && age(&entry.path()) > DAY {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        let copies: Vec<(String, PathBuf)> = fs::read_dir(self.copies())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
            .collect();
        let hashes: Vec<&String> = copies.iter().map(|(hash, _)| hash).collect();
        let (reply, ..) = client.post_from(
            "/cairn-memory/v2/files/lost",
            &json!({"hashes": hashes}),
            Some(&At::default().header()),
        );
        let Ok(Ok(lost)) = reply.map(serde_json::from_value::<Vec<Lost>>) else {
            return;
        };
        for (hash, folder) in &copies {
            let bytes = copy_in(folder);
            if let Some(one) = lost.iter().find(|one| one.hash == *hash) {
                let Some(bytes) = bytes else { continue };
                let waiting = Waiting {
                    code: one.code.clone(),
                    n: one.n,
                    name: name_of(&bytes),
                    hash: hash.clone(),
                    size: bytes.metadata().map_or(0, |meta| meta.len()),
                    at: now_seconds(),
                    unknown_since: None,
                };
                let to = self.out().join(format!("{}-{}", one.code, one.n));
                if create_private_dir(&to).is_ok()
                    && fs::copy(&bytes, to.join("bytes")).is_ok()
                    && write_private(&to.join("file.json"), json!(waiting).to_string().as_bytes())
                        .is_ok()
                {
                    // It is sent with the next start, which is now.
                    self.start(true);
                }
            } else if now_seconds() - stamp(&folder.join("used")) > KEPT {
                forget(folder);
            }
        }
        let _ = write_private(&file, now_seconds().to_string().as_bytes());
    }

    /// Brings the files of a memory to this computer, and writes into each where it is now.
    pub fn bring(&self, link: &Link, memory: &mut Memory) -> Vec<String> {
        let mut problems = Vec::new();
        for file in &mut memory.files {
            match self.bring_one(link, &memory.code, file) {
                Ok(path) => file.copy = path.map(|path| path.to_string_lossy().into_owned()),
                Err(error) => problems.push(format!("{}: {error}", file.name)),
            }
        }
        problems
    }

    fn bring_one(&self, link: &Link, code: &str, file: &FileOf) -> Result<Option<PathBuf>, Error> {
        if file.state == FileState::Blanked {
            return Ok(None);
        }
        let folder = self.copies().join(&file.hash);
        create_private_dir(&folder).map_err(|error| cannot("make", &folder, &error))?;
        let to = folder.join(local_name(&file.name, cfg!(windows)));
        let used = || {
            let _ = write_private(&folder.join("used"), now_seconds().to_string().as_bytes());
        };
        if is_right(&to, &file.hash) {
            used();
            return Ok(Some(to));
        }
        // An agent wrote into the copy, or it has another name here.
        unlock(&to);
        let part = folder.join("part");
        let own = self.out().join(format!("{code}-{}", file.n)).join("bytes");
        let other = copy_in(&folder).filter(|other| is_right(other, &file.hash));
        if let Some(from) = other.or(own.exists().then_some(own)) {
            fs::copy(&from, &part).map_err(|error| cannot("copy", &from, &error))?;
        } else if file.state == FileState::OnItsWay {
            return Ok(None);
        } else {
            self.download(link, &format!("{MEMORIES}/{code}/files/{}", file.n), &part)?;
        }
        if !is_right(&part, &file.hash) {
            let _ = fs::remove_file(&part);
            return Err(Error::Request(
                "what came isn't the file that was saved. Open it again".to_owned(),
            ));
        }
        fs::rename(&part, &to).map_err(|error| cannot("keep", &to, &error))?;
        lock_copy(&to);
        used();
        Ok(Some(to))
    }

    /// Goes on where an earlier try stopped.
    fn download(&self, link: &Link, path: &str, part: &Path) -> Result<(), Error> {
        let mut file = private_file(part, false).map_err(|error| cannot("write", part, &error))?;
        let mut tries = 0;
        loop {
            let there = file
                .seek(SeekFrom::End(0))
                .map_err(|error| cannot("write", part, &error))?;
            let mut body = link.client.fetch(path, &link.here.at.header(), there)?;
            let copied = io::copy(&mut body, &mut file);
            match copied {
                Ok(_) => {
                    return file
                        .sync_all()
                        .map_err(|error| cannot("write", part, &error));
                }
                Err(error) => {
                    tries += 1;
                    if tries > 3 {
                        return Err(Error::Request(format!(
                            "the connection broke: {error}. Open it again, and it goes on from there"
                        )));
                    }
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct Lost {
    code: String,
    n: i16,
    hash: String,
}

/// Why a file wasn't sent.
enum Stop {
    /// The server has no such file for this account: its memory is gone, or somebody else uses this computer now.
    Unknown,
    /// The copy isn't what was saved.
    Damaged,
    /// With the reason, and whether some of it arrived.
    Later(String, bool),
}

struct Sender<'a> {
    client: &'a Client,
    at: String,
    part: usize,
}

impl Sender<'_> {
    fn send(&mut self, folder: &Path, one: &Waiting) -> Result<(), Stop> {
        let path = format!("{MEMORIES}/{}/files/{}", one.code, one.n);
        let bytes = folder.join("bytes");
        let broken = |error: io::Error| Stop::Later(format!("{}: {error}", bytes.display()), false);
        let mut file = File::open(&bytes).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => Stop::Damaged,
            _ => broken(error),
        })?;
        let mut arrived = self.ask(&path, 0, one.size, &[], false)?;
        let (mut went_on, mut from_zero) = (false, 0);
        while !arrived.have {
            let from = arrived.next;
            file.seek(SeekFrom::Start(from)).map_err(broken)?;
            let mut part = Vec::new();
            Read::by_ref(&mut file)
                .take(self.part as u64)
                .read_to_end(&mut part)
                .map_err(broken)?;
            if part.is_empty() && one.size > 0 {
                return Err(Stop::Damaged);
            }
            let size = self.part;
            let next = self.ask(&path, from, one.size, &part, went_on)?;
            // The proxy refused this size, and a smaller part is tried.
            if self.part < size {
                continue;
            }
            // All of it was there, and its hash was another one.
            if !next.have && next.next == 0 {
                from_zero += 1;
                if from_zero > 1 || !is_right(&bytes, &one.hash) {
                    return Err(Stop::Damaged);
                }
            }
            went_on |= next.have || next.next > from;
            arrived = next;
        }
        Ok(())
    }

    fn ask(
        &mut self,
        path: &str,
        from: u64,
        of: u64,
        part: &[u8],
        went_on: bool,
    ) -> Result<Arrived, Stop> {
        let path = format!("{path}?from={from}&of={of}");
        let (reply, code) = self.client.send_bytes(&path, &self.at, part);
        let later = |why: String| Stop::Later(why, went_on);
        match reply {
            Ok(value) => serde_json::from_value(value).map_err(|error| later(error.to_string())),
            Err(Error::Status { status: 413, .. }) if self.part > SMALLEST_PART => {
                self.part = (self.part / 2).max(SMALLEST_PART);
                Ok(Arrived {
                    have: false,
                    next: from,
                })
            }
            Err(Error::Status { status: 404, .. }) if code.as_deref() == Some("not_found") => {
                Err(Stop::Unknown)
            }
            Err(error) => Err(later(error.to_string())),
        }
    }
}

/// `cairn files send`: what a save and the hooks start.
pub fn run(words: &[String]) -> Result<(), Error> {
    let config = Config::load()?;
    match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["send"] => Shelf::open(&config)
            .map_err(|error| Error::Input(error.to_string()))?
            .send(),
        _ => Err(Error::Input("only Cairn itself uses this".to_owned())),
    }
}

/// For `cairn doctor`: what waits, and why.
pub(crate) fn waiting(config: &Config) -> Option<String> {
    let shelf = Shelf::open(config).ok()?;
    let all = shelf.waiting();
    if all.is_empty() {
        return None;
    }
    let size = size_text(all.iter().map(|(_, one)| one.size).sum());
    let files = if all.len() == 1 {
        "1 file is"
    } else {
        &format!("{} files are", all.len())
    };
    let why = fs::read_to_string(shelf.root.join("problem"))
        .map(|why| format!(": {}", why.trim()))
        .unwrap_or_default();
    Some(format!("{files} on the way, {size}{why}"))
}

/// The path as an agent writes it: from its folder, from the top of the project, or from the home folder.
fn find(here: &Here, named: &str) -> Option<PathBuf> {
    let named = named.trim();
    let named = named.strip_prefix("file://").unwrap_or(named);
    let path = match named.strip_prefix("~/").or(named.strip_prefix("~\\")) {
        Some(rest) => home()?.join(rest),
        None => PathBuf::from(named),
    };
    let from = [Some(&here.folder), here.top.as_ref()];
    from.into_iter()
        .flatten()
        .map(|folder| folder.join(&path))
        .find(|path| path.is_file())
}

fn home() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .find(|path| path.is_absolute())
}

fn name_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = local_name(&name, false);
    let much = name.chars().count().saturating_sub(200);
    if much == 0 {
        return name;
    }
    // The ending says what it is.
    let end: String = name.chars().skip(name.chars().count() - 20).collect();
    name.chars().take(180).chain(end.chars()).collect()
}

/// Where it lies in the repository, when git knows it or would take it, and the commit when it is as in there.
fn in_repository(here: &Here, real: &Path) -> (Option<String>, Option<String>) {
    let Some(top) = here.top.as_deref() else {
        return (None, None);
    };
    let Ok(inside) = real.strip_prefix(top.canonicalize().unwrap_or(top.to_path_buf())) else {
        return (None, None);
    };
    let path = inside.to_string_lossy().replace('\\', "/");
    if !cairn_core::v2::memory::inside(&path) {
        return (None, None);
    }
    if here.git {
        if project::git(top, &["check-ignore", "--", &path]).is_some() {
            return (None, None);
        }
        let known = project::git(top, &["ls-files", "--", &path]).is_some();
        if known && super::checks::committed(top, &path) {
            return (Some(path), project::git(top, &["rev-parse", "HEAD"]));
        }
    }
    (Some(path), None)
}

/// Text in whole lines, so that no secret hides between two parts.
#[derive(Default)]
struct Lines(Vec<u8>);

impl Lines {
    fn add(&mut self, part: &[u8]) -> Option<String> {
        self.0.extend_from_slice(part);
        let end = self.0.iter().rposition(|b| *b == b'\n')? + 1;
        let rest = self.0.split_off(end);
        let text = String::from_utf8_lossy(&self.0).into_owned();
        self.0 = rest;
        Some(text)
    }

    fn rest(&self) -> String {
        String::from_utf8_lossy(&self.0).into_owned()
    }
}

fn each_part(
    from: &mut impl Read,
    mut each: impl FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let mut buffer = vec![0; BUFFER];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => each(&buffer[..n])?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn is_right(path: &Path, hash: &str) -> bool {
    let mut sha = Sha256::new();
    File::open(path)
        .and_then(|mut file| {
            each_part(&mut file, |part| {
                sha.update(part);
                Ok(())
            })
        })
        .is_ok()
        && hex(&sha.finalize()) == hash
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn private_file(path: &Path, new: bool) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(new);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Nobody runs a copy, and nobody changes it by accident: the next agent gets the same one.
fn lock_copy(path: &Path) {
    if let Ok(meta) = path.metadata() {
        let mut rights = meta.permissions();
        #[cfg(unix)]
        std::os::unix::fs::PermissionsExt::set_mode(&mut rights, 0o400);
        #[cfg(not(unix))]
        rights.set_readonly(true);
        let _ = fs::set_permissions(path, rights);
    }
}

fn unlock(path: &Path) {
    #[cfg(not(unix))]
    if let Ok(meta) = path.metadata() {
        let mut rights = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        rights.set_readonly(false);
        let _ = fs::set_permissions(path, rights);
    }
    let _ = path;
}

/// The one file in the folder of a copy that isn't Cairn's own note.
fn copy_in(folder: &Path) -> Option<PathBuf> {
    fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter(|entry| !["used", "part"].iter().any(|own| entry.file_name() == *own))
        .map(|entry| entry.path())
        .find(|path| path.is_file())
}

fn forget(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        unlock(&entry.path());
    }
    let _ = fs::remove_dir_all(folder);
}

/// The seconds that a small file holds, and zero without one.
fn stamp(path: &Path) -> i64 {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

fn age(path: &Path) -> i64 {
    path.metadata()
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| SystemTime::now().duration_since(at).ok())
        .map_or(0, |age| age.as_secs() as i64)
}

#[cfg(test)]
mod tests;
