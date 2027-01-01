//! A check names a file and a text in one line of it. It is read in this checkout, just before the memory
//! is shown. The content never leaves the computer.

use super::background::{Cache, Job, One};
use super::here::Here;
use crate::Config;
use cairn_core::v2::recall::{Item, Tested};
use cairn_core::v2::reply::CheckShown;
use cairn_core::v2::{Check, Refusal, Why};
use std::path::Path;
use std::time::{Duration, Instant};

/// Larger files aren't read.
const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Found {
    Holds,
    Broken,
    /// No checkout, or a file that is too large or no text.
    Unknown,
}

/// Is it there?
pub(crate) fn look(top: Option<&Path>, path: &str, has: Option<&str>) -> Found {
    let Some(top) = top else {
        return Found::Unknown;
    };
    let file = top.join(path);
    let real = match file.canonicalize() {
        Ok(real) => real,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Found::Broken,
        // `a/b` where `a` is a file now.
        Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => return Found::Broken,
        Err(_) => return Found::Unknown,
    };
    // A link can lead out of the project. What is there says nothing about it.
    if top.canonicalize().is_ok_and(|top| !real.starts_with(top)) {
        return Found::Unknown;
    }
    let Some(has) = has else { return Found::Holds };
    match read(&real) {
        Some(text) if holds(&text, has) => Found::Holds,
        Some(_) => Found::Broken,
        None => Found::Unknown,
    }
}

fn read(file: &Path) -> Option<String> {
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    String::from_utf8(std::fs::read(file).ok()?).ok()
}

/// The text stands in one line. Runs of spaces count as one.
pub(crate) fn holds(text: &str, has: &str) -> bool {
    text.lines().any(|line| {
        line.contains(has)
            || line
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .contains(has)
    })
}

/// A new memory must be right when it is saved.
pub(crate) fn must_hold(top: Option<&Path>, checks: &[Check]) -> Result<(), Refusal> {
    for check in checks {
        let has = check.has.as_deref();
        let text = match look(top, &check.path, has) {
            Found::Holds => continue,
            Found::Unknown if top.is_none() => "A check needs the folder of a project.".to_owned(),
            Found::Unknown => format!(
                "{} can't be checked: it isn't text, it is over 1 MB, or a link leads out of the project.",
                check.path
            ),
            Found::Broken if !top.is_some_and(|top| top.join(&check.path).exists()) => {
                format!("There is no file {} here.", check.path)
            }
            Found::Broken => format!(
                "No line of {} holds: {}",
                check.path,
                has.unwrap_or_default()
            ),
        };
        return Err(Refusal::new(Why::CheckFails, text));
    }
    Ok(())
}

/// Tests the memories of one answer, as long as there is time, and notes what git should look at later.
pub(crate) struct Tester {
    time: Duration,
    cache: Option<Cache>,
    pub job: Job,
}

impl Tester {
    pub fn new(time: Duration) -> Self {
        Self {
            time,
            cache: None,
            job: Job::default(),
        }
    }

    pub fn test(&mut self, config: &Config, here: &Here, item: &Item) -> Tested {
        let mut tested = Tested::Holds;
        for check in &item.checks {
            if self.time.is_zero() {
                return Tested::Unknown;
            }
            let began = Instant::now();
            let now = self.one(config, here, item, check);
            self.time = self.time.saturating_sub(began.elapsed());
            match now {
                Tested::Holds => {}
                Tested::Broken { .. } => return now,
                _ if tested == Tested::Holds => tested = now,
                _ => {}
            }
        }
        tested
    }

    fn one(&mut self, config: &Config, here: &Here, item: &Item, check: &CheckShown) -> Tested {
        let (top, has) = (here.top.as_deref(), check.has.as_deref());
        let one = || One {
            code: item.code.clone(),
            check: check.clone(),
        };
        // A checkout that is older than a move still has the line in the old place.
        let here_or_before = std::iter::once(&check.path)
            .chain(&check.was_at)
            .map(|path| look(top, path, has));
        let mut unknown = false;
        for found in here_or_before {
            match found {
                Found::Holds => {
                    self.job.held.push(one());
                    return Tested::Holds;
                }
                Found::Unknown => unknown = true,
                Found::Broken => {}
            }
        }
        if unknown || top.is_none() {
            return Tested::Unknown;
        }
        let top = top.expect("the folder of a project");
        self.job.broken.push(one());
        let cache = self.cache.get_or_insert_with(|| Cache::read(config, top));
        let known = cache.of(&check.path, has);
        if let Some(to) = known.and_then(|known| known.to.as_deref())
            && look(Some(top), to, has) == Found::Holds
        {
            let name = check.path.rsplit('/').next().unwrap_or(&check.path);
            // Only words that name the old file need the new one.
            return match item.answer.contains(name) && !item.answer.contains(to) {
                true => Tested::Moved { to: to.to_owned() },
                false => Tested::Holds,
            };
        }
        Tested::Broken {
            path: check.path.clone(),
            has: check.has.clone(),
            gone: known.and_then(|known| known.gone.clone()),
        }
    }
}

/// The file is as in the newest commit.
pub(crate) fn committed(top: &Path, path: &str) -> bool {
    // `status` also tells of a file that git doesn't know, where `diff` is silent.
    std::process::Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(top)
        .args(["status", "--porcelain", "--ignored", "--", path])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|output| output.status.success() && output.stdout.is_empty())
}

#[cfg(test)]
mod tests;
