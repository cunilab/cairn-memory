//! What a project uses, read from its lock files and CI files: in the background, and only when one of them
//! changed. The server gets names and versions, and nothing else of the files.
//!
//! A package that isn't public is marked: one from a folder, from git or from a registry of your own, and one of
//! the same owner as the project, because npm and Go don't say there who may read it.

use super::here::Here;
use crate::hook::spool;
use crate::{Client, Config, Error, project, write_private};
use cairn_core::account::ClientKind;
use cairn_core::id::{now_seconds, sha256_hex};
use cairn_core::v2::shelf::{self, Shelf};
use cairn_core::v2::stack::{Collected, Stack, one_name};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod files;
mod go;
mod npm;
mod toml;

/// A new lock file in a folder that had none is found after this long.
const AGAIN: i64 = 86_400;
/// Of each kind, the ones nearest to the top.
const MOST_FILES: usize = 20;
/// The largest lock file that was looked at has 3 MB.
const LARGEST: u64 = 30 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

const LOCKS: [&str; 6] = [
    "Cargo.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "uv.lock",
    "poetry.lock",
    "go.mod",
];
/// What stands in such a folder isn't what the project uses.
const ASIDE: &str = "test tests testdata test-data fixtures fixture __tests__ __fixtures__ e2e smoke examples example samples \
    playground playgrounds templates vendor third_party node_modules benches benchmarks fuzz";

/// How the files were when they were read last.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Seen {
    project: String,
    files: Vec<PathBuf>,
    mark: String,
    at: i64,
}

fn seen_file(config: &Config, top: &Path) -> Option<PathBuf> {
    let folder = config.path()?.parent()?.join("stacks");
    Some(folder.join(format!("{}.json", project::worktree_id(top))))
}

fn seen(config: &Config, top: &Path) -> Seen {
    seen_file(config, top)
        .and_then(|file| std::fs::read(file).ok())
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default()
}

/// Another size or time of one of them, and another kind of branch: only the default one counts for everybody.
fn mark(top: &Path, files: &[PathBuf], main: bool) -> String {
    let mut all = format!("{main}");
    for file in files {
        let meta = top.join(file).metadata().ok();
        let size = meta.as_ref().map(|meta| meta.len());
        let time = meta.and_then(|meta| meta.modified().ok());
        all.push_str(&format!("{} {size:?} {time:?}\n", file.display()));
    }
    sha256_hex(&[&all])
}

fn is_main(here: &Here) -> bool {
    !here.git || here.at.branch.is_some() && here.at.branch == here.at.main
}

/// At the start of a session. Looks only at the times of the files it knows, and starts a process when one is new.
pub(crate) fn look(config: &Config, here: &Here) {
    let (Some(top), Some(project)) = (&here.top, &here.at.project) else {
        return;
    };
    let seen = seen(config, top);
    let same = seen.project == *project
        && now_seconds() - seen.at < AGAIN
        && seen.mark == mark(top, &seen.files, is_main(here));
    if !same {
        let _ = spool::background(config, &["stack", "read", &top.to_string_lossy()]);
    }
}

/// `cairn stack read <folder>` is the process itself. `cairn stack show <folder>` prints what it would send.
pub fn run(args: &[String]) -> Result<(), Error> {
    match args {
        [what, folder] if what == "read" => send(Path::new(folder)),
        [what, folder] if what == "show" => {
            let top = Path::new(folder);
            let stack = read(top, &find(top, project::toplevel(top).is_some()));
            println!(
                "{}",
                serde_json::to_string_pretty(&stack).unwrap_or_default()
            );
            Ok(())
        }
        _ => Err(Error::Input("usage: cairn stack show <folder>".into())),
    }
}

