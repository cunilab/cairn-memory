//! A check names a file and a text in one line of it. It is read in this checkout, just before the memory
//! is shown. The content never leaves the computer.

use cairn_core::v2::{Check, Refusal, Why};
use std::path::Path;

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
