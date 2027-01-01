//! What `cairn` finds out about checks after an agent has its answer: a process of its own asks git, keeps
//! the result on this computer, and tells the server what counts for everyone.

use super::here::Here;
use super::{checks, follow};
use crate::hook::spool;
use crate::{Client, Config, Error, project, write_private};
use cairn_core::account::ClientKind;
use cairn_core::id::{now_seconds, sha256_hex};
use cairn_core::v2::checked::{CheckResult, Checks, Look, MovedCheck};
use cairn_core::v2::reply::CheckShown;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The same break is looked at again after this long, when the newest commit is still the same.
const AGAIN: i64 = 600;
const KEPT_DAYS: i64 = 30;
const TIMEOUT: Duration = Duration::from_secs(10);

/// What git said about one check.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Known {
    /// The file where the line stands now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// The commit that took it away.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gone: Option<String>,
    /// The files were as in the newest commit. A change that isn't committed counts only here.
    clean: bool,
    /// The commit that was checked out then, and when it was.
    head: String,
    at: i64,
}

/// By checkout, in a file of its own.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Cache {
    checks: BTreeMap<String, Known>,
}

/// One check by what it says, so a corrected memory starts fresh.
fn key(path: &str, has: Option<&str>) -> String {
    sha256_hex(&[path, has.unwrap_or_default()])[..24].to_owned()
}

fn folder(config: &Config) -> Option<PathBuf> {
    Some(config.path()?.parent()?.join("checks"))
}

fn cache_file(config: &Config, top: &Path) -> Option<PathBuf> {
    Some(folder(config)?.join(format!("{}.json", project::worktree_id(top))))
}

impl Cache {
    pub fn read(config: &Config, top: &Path) -> Self {
        cache_file(config, top)
            .and_then(|file| std::fs::read(file).ok())
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default()
    }

    pub fn of(&self, path: &str, has: Option<&str>) -> Option<&Known> {
        self.checks.get(&key(path, has))
    }

    /// Adds to what the file says now, because another process may have written while this one asked git.
    fn write(mut self, config: &Config, top: &Path) {
        for (name, known) in Self::read(config, top).checks {
            let newest = self.checks.entry(name).or_insert_with(|| known.clone());
            if known.at > newest.at {
                *newest = known;
            }
        }
        let old = now_seconds() - KEPT_DAYS * 86_400;
        self.checks.retain(|_, known| known.at > old);
        if let Some(file) = cache_file(config, top)
            && let Ok(text) = serde_json::to_vec(&self)
        {
            let _ = write_private(&file, &text);
        }
    }
}

/// One check of one memory, for the background.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct One {
    pub code: String,
    pub check: CheckShown,
}

/// What a hook or a search leaves for the background.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Job {
    top: PathBuf,
    agent: Option<String>,
    pub broken: Vec<One>,
    /// They hold, and the server knows an older commit for it.
    pub held: Vec<One>,
    pub look: Vec<Look>,
}

impl Job {
    /// Starts the process, unless there is nothing new to find out.
    pub fn start(mut self, config: &Config, here: &Here) {
        let Some(top) = here.top.clone().filter(|_| here.git) else {
            return;
        };
        if self.broken.is_empty() && self.held.is_empty() && self.look.is_empty() {
            return;
        }
        let Some(head) = project::git(&top, &["rev-parse", "HEAD"]) else {
            return;
        };
        let cache = Cache::read(config, &top);
        let fresh = |known: &Known| known.head == head && now_seconds() - known.at < AGAIN;
        let new = |name: &str| !cache.checks.get(name).is_some_and(fresh);
        let main = here.main_commit().is_some();
        self.broken.retain(|one| {
            let known = cache
                .of(&one.check.path, one.check.has.as_deref())
                .filter(|known| fresh(known));
            known.is_none_or(|known| {
                main && known.clean != clean(&top, &one.check.path, known.to.as_deref())
            })
        });
        // Only the default branch counts for everyone.
        if !main {
            self.held.clear();
            self.look.clear();
        }
        self.held
            .retain(|one| one.check.held_commit.as_deref() != Some(&head));
        self.held.retain(|one| new(&held_key(one)));
        self.look.retain(|look| new(&look.code));
        if self.broken.is_empty() && self.held.is_empty() && self.look.is_empty() {
            return;
        }
        self.top = top;
        self.agent = here.at.agent.clone();
        let Some(folder) = folder(config) else { return };
        let text = json!(self).to_string();
        // The same question from two hooks at once is one file and one process.
        let file = folder.join(format!("job-{}.json", &sha256_hex(&[&text, &head])[..24]));
        if std::fs::create_dir_all(&folder).is_err()
            || file.exists()
            || write_private(&file, text.as_bytes()).is_err()
        {
            return;
        }
        if spool::background(config, &["checks", "run", &file.to_string_lossy()]).is_err() {
            let _ = std::fs::remove_file(file);
        }
    }
}

fn clean(top: &Path, path: &str, to: Option<&str>) -> bool {
    std::iter::once(path)
        .chain(to)
        .all(|file| checks::committed(top, file))
}

fn held_key(one: &One) -> String {
    format!("{} {}", one.code, one.check.n)
}

