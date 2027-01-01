//! Backups: every night, before an update, and when the administrator asks. A backup counts only after it was
//! restored into a second database and holds the same number of memories, accounts and migrations.
//!
//! Runs the programs of PostgreSQL. Nothing of the live database is changed here but `load`, which puts a
//! backup in its place and keeps what was there under another name.

use crate::Store;
use crate::files::Files;
use crate::repair::Fault;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, Executor, PgConnection, Row};
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::time::Duration;

/// Where the last one stands, in `server_state`, and that somebody wants one now.
const STATE: &str = "backup";
/// In one night, with an hour between them.
const TRIES: u32 = 4;
const WANTED: &str = "backup_wanted";
const NIGHTS: usize = 7;
/// Of those before an update or by hand.
const OTHERS: usize = 3;
const DRILL: &str = "cairn_drill";
/// One line for each table that is counted before and after.
const COUNTS: [&str; 4] = ["memories", "items", "accounts", "schema_version"];

pub type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Night,
    /// Before an update, or when somebody asks.
    Now,
}

/// What `server_state` says about the last one.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, rename = "LastBackup"))]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Last {
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub at: i64,
    pub name: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub bytes: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub memories: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub accounts: i64,
    /// Nothing without a second place, else `ok` or what went wrong.
    pub second: Option<String>,
    pub problem: Option<String>,
    pub tries: u32,
}

/// What a backup brought.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, rename = "LoadedBackup"))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Loaded {
    /// The schema that holds what was there before.
    pub before: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub memories: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub accounts: i64,
}

/// One file in the folder.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, rename = "BackupFile"))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct File {
    pub name: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub bytes: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub at: i64,
}

#[derive(Clone)]
pub struct Backups {
    store: Store,
    url: String,
    folder: PathBuf,
    second: Option<PathBuf>,
    /// They are in no backup. Each night they are looked after one by one.
    files: Option<Files>,
}

impl Backups {
    /// `CAIRN_BACKUPS` is the folder, `CAIRN_BACKUP_TO` the second place.
    pub fn from_env(store: &Store, url: &str) -> Option<Self> {
        let folder = |name: &str| std::env::var_os(name).filter(|it| !it.is_empty());
        let mut backups = Self::new(
            store,
            url,
            folder("CAIRN_BACKUPS")?.into(),
            folder("CAIRN_BACKUP_TO").map(Into::into),
        );
        backups.files = Files::from_env(store);
        Some(backups)
    }

