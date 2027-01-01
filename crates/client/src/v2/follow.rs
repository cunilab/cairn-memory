//! What git knows about the line of a check that isn't in its file any more: the other file it moved to, or
//! the commit that took it out. Runs in the background, never while an agent waits, and sends no code.

use super::checks;
use std::path::Path;
use std::process::{Command, Stdio};

/// Lines around the one of the check, on each side. They tell a moved line from the same words elsewhere.
const AROUND: usize = 3;
/// Shorter lines, such as `}`, stand everywhere.
const TELLING: usize = 6;

/// The whole output, also when it is empty. None when git fails.
pub(crate) fn git(top: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(top)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn flat(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Up to three lines before and after, without the nearly empty ones.
fn around(text: &str, has: &str) -> Vec<String> {
    let lines: Vec<String> = text
        .lines()
        .map(flat)
        .filter(|line| line.len() >= TELLING)
        .collect();
    let Some(at) = lines.iter().position(|line| line.contains(&flat(has))) else {
        return Vec::new();
    };
    let before = &lines[at.saturating_sub(AROUND)..at];
    let after = &lines[at + 1..lines.len().min(at + 1 + AROUND)];
    [before, after].concat()
}

/// A file as it was in a commit.
fn then(top: &Path, commit: &str, path: &str) -> Option<String> {
    git(top, &["show", &format!("{commit}:{path}")])
}

/// The one other file that has the line now, didn't have it at `held`, and has its neighbors too.
pub(crate) fn moved_to(top: &Path, path: &str, has: &str, held: &str) -> Option<String> {
    let before = then(top, held, path).filter(|text| checks::holds(text, has))?;
    let word = has.split_whitespace().max_by_key(|word| word.len())?;
    let names = git(top, &["grep", "-F", "-l", "-z", "--untracked", "-e", word])?;
    let mut hits = names
        .split('\0')
        .filter(|name| !name.is_empty() && *name != path)
        .filter(|name| checks::look(Some(top), name, Some(has)) == checks::Found::Holds);
    let (to, None) = (hits.next()?, hits.next()) else {
        return None;
    };
    if then(top, held, to).is_some_and(|text| checks::holds(&text, has)) {
        return None;
    }
    let near = around(&before, has);
    let now = std::fs::read_to_string(top.join(to)).ok()?;
    let now: Vec<String> = now.lines().map(flat).collect();
    let there = near.iter().filter(|line| now.contains(line)).count();
    (!near.is_empty() && there * 2 >= near.len()).then(|| to.to_owned())
}

/// The commit that took the line out of its file, short.
pub(crate) fn gone_since(top: &Path, path: &str, has: &str, held: &str) -> Option<String> {
    let before = then(top, held, path)?;
    // As it stood in the file, also with other spaces.
    let raw = raw(&before, has)?;
    let range = format!("{held}..HEAD");
    let found = git(
        top,
        &["log", "-1", "-S", raw, "--format=%h", &range, "--", path],
    )?;
    let found = found.trim();
    (!found.is_empty()).then(|| found.to_owned())
}

/// The part of a line that is `has`, with the spaces that it has there.
fn raw<'a>(text: &'a str, has: &str) -> Option<&'a str> {
    if let Some(at) = text.find(has) {
        return Some(&text[at..at + has.len()]);
    }
    let words: Vec<&str> = has.split_whitespace().collect();
    let first = words.first()?;
    text.lines().find_map(|line| {
        line.match_indices(first).find_map(|(from, _)| {
            let mut at = from;
            for (n, word) in words.iter().enumerate() {
                let rest = &line[at..];
                let space = rest.len() - rest.trim_start().len();
                if (n > 0) != (space > 0) && n > 0 || !rest[space..].starts_with(word) {
                    return None;
                }
                at += space + word.len();
            }
            Some(&line[from..at])
        })
    })
}

/// `held` is in the history of this checkout, or the same commit.
pub(crate) fn includes(top: &Path, held: &str) -> bool {
    git(top, &["merge-base", "--is-ancestor", held, "HEAD"]).is_some()
}

/// The branch is here, or was on the remote when somebody last asked it.
pub(crate) fn exists(top: &Path, branch: &str) -> bool {
    names(branch)
        .iter()
        .any(|name| git(top, &["rev-parse", "--verify", "--quiet", name]).is_some())
}

fn names(branch: &str) -> [String; 2] {
    [
        format!("refs/heads/{branch}"),
        format!("refs/remotes/origin/{branch}"),
    ]
}

/// A side branch is in this checkout by now. One without a commit of its own since `since` isn't: nothing
/// was merged, it only starts here.
pub(crate) fn is_merged(top: &Path, branch: &str, since: i64) -> bool {
    let Some(then) = git(
        top,
        &["rev-list", "-1", &format!("--before={since}"), "HEAD"],
    ) else {
        return false;
    };
    let then = then.trim();
    names(branch)
        .iter()
        .filter_map(|name| git(top, &["rev-parse", "--verify", "--quiet", name]))
        .any(|tip| {
            let tip = tip.trim();
            let in_here =
                |commit: &str| git(top, &["merge-base", "--is-ancestor", tip, commit]).is_some();
            in_here("HEAD") && (then.is_empty() || !in_here(then))
        })
}

#[cfg(test)]
mod tests;