/// `cairn checks run <file>`: the process itself.
pub fn run(file: &Path) -> Result<(), Error> {
    let config = Config::load()?;
    // Only a file that a hook of this computer left.
    if folder(&config).as_deref() != file.parent() {
        return Err(Error::Input("this isn't a job of Cairn".into()));
    }
    let text = std::fs::read(file).map_err(|error| Error::Input(error.to_string()))?;
    let _ = std::fs::remove_file(file);
    let job: Job =
        serde_json::from_slice(&text).map_err(|error| Error::Input(error.to_string()))?;
    let here = Here::find(&config, job.agent.as_deref(), None, &job.top);
    let Some(head) = project::git(&job.top, &["rev-parse", "HEAD"]) else {
        return Ok(());
    };
    let mut cache = Cache::default();
    let report = find(&job, here.main_commit(), &head, &mut cache);
    // Someone committed or changed the branch meanwhile, so none of this is certain. The next hook asks again.
    if project::git(&job.top, &["rev-parse", "HEAD"]).as_deref() != Some(&head) {
        return Ok(());
    }
    cache.write(&config, &job.top);
    if report == Checks::default() {
        return Ok(());
    }
    let agent = job.agent.as_deref().unwrap_or_default();
    let client = Client::identified(config.clone(), TIMEOUT, agent, ClientKind::Hook);
    let (reply, ..) = client.post_from(
        "/cairn-memory/v2/checks",
        &json!(report),
        Some(&here.at.header()),
    );
    reply.map(drop)
}

/// Asks git about everything in the job. `main` is the newest commit when the default branch is checked out.
fn find(job: &Job, main: Option<String>, head: &str, cache: &mut Cache) -> Checks {
    let top = job.top.as_path();
    let mut report = Checks {
        commit: main.clone(),
        ..Checks::default()
    };
    let known = |to, gone| Known {
        to,
        gone,
        clean: false,
        head: head.to_owned(),
        at: now_seconds(),
    };
    let everyone = |check: &CheckShown, files: &[&str]| {
        main.is_some()
            && files.iter().all(|file| checks::committed(top, file))
            && check
                .held_commit
                .as_deref()
                .is_none_or(|held| follow::includes(top, held))
    };
    let result = |one: &One, holds: bool, everyone: bool| CheckResult {
        code: one.code.clone(),
        n: one.check.n,
        holds,
        everyone,
        held: one.check.held_commit.clone(),
    };

    // The hook looked a moment ago, maybe before a commit.
    let still = |one: &One, found| {
        checks::look(Some(top), &one.check.path, one.check.has.as_deref()) == found
    };

    for one in job
        .broken
        .iter()
        .filter(|one| still(one, checks::Found::Broken))
    {
        let (path, has) = (one.check.path.as_str(), one.check.has.as_deref());
        let held = one.check.held_commit.as_deref();
        let (mut to, mut gone) = (None, None);
        if let (Some(has), Some(held)) = (has, held) {
            to = follow::moved_to(top, path, has, held);
            gone = follow::gone_since(top, path, has, held);
        } else if let Some(held) = held {
            gone = deleted_in(top, path, held);
        }
        match &to {
            Some(to) if everyone(&one.check, &[path, to]) => report.moved.push(MovedCheck {
                code: one.code.clone(),
                n: one.check.n,
                from: path.to_owned(),
                to: to.clone(),
            }),
            // Here it is found again, and for others nothing changed yet.
            Some(_) => {}
            None => {
                let all = held.is_some() && everyone(&one.check, &[path]);
                report.results.push(result(one, false, all));
            }
        }
        let clean = clean(top, path, to.as_deref());
        let found = Known {
            clean,
            ..known(to, gone)
        };
        cache.checks.insert(key(path, has), found);
    }
    for one in job
        .held
        .iter()
        .filter(|one| still(one, checks::Found::Holds))
    {
        if everyone(&one.check, &[one.check.path.as_str()]) {
            report.results.push(result(one, true, true));
        }
        cache.checks.insert(held_key(one), known(None, None));
    }
    for look in &job.look {
        let holds = |check: &CheckShown| {
            checks::look(Some(top), &check.path, check.has.as_deref()) == checks::Found::Holds
                && everyone(check, &[check.path.as_str()])
        };
        let all = !look.checks.is_empty() && look.checks.iter().all(holds);
        if let Some(branch) = &look.branch {
            let gone = look.from_here && !follow::exists(top, branch);
            if all || gone || follow::is_merged(top, branch, look.since) {
                report.merged.push(look.code.clone());
            }
        } else if all {
            report.results.extend(look.checks.iter().map(|check| {
                let one = One {
                    code: look.code.clone(),
                    check: check.clone(),
                };
                result(&one, true, true)
            }));
        } else {
            // It may have moved since it was called broken.
            for check in &look.checks {
                let (Some(has), Some(held)) = (&check.has, &check.held_commit) else {
                    continue;
                };
                if checks::look(Some(top), &check.path, Some(has)) != checks::Found::Broken {
                    continue;
                }
                let to = follow::moved_to(top, &check.path, has, held);
                if let Some(to) = to.filter(|to| everyone(check, &[check.path.as_str(), to])) {
                    report.moved.push(MovedCheck {
                        code: look.code.clone(),
                        n: check.n,
                        from: check.path.clone(),
                        to,
                    });
                }
            }
        }
        cache.checks.insert(look.code.clone(), known(None, None));
    }
    if report.results.is_empty() && report.moved.is_empty() && report.merged.is_empty() {
        return Checks::default();
    }
    report
}

/// The commit that deleted a file.
fn deleted_in(top: &Path, path: &str, held: &str) -> Option<String> {
    let range = format!("{held}..HEAD");
    let args = [
        "log",
        "-1",
        "--diff-filter=D",
        "--format=%h",
        &range,
        "--",
        path,
    ];
    follow::git(top, &args)
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}