    pub fn new(store: &Store, url: &str, folder: PathBuf, second: Option<PathBuf>) -> Self {
        Self {
            store: store.clone(),
            url: url.to_owned(),
            folder,
            second,
            files: None,
        }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Makes one, tests it, copies it to the second place and lets the oldest go.
    pub async fn make(&self, kind: Kind) -> Result<Last> {
        let made = self.try_make(kind).await;
        let before = self.last().await.unwrap_or_default();
        let last = match made {
            Ok(last) => last,
            Err(problem) => Last {
                problem: Some(problem),
                tries: before.tries + 1,
                ..before
            },
        };
        self.note(STATE, Some(&json!(last).to_string())).await?;
        match &last.problem {
            Some(problem) => Err(problem.clone()),
            None => Ok(last),
        }
    }

    async fn try_make(&self, kind: Kind) -> Result<Last> {
        private_folder(&self.folder)?;
        // One at a time: they share the second database, and an update may begin at night.
        let mut alone = self.connect(None).await?;
        execute(
            &mut alone,
            "SELECT pg_advisory_lock(hashtext('cairn backup'))",
        )
        .await?;
        let mut live = self.connect(None).await?;
        let (now, stamp): (i64, String) = sqlx::query_as(
            "SELECT extract(epoch FROM now())::bigint, to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD-HH24MI-SS')",
        )
        .fetch_one(&mut live)
        .await
        .map_err(text)?;
        let name = match kind {
            Kind::Night => format!("cairn-night-{stamp}.dump"),
            Kind::Now => format!("cairn-{stamp}.dump"),
        };
        let part = self.folder.join(format!("{name}.part"));
        // The dump and the numbers see the same moment, also while agents write.
        let mut moment = live.begin().await.map_err(text)?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *moment)
            .await
            .map_err(text)?;
        let snapshot: String = sqlx::query_scalar("SELECT pg_export_snapshot()")
            .fetch_one(&mut *moment)
            .await
            .map_err(text)?;
        let counted = count(&mut moment, self.store.schema()).await?;
        let done = self
            .run(
                "pg_dump",
                None,
                &[
                    "--format=custom".as_ref(),
                    "--no-owner".as_ref(),
                    format!("--schema={}", self.store.schema()).as_ref(),
                    format!("--snapshot={snapshot}").as_ref(),
                    "--file".as_ref(),
                    part.as_os_str(),
                ],
            )
            .await;
        moment.rollback().await.map_err(text)?;
        let tested = match done {
            Ok(()) => self.drill(&part, &counted).await,
            Err(problem) => Err(problem),
        };
        if let Err(problem) = tested {
            let _ = std::fs::remove_file(&part);
            return Err(problem);
        }
        only_mine(&part)?;
        let file = self.folder.join(&name);
        std::fs::rename(&part, &file).map_err(|error| cannot("keep", &file, &error))?;
        let_go(&self.folder)?;
        let second = self.second.as_ref().map(|second| {
            copy(&file, second)
                .and_then(|()| let_go(second))
                .err()
                .unwrap_or_else(|| "ok".to_owned())
        });
        Ok(Last {
            at: now,
            name: Some(name),
            bytes: file.metadata().map_or(0, |meta| meta.len()),
            memories: counted[0].max(counted[1]),
            accounts: counted[2],
            second,
            problem: None,
            tries: 0,
        })
    }

    /// Restores it into an empty second database and compares the numbers.
    async fn drill(&self, file: &Path, counted: &[i64]) -> Result<()> {
        let schema = self.store.schema();
        let mut live = self.connect(None).await?;
        let there: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
                .bind(DRILL)
                .fetch_one(&mut live)
                .await
                .map_err(text)?;
        if !there {
            execute(&mut live, &format!("CREATE DATABASE {DRILL}")).await?;
        }
        let mut drill = self.connect(Some(DRILL)).await?;
        let clean = format!("DROP SCHEMA IF EXISTS {schema} CASCADE");
        execute(&mut drill, &clean).await?;
        execute(&mut drill, "CREATE EXTENSION IF NOT EXISTS vector").await?;
        let restored = match self.restore(file, Some(DRILL)).await {
            Ok(()) => count(&mut drill, schema).await,
            Err(problem) => Err(problem),
        };
        execute(&mut drill, &clean).await?;
        drop(drill.close().await);
        if !there {
            // Somebody else may look at it just now. The next one cleans up.
            let _ = execute(&mut live, &format!("DROP DATABASE IF EXISTS {DRILL}")).await;
        }
        match restored? {
            same if same == counted => Ok(()),
            other => Err(format!(
                "the restored backup holds other numbers than the database: {other:?} and {counted:?}"
            )),
        }
    }

    async fn restore(&self, file: &Path, database: Option<&str>) -> Result<()> {
        let options: [&OsStr; 4] = [
            "--no-owner".as_ref(),
            "--exit-on-error".as_ref(),
            "--single-transaction".as_ref(),
            file.as_os_str(),
        ];
        self.run("pg_restore", database, &options).await
    }

