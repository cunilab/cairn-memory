//! The folder with the files that hang on memories: each content once, under its SHA-256, and never changed.
//!
//! Who may send or open one is decided in the database (`v2::file`). This module only keeps the bytes: it takes
//! them in parts, counts the hash itself, and repairs a damaged file from the second place.

use crate::Store;
use crate::repair::Fault;
use cairn_core::v2::file::{Arrived, HEAD, kind_of};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Of the disk, and at least this many bytes, stay free for the database.
const KEEP_PART: u64 = 10;
const KEEP_BYTES: u64 = 5_000_000_000;
/// An upload that nobody goes on with. Long, because a laptop may lie in a drawer.
const PART_DAYS: u64 = 30;
/// Each night one of so many parts of the old files is read again.
const NIGHTS: u32 = 30;
const BUFFER: usize = 1 << 20;
const STATE: &str = "files";

pub type Result<T> = std::result::Result<T, Problem>;

#[derive(Debug)]
pub enum Problem {
    /// The disk is nearly full. The database needs the rest.
    NoRoom,
    /// It was here, and neither this folder nor the second place has it any more.
    Missing,
    Disk(String),
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoRoom => write!(f, "the disk of the server is nearly full"),
            Self::Missing => write!(f, "the file is missing on the server"),
            Self::Disk(text) => write!(f, "{text}"),
        }
    }
}

fn disk(what: &str, path: &Path) -> impl FnOnce(io::Error) -> Problem {
    let text = format!("can't {what} {}", path.display());
    move |error| Problem::Disk(format!("{text}: {error}"))
}

fn database(error: sqlx::Error) -> Problem {
    Problem::Disk(error.to_string())
}

/// Free and all bytes of the disk.
#[derive(Clone, Copy, Debug)]
pub struct Room {
    pub free: u64,
    pub all: u64,
}

impl Room {
    fn takes(self, bytes: u64) -> bool {
        self.free.saturating_sub(bytes) >= (self.all / KEEP_PART).max(KEEP_BYTES)
    }
}

/// How the folder stands, in `server_state` after each night.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, rename = "FilesChecked"))]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Checked {
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub at: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub files: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub bytes: u64,
    /// Read again and compared with their hash.
    pub read: u32,
    /// Damaged or gone, and taken from the other place.
    pub repaired: u32,
    /// Gone in both places. A computer that still has one sends it again.
    pub lost: u32,
    /// Nothing without a second place, else `ok` or what went wrong.
    pub second: Option<String>,
}

/// What a part adds to. The hash goes on from where it was, so a large file is read only once.
struct Coming {
    at: u64,
    sha: Sha256,
    head: Vec<u8>,
}

type Measure = dyn Fn(&Path) -> Option<Room> + Send + Sync;
/// One upload at a time may add to a file.
type Upload = Arc<Mutex<Option<Coming>>>;

#[derive(Clone)]
pub struct Files {
    store: Store,
    folder: PathBuf,
    second: Option<PathBuf>,
    measure: Arc<Measure>,
    coming: Arc<Mutex<HashMap<String, Upload>>>,
}

impl Files {
    /// `CAIRN_FILES` is the folder, and `CAIRN_BACKUP_TO` the second place.
    pub fn from_env(store: &Store) -> Option<Self> {
        let folder = |name: &str| std::env::var_os(name).filter(|it| !it.is_empty());
        let files = Self::new(
            store,
            folder("CAIRN_FILES")?.into(),
            folder("CAIRN_BACKUP_TO").map(|to| Path::new(&to).join("files")),
        );
        // The computer of a test may be fuller than a server should be. Only a debug build can be told so.
        let any = cfg!(debug_assertions) && folder("CAIRN_TEST_ANY_ROOM").is_some();
        Some(if any {
            files.with_room(|_| None)
        } else {
            files
        })
    }

    pub fn new(store: &Store, folder: PathBuf, second: Option<PathBuf>) -> Self {
        Self {
            store: store.clone(),
            folder,
            second,
            measure: Arc::new(measure),
            coming: Arc::default(),
        }
    }

    /// Only for tests: a disk as full as they like.
    pub fn with_room(
        mut self,
        room: impl Fn(&Path) -> Option<Room> + Send + Sync + 'static,
    ) -> Self {
        self.measure = Arc::new(room);
        self
    }

    fn file(&self, hash: &str) -> PathBuf {
        self.folder.join(hash)
    }

    /// Whether the next file would still be taken.
    pub fn has_room(&self, bytes: u64) -> bool {
        // A disk that can't be measured is taken as it comes: its own error says when it is full.
        (self.measure)(&self.folder).is_none_or(|room| room.takes(bytes))
    }

