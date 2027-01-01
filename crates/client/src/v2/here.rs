//! Where a request comes from: the folder, its project and branch, the session, and who speaks in it.

use crate::Config;
use crate::hook::state;
use crate::project::{self, git};
use cairn_core::v2::{At, Origin};
use std::path::{Path, PathBuf};

pub(crate) struct Here {
    pub at: At,
    /// Where the agent works now.
    pub folder: PathBuf,
    /// The folder of the project: the checkout, or the folder that holds `.cairn/project.json`.
    pub top: Option<PathBuf>,
    /// `top` is a git checkout.
    pub git: bool,
}

impl Here {
    /// `session` is what the harness calls it. Without one, a person's words can't be found.
    pub fn find(config: &Config, agent: Option<&str>, session: Option<&str>, cwd: &Path) -> Self {
        let checkout = project::toplevel(cwd).map(|top| top.canonicalize().unwrap_or(top));
        let is_git = checkout.is_some();
        let top = checkout.or_else(|| project::find_root(cwd));
        let project = top.as_deref().and_then(project::project_id_at);
        let session = session.filter(|id| state::valid_session_id(id));
        let mut at = At {
            session: session.map(str::to_owned),
            project,
            agent: agent.map(str::to_owned),
            origin: origin(config, agent, session),
            role: word("CAIRN_ROLE"),
            parent: word("CAIRN_PARENT_SESSION"),
            ..At::default()
        };
        if let Some(top) = top.as_deref().filter(|_| is_git) {
            at.branch = git(top, &["symbolic-ref", "--quiet", "--short", "HEAD"]);
            at.main = main_branch(top);
            let branch = at.branch.as_deref().unwrap_or("detached");
            at.checkout = Some(format!("{branch}@{}", project::worktree_id(top)));
        } else {
            at.checkout = at.session.clone();
        }
        Self {
            at,
            folder: cwd.to_path_buf(),
            top,
            git: is_git,
        }
    }

    /// The newest commit, when this checkout is on the default branch. Only there a check counts for everyone.
    pub fn main_commit(&self) -> Option<String> {
        let top = self.top.as_deref().filter(|_| self.git)?;
        (self.at.branch.is_some() && self.at.branch == self.at.main)
            .then(|| git(top, &["rev-parse", "HEAD"]))
            .flatten()
    }
}

/// The default branch as the remote says it, else `main` or `master`.
fn main_branch(top: &Path) -> Option<String> {
    let remote = git(
        top,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
    );
    if let Some(name) = remote
        .as_deref()
        .and_then(|name| name.strip_prefix("origin/"))
    {
        return Some(name.to_owned());
    }
    ["main", "master"]
        .into_iter()
        .find(|name| {
            let branch = format!("refs/heads/{name}");
            git(top, &["rev-parse", "--verify", "--quiet", &branch]).is_some()
        })
        .map(str::to_owned)
}

/// What the harness says first, then what the hooks saw: the sentence of an orchestrator, or a field of an event.
fn origin(config: &Config, agent: Option<&str>, session: Option<&str>) -> Origin {
    match word("CAIRN_SESSION_ORIGIN").as_deref() {
        Some("automation") => return Origin::Automation,
        Some("worker") => return Origin::Worker,
        _ => {}
    }
    let seen = agent.zip(session).is_some_and(|(agent, session)| {
        // A record that can't be read counts as a worker: that takes rights away and gives none.
        state::worker(config, agent, session).map_or(true, |found| found.automated)
    });
    if seen { Origin::Worker } else { Origin::Person }
}

/// A short word from the environment.
fn word(name: &str) -> Option<String> {
    let value = std::env::var(name).ok()?.trim().to_lowercase();
    (!value.is_empty() && value.len() <= 200 && !value.chars().any(char::is_control))
        .then_some(value)
}