    /// Puts a backup in the place of the live tables. Those are renamed and not deleted, so a failure changes
    /// nothing. Whoever calls this must restart the server, which then adds the tables of its version.
    pub async fn load(&self, file: &Path) -> Result<Loaded> {
        let schema = self.store.schema();
        let mut live = self.connect(None).await?;
        let stamp: String =
            sqlx::query_scalar("SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYYMMDDHH24MISS')")
                .fetch_one(&mut live)
                .await
                .map_err(text)?;
        let before = format!("{schema}_before_{stamp}");
        execute(
            &mut live,
            &format!("ALTER SCHEMA {schema} RENAME TO {before}"),
        )
        .await?;
        let loaded = match self.restore(file, None).await {
            Ok(()) => known(&mut live, schema, &before).await,
            Err(problem) => Err(problem),
        };
        if let Err(problem) = loaded {
            execute(
                &mut live,
                &format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
            )
            .await?;
            execute(
                &mut live,
                &format!("ALTER SCHEMA {before} RENAME TO {schema}"),
            )
            .await?;
            return Err(problem);
        }
        let counted = count(&mut live, schema).await?;
        Ok(Loaded {
            before,
            memories: counted[0].max(counted[1]),
            accounts: counted[2],
        })
    }

    /// Every night at three, and when somebody asks. After a failure again in an hour, three times.
    pub async fn nightly(&self) -> ! {
        let mut next = self.until_night().await;
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let wanted = self.wanted().await;
            let due = next.is_some_and(|next| std::time::Instant::now() >= next);
            if !wanted && !due {
                if next.is_none() {
                    next = self.until_night().await;
                }
                continue;
            }
            let kind = if wanted { Kind::Now } else { Kind::Night };
            let (made, failed) = self.attempt(kind).await;
            match &made {
                Ok(last) => println!(
                    "backup {} holds {} memories and came back whole",
                    last.name.as_deref().unwrap_or_default(),
                    last.memories
                ),
                Err(problem) => eprintln!("backup failed: {problem}"),
            }
            if wanted {
                let _ = self.note(WANTED, None).await;
            }
            if due && let Some(files) = &self.files {
                match files.tend().await {
                    Ok(done) => println!(
                        "{} files, {} read again, {} repaired, {} missing",
                        done.files, done.read, done.repaired, done.lost
                    ),
                    Err(problem) => eprintln!("files: {problem}"),
                }
            }
            if made.is_err() && !failed.is_multiple_of(TRIES) {
                next = Some(std::time::Instant::now() + Duration::from_secs(3600));
            } else if due {
                next = self.until_night().await;
            }
        }
    }

    /// Makes one, and how many failed in a row by now. The page Fixes shows one that worked after a failure, and
    /// one that Cairn gave up for the night.
    pub async fn attempt(&self, kind: Kind) -> (Result<Last>, u32) {
        let before = self.last().await.map_or(0, |last| last.tries);
        let made = self.make(kind).await;
        let failed = self.last().await.map_or(0, |last| last.tries);
        let did = match &made {
            Ok(_) if before > 0 => {
                "The last backup failed. Made again, and it came back whole".to_owned()
            }
            Err(problem) if failed == TRIES => {
                format!("The backup failed {TRIES} times: {problem}")
            }
            _ => return (made, failed),
        };
        let told = self
            .store
            .note_repair(Fault::Backup, "server", &did, made.is_ok());
        if let Err(error) = told.await {
            eprintln!("the page Fixes doesn't show it: {error}");
        }
        (made, failed)
    }

    /// In the time zone of `CAIRN_TIME_ZONE`, which the install line takes from the computer.
    async fn until_night(&self) -> Option<std::time::Instant> {
        let zone = std::env::var("CAIRN_TIME_ZONE").unwrap_or_default();
        let sql = "SELECT extract(epoch FROM ((date_trunc('day', now() AT TIME ZONE z - interval '3 hours') + interval '1 day 3 hours') AT TIME ZONE z) - now())::float8
                     FROM (SELECT coalesce((SELECT name FROM pg_timezone_names WHERE name = $1), 'UTC') AS z) t";
        let wait: f64 = sqlx::query_scalar(sql)
            .bind(zone)
            .fetch_one(self.store.pool())
            .await
            .ok()?;
        Some(std::time::Instant::now() + Duration::from_secs_f64(wait.max(1.0)))
    }

    pub async fn last(&self) -> Option<Last> {
        let text: Option<String> = self.noted(STATE).await;
        serde_json::from_str(&text?).ok()
    }

    async fn wanted(&self) -> bool {
        self.noted(WANTED).await.is_some()
    }

    /// For the button in the app. The program that makes them looks every few seconds.
    pub async fn want(&self) -> Result<()> {
        self.note(WANTED, Some("now")).await
    }

    async fn noted(&self, key: &str) -> Option<String> {
        sqlx::query_scalar("SELECT value FROM server_state WHERE key = $1")
            .bind(key)
            .fetch_optional(self.store.pool())
            .await
            .ok()
            .flatten()
    }

    async fn note(&self, key: &str, value: Option<&str>) -> Result<()> {
        let sql = match value {
            Some(_) => {
                "INSERT INTO server_state (key, value) VALUES ($1, $2) ON CONFLICT (key) DO UPDATE SET value = excluded.value"
            }
            None => "DELETE FROM server_state WHERE key = $1 AND $2::text IS NULL",
        };
        sqlx::query(sql)
            .bind(key)
            .bind(value)
            .execute(self.store.pool())
            .await
            .map(drop)
            .map_err(text)
    }

    /// The newest first.
    pub fn files(&self) -> Vec<File> {
        files(&self.folder)
    }

    async fn connect(&self, database: Option<&str>) -> Result<PgConnection> {
        let options = PgConnectOptions::from_str(&self.url).map_err(text)?;
        let options = match database {
            Some(name) => options.database(name),
            None => options,
        };
        PgConnection::connect_with(&options).await.map_err(text)
    }

    /// One program of PostgreSQL. The password goes through its environment, never through the list of programs.
    async fn run(&self, program: &str, database: Option<&str>, options: &[&OsStr]) -> Result<()> {
        let to = PgConnectOptions::from_str(&self.url).map_err(text)?;
        let path = match std::env::var_os("CAIRN_PG_TOOLS").filter(|it| !it.is_empty()) {
            Some(folder) => Path::new(&folder).join(program),
            None => program.into(),
        };
        let mut command = Command::new(&path);
        let database = database.or(to.get_database()).unwrap_or("postgres");
        command
            .env("PGUSER", to.get_username())
            .env("PGDATABASE", database)
            .env("PGPORT", to.get_port().to_string())
            .env("PGCONNECT_TIMEOUT", "20");
        match to.get_socket() {
            Some(folder) => command.env("PGHOST", folder),
            None => command.env("PGHOST", to.get_host()),
        };
        if let Some(password) = password(&self.url) {
            command.env("PGPASSWORD", password);
        }
        if let Some(mode) = parameter(&self.url, "sslmode") {
            command.env("PGSSLMODE", mode);
        }
        if program == "pg_restore" {
            command.arg("--dbname").arg(database);
        }
        command
            .arg("--no-password")
            .args(options)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let name = path.display().to_string();
        let output = tokio::task::spawn_blocking(move || command.output())
            .await
            .map_err(text)?
            .map_err(|error| format!("can't start {name}: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&output.stderr);
        let said = said.trim().lines().rev().take(4).collect::<Vec<_>>();
        Err(format!(
            "{program} failed: {}",
            said.into_iter().rev().collect::<Vec<_>>().join(" ")
        ))
    }
}

/// How many rows each of the tables has. One that a version doesn't know counts as -1.
async fn count(db: &mut PgConnection, schema: &str) -> Result<Vec<i64>> {
    let mut all = Vec::new();
    for table in COUNTS {
        let there: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("{schema}.{table}"))
            .fetch_one(&mut *db)
            .await
            .map_err(text)?;
        all.push(match there {
            false => -1,
            true => sqlx::query(&format!("SELECT count(*) AS n FROM {schema}.{table}"))
                .fetch_one(&mut *db)
                .await
                .map_err(text)?
                .get("n"),
        });
    }
    Ok(all)
}