fn send(top: &Path) -> Result<(), Error> {
    let config = Config::load()?;
    let here = Here::find(&config, None, None, top);
    let (Some(top), Some(project)) = (here.top.clone(), here.at.project.clone()) else {
        return Ok(());
    };
    let files = find(&top, here.git);
    let mark = mark(&top, &files, is_main(&here));
    let before = seen(&config, &top);
    if before.project != project || before.mark != mark {
        let client = Client::identified(config.clone(), TIMEOUT, "", ClientKind::Hook);
        let (reply, ..) = client.post_from(
            &format!("/cairn-memory/v2/projects/{project}/stack"),
            &json!(read(&top, &files)),
            Some(&here.at.header()),
        );
        reply?;
    }
    let now = Seen {
        project,
        files,
        mark,
        at: now_seconds(),
    };
    if let Some(file) = seen_file(&config, &top) {
        if let Some(folder) = file.parent() {
            let _ = crate::create_private_dir(folder);
        }
        let _ = write_private(&file, json!(now).to_string().as_bytes());
    }
    Ok(())
}

fn is_aside(folder: &Path) -> bool {
    folder.iter().any(|part| {
        let part = part.to_string_lossy();
        ASIDE.split_whitespace().any(|name| name == part)
    })
}

/// The files that say what the project uses, the ones nearest to the top first.
pub(crate) fn find(top: &Path, git: bool) -> Vec<PathBuf> {
    let listed = git
        .then(|| {
            let mut args = vec!["ls-files", "-z", "--"];
            let locks = LOCKS.map(|lock| format!(":(glob)**/{lock}"));
            args.extend(locks.iter().map(String::as_str));
            args.extend([
                ":(glob).github/workflows/*.yml",
                ":(glob).github/workflows/*.yaml",
            ]);
            super::follow::git(top, &args)
        })
        .flatten()
        .unwrap_or_default();
    let mut all: Vec<PathBuf> = listed
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect();
    // Also those that git doesn't know.
    all.extend(LOCKS.iter().chain(&files::OTHERS).map(PathBuf::from));
    all.retain(|path| {
        let folder = path.parent().unwrap_or(Path::new(""));
        !is_aside(folder)
            && top
                .join(path)
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.len() <= LARGEST)
    });
    all.sort_by_key(|path| (path.components().count(), path.clone()));
    all.dedup();
    let mut counted = std::collections::HashMap::new();
    all.retain(|path| {
        let count = counted
            .entry(path.file_name().map(ToOwned::to_owned))
            .or_insert(0);
        *count += 1;
        *count <= MOST_FILES
    });
    all
}

/// Everything that the files say. One that can't be read says nothing.
pub(crate) fn read(top: &Path, files: &[PathBuf]) -> Stack {
    let mut all = Collected::default();
    for file in files {
        let path = top.join(file);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let folder = path.parent().unwrap_or(top);
        match file
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
        {
            "Cargo.lock" => toml::cargo(&text, &mut all),
            "uv.lock" => toml::uv(&text, &mut all),
            "poetry.lock" => toml::poetry(&text, folder, &mut all),
            "package-lock.json" => {
                npm::package_lock(&text, &npm::Registries::of(top, folder), &mut all)
            }
            "pnpm-lock.yaml" => {
                npm::pnpm(&text, folder, &npm::Registries::of(top, folder), &mut all)
            }
            "go.mod" => go::module(&text, folder, &mut all),
            _ => files::of_ci(&text, &mut all),
        }
    }
    all.stack()
}

/// A program, a service or a language that a file names, if Cairn knows it.
fn known(all: &mut Collected, name: &str, version: Option<&str>) {
    let name = one_name(name);
    let shelf = shelf::of(name, false);
    if !matches!(shelf, Shelf::Practice | Shelf::Thing) {
        all.add(name, version, shelf);
    }
}

/// So that `1.10` is newer than `1.9`.
fn order(version: &str) -> Vec<u64> {
    version
        .trim_start_matches('v')
        .split(['.', '-', '+'])
        .map_while(|part| part.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests;