    /// Adds one part of a file that hangs on `code` under number `n`. `of` is its whole size. A part that
    /// doesn't begin where the last one ended changes nothing, and the answer says where to go on. After the
    /// last one the hash decides: with another one everything begins again.
    pub async fn receive(
        &self,
        name: String,
        hash: String,
        from: u64,
        of: u64,
        part: Vec<u8>,
    ) -> Result<(Arrived, &'static str)> {
        if !part.is_empty() && !self.has_room(part.len() as u64) {
            return Err(Problem::NoRoom);
        }
        let (this, content) = (self.clone(), hash.clone());
        let arrived = blocking(move || this.receive_now(&name, &hash, from, of, &part)).await?;
        if arrived.0.have && self.was_lost(&content).await? {
            self.tell(
                "A file was missing. A computer that still had it sent it again",
                true,
            )
            .await?;
        }
        Ok(arrived)
    }

    /// It was here once, and somebody can still open it.
    async fn was_lost(&self, hash: &str) -> Result<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM files b JOIN item_files f USING (hash)
                             WHERE b.hash = $1 AND NOT b.on_disk AND f.proven_at IS NOT NULL AND f.blanked_at IS NULL)",
        )
        .bind(hash)
        .fetch_one(self.store.pool())
        .await
        .map_err(database)
    }

    /// For the page Fixes. No name of a file: not everybody who reads the page may know it.
    async fn tell(&self, did: &str, worked: bool) -> Result<()> {
        self.store
            .note_repair(Fault::File, "server", did, worked)
            .await
            .map_err(|error| Problem::Disk(error.to_string()))
    }

    fn receive_now(
        &self,
        name: &str,
        hash: &str,
        from: u64,
        of: u64,
        part: &[u8],
    ) -> Result<(Arrived, &'static str)> {
        let parts = self.folder.join("parts");
        private_folder(&parts)?;
        let path = parts.join(format!("{name}-{}.part", &hash[..16]));
        let mine = {
            let mut all = self.coming.lock().expect("uploads");
            // One that ended or stopped long ago is read again when it goes on.
            if all.len() > 200 {
                all.retain(|_, it| Arc::strong_count(it) > 1);
            }
            all.entry(name.to_owned()).or_default().clone()
        };
        let mut coming = mine.lock().expect("one upload");
        let mut file = private_file(&path).map_err(disk("write", &path))?;
        let there = file.metadata().map_err(disk("read", &path))?.len();
        if there > of {
            file.set_len(0).map_err(disk("write", &path))?;
            *coming = None;
            return Ok((Arrived::default(), ""));
        }
        let next = |next| Ok((Arrived { have: false, next }, ""));
        if from != there || (part.is_empty() && there < of) {
            return next(there);
        }
        if there + part.len() as u64 > of {
            return next(there);
        }
        if coming.as_ref().is_none_or(|it| it.at != there) {
            *coming = Some(read_again(&mut file, there).map_err(disk("read", &path))?);
        }
        let known = coming.as_mut().expect("read a moment ago");
        file.seek(SeekFrom::Start(there))
            .and_then(|_| file.write_all(part))
            .map_err(|error| {
                // Half a part is no part.
                let _ = file.set_len(there);
                match error.kind() {
                    io::ErrorKind::StorageFull => Problem::NoRoom,
                    _ => disk("write", &path)(error),
                }
            })?;
        known.add(part);
        if known.at < of {
            return next(known.at);
        }
        let right = hex(&known.sha.clone().finalize()) == hash;
        let kind = kind_of(&known.head);
        *coming = None;
        if !right {
            drop(file);
            fs::remove_file(&path).map_err(disk("remove", &path))?;
            return next(0);
        }
        file.sync_all().map_err(disk("write", &path))?;
        drop(file);
        let to = self.file(hash);
        fs::rename(&path, &to).map_err(disk("keep", &to))?;
        self.coming.lock().expect("uploads").remove(name);
        Ok((
            Arrived {
                have: true,
                next: of,
            },
            kind,
        ))
    }

    /// The bytes of one file, and how many there are. One that is missing here comes back from the second place.
    pub async fn open(&self, hash: &str) -> Result<(File, u64)> {
        let size: Option<i64> = sqlx::query_scalar("SELECT size FROM files WHERE hash = $1")
            .bind(hash)
            .fetch_optional(self.store.pool())
            .await
            .map_err(database)?;
        let size = size.ok_or(Problem::Missing)? as u64;
        let (this, name) = (self.clone(), hash.to_owned());
        let opened = blocking(move || {
            let path = this.file(&name);
            let whole = |path: &Path| fs::metadata(path).is_ok_and(|meta| meta.len() == size);
            let repaired = !whole(&path) && this.repair(&name)?;
            if !repaired && !whole(&path) {
                return Err(Problem::Missing);
            }
            let file = File::open(&path).map_err(disk("read", &path))?;
            Ok((file, repaired))
        })
        .await;
        match opened {
            Ok((file, repaired)) => {
                self.is_on_disk(hash, true).await?;
                if repaired {
                    self.tell(&taken_back(1), true).await?;
                }
                Ok((file, size))
            }
            Err(Problem::Missing) => {
                if self.is_on_disk(hash, false).await? {
                    self.tell(&lost(1), false).await?;
                }
                Err(Problem::Missing)
            }
            Err(problem) => Err(problem),
        }
    }

    /// Whether that is news.
    async fn is_on_disk(&self, hash: &str, is: bool) -> Result<bool> {
        sqlx::query("UPDATE files SET on_disk = $2 WHERE hash = $1 AND on_disk <> $2")
            .bind(hash)
            .bind(is)
            .execute(self.store.pool())
            .await
            .map(|done| done.rows_affected() > 0)
            .map_err(database)
    }

    /// Takes a file from the second place, when that one has the right bytes.
    fn repair(&self, hash: &str) -> Result<bool> {
        let Some(second) = self.second.as_ref().map(|second| second.join(hash)) else {
            return Ok(false);
        };
        if !is_right(&second, hash) {
            return Ok(false);
        }
        copy(&second, &self.folder, hash)?;
        Ok(true)
    }

    /// Nobody uses these bytes any more, and a person wanted them gone. The second place loses them at night.
    pub async fn remove(&self, hash: &str) -> Result<()> {
        let path = self.file(hash);
        blocking(move || remove(&path)).await
    }

    /// Every night: the new files go to the second place, a part of the old ones is read and compared with their
    /// hash, and what is damaged is repaired.
    pub async fn tend(&self) -> Result<Checked> {
        let rows = sqlx::query(
            "SELECT hash, size, on_disk, at > now() - interval '36 hours' AS new,
                    hash_day = (extract(epoch FROM now())::bigint / 86400 % $1)::int AS today,
                    EXISTS (SELECT 1 FROM item_files f WHERE f.hash = files.hash AND f.proven_at IS NOT NULL AND f.blanked_at IS NULL) AS used,
                    EXISTS (SELECT 1 FROM item_files f WHERE f.hash = files.hash AND f.blanked_at IS NULL) AS named
               FROM files, LATERAL (SELECT (('x' || left(hash, 7))::bit(28)::int % $1) AS hash_day) d ORDER BY hash",
        )
        .bind(NIGHTS as i32)
        .fetch_all(self.store.pool())
        .await
        .map_err(database)?;
        let mut done = Checked {
            second: self.second.is_some().then(|| "ok".to_owned()),
            ..Checked::default()
        };
        let mut new_lost = 0;
        for row in rows {
            let hash: String = row.get("hash");
            let (size, was): (i64, bool) = (row.get("size"), row.get("on_disk"));
            if !row.get::<bool, _>("used") {
                // Never one that is still on its way, or that somebody else uses.
                if !row.get::<bool, _>("named") {
                    let (here, second) = (
                        self.file(&hash),
                        self.second.as_ref().map(|it| it.join(&hash)),
                    );
                    blocking(move || {
                        remove(&here)?;
                        second.map_or(Ok(()), |second| remove(&second))
                    })
                    .await?;
                }
                continue;
            }
            let read = !was || row.get::<bool, _>("new") || row.get::<bool, _>("today");
            let (this, name) = (self.clone(), hash.clone());
            let one = blocking(move || this.look_after(&name, size as u64, read)).await?;
            done.read += u32::from(read);
            done.repaired += u32::from(one.repaired);
            done.lost += u32::from(!one.here);
            if let Some(problem) = one.second {
                done.second = Some(problem);
            }
            if one.here {
                done.files += 1;
                done.bytes += size as u64;
            }
            let news = self.is_on_disk(&hash, one.here).await?;
            new_lost += u32::from(news && !one.here);
        }
        let parts = self.folder.join("parts");
        blocking(move || forget_parts(&parts)).await?;
        if done.repaired > 0 {
            self.tell(&taken_back(done.repaired), true).await?;
        }
        if new_lost > 0 {
            self.tell(&lost(new_lost), false).await?;
        }
        done.at = sqlx::query_scalar("SELECT extract(epoch FROM now())::bigint")
            .fetch_one(self.store.pool())
            .await
            .map_err(database)?;
        sqlx::query("INSERT INTO server_state (key, value) VALUES ($1, $2) ON CONFLICT (key) DO UPDATE SET value = excluded.value")
            .bind(STATE)
            .bind(json!(done).to_string())
            .execute(self.store.pool())
            .await
            .map_err(database)?;
        Ok(done)
    }

    fn look_after(&self, hash: &str, size: u64, read: bool) -> Result<One> {
        let here = self.file(hash);
        let sized = |path: &Path| fs::metadata(path).is_ok_and(|meta| meta.len() == size);
        let fine = |path: &Path| sized(path) && (!read || is_right(path, hash));
        let mut one = One {
            here: fine(&here),
            ..One::default()
        };
        if !one.here {
            one.repaired = self.repair(hash)?;
            one.here = one.repaired;
        }
        if let Some(second) = &self.second
            && one.here
            && !fine(&second.join(hash))
        {
            one.second = copy(&here, second, hash)
                .err()
                .map(|problem| problem.to_string());
        }
        Ok(one)
    }

    pub async fn checked(&self) -> Option<Checked> {
        let text: String = sqlx::query_scalar("SELECT value FROM server_state WHERE key = $1")
            .bind(STATE)
            .fetch_optional(self.store.pool())
            .await
            .ok()??;
        serde_json::from_str(&text).ok()
    }
}