/// This server has all migrations that it knows. One more in the backup means that a newer Cairn made it.
async fn known(db: &mut PgConnection, loaded: &str, before: &str) -> Result<()> {
    let newer: Option<String> = sqlx::query_scalar(&format!(
        "SELECT version::text FROM {loaded}.schema_version WHERE version NOT IN (SELECT version FROM {before}.schema_version) LIMIT 1"
    ))
    .fetch_optional(db)
    .await
    .map_err(text)?;
    match newer {
        None => Ok(()),
        Some(_) => Err("this backup comes from a newer Cairn. Update this server first".to_owned()),
    }
}

async fn execute(db: &mut PgConnection, sql: &str) -> Result<()> {
    // `raw_sql(sql).execute(db)` makes a future that no other thread may run.
    db.execute(sql).await.map(drop).map_err(text)
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn cannot(what: &str, path: &Path, error: &std::io::Error) -> String {
    format!("can't {what} {}: {error}", path.display())
}

/// The password in `postgres://name:password@host/…`, with `%40` and the like as their characters.
fn password(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (who, _) = rest[..end].rsplit_once('@')?;
    decoded(who.split_once(':')?.1)
}

fn parameter(url: &str, name: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .and_then(|(_, value)| decoded(value))
}

fn decoded(text: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        if *first == b'%' {
            let hex = std::str::from_utf8(tail.get(..2)?).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(*first);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

fn private_folder(folder: &Path) -> Result<()> {
    std::fs::create_dir_all(folder).map_err(|error| cannot("make", folder, &error))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // A network folder may not know rights. Then those of the folder around it count.
        let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn only_mine(file: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| cannot("close", file, &error))?;
    }
    let _ = file;
    Ok(())
}

fn files(folder: &Path) -> Vec<File> {
    let mut all: Vec<File> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let meta = entry.metadata().ok().filter(|meta| meta.is_file())?;
            let at = meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            is_backup(&name).then_some(File {
                name,
                bytes: meta.len(),
                at: at.as_secs() as i64,
            })
        })
        .collect();
    // The name holds the time, also when a copy got another one.
    let when = |name: &str| {
        name.trim_start_matches("cairn-")
            .trim_start_matches("night-")
            .to_owned()
    };
    all.sort_by_key(|file| std::cmp::Reverse(when(&file.name)));
    all
}

/// Only names that this program gives. So nobody reads another file through the download.
pub fn is_backup(name: &str) -> bool {
    name.strip_prefix("cairn-")
        .map(|rest| rest.strip_prefix("night-").unwrap_or(rest))
        .and_then(|rest| rest.strip_suffix(".dump"))
        .is_some_and(|stamp| {
            stamp.len() == 18 && stamp.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        })
}

/// The last seven nights stay, and the last three others.
fn let_go(folder: &Path) -> Result<()> {
    let (nights, others): (Vec<File>, Vec<File>) = files(folder)
        .into_iter()
        .partition(|file| file.name.starts_with("cairn-night-"));
    for old in nights.iter().skip(NIGHTS).chain(others.iter().skip(OTHERS)) {
        let path = folder.join(&old.name);
        std::fs::remove_file(&path).map_err(|error| cannot("remove", &path, &error))?;
    }
    Ok(())
}

fn same(one: &Path, other: &Path) -> std::io::Result<bool> {
    let (mut one, mut other) = (std::fs::File::open(one)?, std::fs::File::open(other)?);
    let (mut a, mut b) = (Vec::new(), Vec::new());
    loop {
        a.clear();
        b.clear();
        one.by_ref().take(1 << 20).read_to_end(&mut a)?;
        other.by_ref().take(1 << 20).read_to_end(&mut b)?;
        if a != b || a.is_empty() {
            return Ok(a == b);
        }
    }
}

/// A copy has its name only when it is whole.
fn copy(file: &Path, folder: &Path) -> Result<()> {
    std::fs::create_dir_all(folder).map_err(|error| cannot("make", folder, &error))?;
    let name = file.file_name().unwrap_or_default();
    let (part, to) = (folder.join("copy.part"), folder.join(name));
    std::fs::copy(file, &part).map_err(|error| cannot("write", &part, &error))?;
    let _ = only_mine(&part);
    if !same(&part, file).unwrap_or(false) {
        return Err(format!("the copy in {} isn't the same", folder.display()));
    }
    std::fs::rename(&part, &to).map_err(|error| cannot("keep", &to, &error))
}

#[cfg(test)]
mod tests;