fn many(files: u32) -> String {
    match files {
        1 => "A file was".to_owned(),
        n => format!("{n} files were"),
    }
}

fn taken_back(files: u32) -> String {
    format!(
        "{} missing or damaged. Taken from the second place",
        many(files)
    )
}

fn lost(files: u32) -> String {
    format!(
        "{} missing or damaged, and not in a second place. A computer that still has it sends it",
        many(files)
    )
}

#[derive(Default)]
struct One {
    here: bool,
    repaired: bool,
    second: Option<String>,
}

impl Coming {
    fn add(&mut self, part: &[u8]) {
        let missing = HEAD.saturating_sub(self.head.len()).min(part.len());
        self.head.extend_from_slice(&part[..missing]);
        self.sha.update(part);
        self.at += part.len() as u64;
    }
}

/// After a restart: what came before it.
fn read_again(file: &mut File, bytes: u64) -> io::Result<Coming> {
    let mut coming = Coming {
        at: 0,
        sha: Sha256::new(),
        head: Vec::new(),
    };
    file.seek(SeekFrom::Start(0))?;
    each_part(&mut file.take(bytes), |part| coming.add(part))?;
    if coming.at == bytes {
        Ok(coming)
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

fn each_part(from: &mut impl Read, mut each: impl FnMut(&[u8])) -> io::Result<()> {
    let mut buffer = vec![0; BUFFER];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => each(&buffer[..n]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn is_right(path: &Path, hash: &str) -> bool {
    let mut sha = Sha256::new();
    File::open(path)
        .and_then(|mut file| each_part(&mut file, |part| sha.update(part)))
        .is_ok()
        && hex(&sha.finalize()) == hash
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A copy has its name only when it is whole and right.
fn copy(from: &Path, folder: &Path, hash: &str) -> Result<()> {
    private_folder(folder)?;
    let part = folder.join(format!("{hash}.copy"));
    let to = folder.join(hash);
    let copied = fs::copy(from, &part)
        .and_then(|_| File::open(&part)?.sync_all())
        .map_err(disk("write", &part))
        .and_then(|()| match is_right(&part, hash) {
            true => fs::rename(&part, &to).map_err(disk("keep", &to)),
            false => Err(Problem::Disk(format!(
                "the copy in {} isn't the same",
                folder.display()
            ))),
        });
    if copied.is_err() {
        let _ = fs::remove_file(&part);
    }
    copied
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(disk("remove", path)(error)),
        _ => Ok(()),
    }
}

fn forget_parts(folder: &Path) -> Result<()> {
    let old = Duration::from_secs(PART_DAYS * 86_400);
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let still = entry.metadata().and_then(|meta| meta.modified()).ok();
        if still
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > old)
        {
            remove(&entry.path())?;
        }
    }
    Ok(())
}

fn private_folder(folder: &Path) -> Result<()> {
    fs::create_dir_all(folder).map_err(disk("make", folder))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // A network folder may not know rights. Then those of the folder around it count.
        let _ = fs::set_permissions(folder, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn private_file(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(job)
        .await
        .unwrap_or_else(|error| Err(Problem::Disk(error.to_string())))
}

/// The folder may not be there yet. Then the one around it lies on the same disk.
fn measure(folder: &Path) -> Option<Room> {
    let there = folder.ancestors().find(|path| path.exists())?;
    #[cfg(unix)]
    {
        let all = rustix::fs::statvfs(there).ok()?;
        Some(Room {
            free: all.f_bavail * all.f_frsize,
            all: all.f_blocks * all.f_frsize,
        })
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(
                folder: *const u16,
                free: *mut u64,
                all: *mut u64,
                rest: *mut u64,
            ) -> i32;
        }
        let name: Vec<u16> = there.as_os_str().encode_wide().chain([0]).collect();
        let (mut free, mut all, mut rest) = (0, 0, 0);
        // SAFETY: `name` ends with a zero, and the three numbers live until the call returns.
        let done = unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut free, &mut all, &mut rest) };
        (done != 0).then_some(Room { free, all })
    }
}
