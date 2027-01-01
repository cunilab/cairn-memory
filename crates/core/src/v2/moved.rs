//! What a memory of 0.1 becomes. The database keeps the whole old row beside it, so nothing here has to be
//! complete: this is what an agent reads from now on.

use super::memory::{answer_hash, command_line, role};
use super::work::{LINE, LINES, Work, cut};
use super::{Reason, State, nearest, shelf, speaker, work};
use crate::process::distill::agent_label;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt::Write;
use std::sync::OnceLock;

/// A copied memory may hold more than a new one: the largest that 0.1 allows needs about 21,000.
pub const MORE: usize = 24_000;
const ANSWER: usize = 240;
const TOPIC: usize = 40;
/// A project with a shorter name is never guessed from a text.
const PROJECT_NAME: usize = 4;
/// Older work isn't taken up again.
pub const WORK_DAYS: i64 = 14;

/// The columns of `memories` that decide something.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Old {
    pub memory_id: String,
    pub project_id: Option<String>,
    pub scope: String,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub reason: String,
    pub detail: String,
    pub fields: Value,
    pub evidence: Vec<String>,
    pub status: String,
    pub origin: String,
    pub rank: String,
    pub stale_cause: Option<String>,
    pub chat_id_hash: Option<String>,
    pub applies_here: bool,
    pub applies_when: Option<AppliesWhen>,
    pub pinned_at: Option<String>,
    pub repo_branch: Option<String>,
    pub repo_worktree: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct AppliesWhen {
    pub paths: Vec<String>,
    pub commands: Vec<String>,
    pub agents: Vec<String>,
}

/// What other tables of 0.1 say about it.
#[derive(Clone, Debug, Default)]
pub struct Beside<'a> {
    /// Kind and name of what it names.
    pub names: Vec<(String, String)>,
    /// Somebody fetched it, or it was shown.
    pub seen: bool,
    /// Somebody voted that it is wrong.
    pub wrong: bool,
    /// ID and name of the projects of its owner.
    pub projects: &'a [(String, String)],
}

/// The columns of `items` that don't come from the old row as they are.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct New {
    pub old_id: String,
    pub only_project: Option<String>,
    pub rule: bool,
    pub for_role: Option<String>,
    pub answer: String,
    pub topic: String,
    pub more: String,
    pub instead_of: Vec<String>,
    pub proof: Vec<String>,
    pub state: State,
    pub state_reason: Option<Reason>,
    pub answer_hash: String,
    #[serde(skip)]
    pub names: Vec<(String, String)>,
}

pub fn item(old: &Old, beside: &Beside) -> New {
    let said = matches!(old.kind.as_str(), "rule" | "preference");
    let rule = said || old.pinned_at.is_some();
    let (state, state_reason) = state(old, beside, rule);
    let long = old.summary.chars().count() > ANSWER;
    let answer = match (long, old.title.trim().is_empty(), old.summary.is_empty()) {
        (true, false, _) | (_, false, true) => old.title.clone(),
        _ => old.summary.chars().take(ANSWER).collect(),
    };
    // Both are empty only in a row that no program wrote.
    let answer = if answer.trim().is_empty() {
        old.memory_id.clone()
    } else {
        answer
    };
    let when = old.applies_when.clone().unwrap_or_default();
    New {
        old_id: old.memory_id.clone(),
        only_project: only_project(old, beside, rule),
        rule,
        for_role: match &when.agents[..] {
            [one] if rule => role(one).ok(),
            _ => None,
        },
        topic: topic(&beside.names),
        more: more(old, &answer),
        instead_of: when
            .commands
            .iter()
            .filter(|_| old.kind == "gotcha")
            .filter_map(|command| command_line(command).ok())
            .take(3)
            .collect(),
        proof: old.evidence.iter().take(5).cloned().collect(),
        state,
        state_reason,
        answer_hash: answer_hash(&answer, rule),
        names: names(old, &answer, &when, &beside.names),
        answer,
    }
}

fn state(old: &Old, beside: &Beside, rule: bool) -> (State, Option<Reason>) {
    // A note that Cairn wrote by itself and nobody has confirmed.
    let note = old.origin == "system" && old.rank == "candidate";
    match old.status.as_str() {
        "held" => (State::Waiting, Some(Reason::Automated)),
        "superseded" => (State::Replaced, None),
        "forgotten" => (State::Retired, Some(Reason::Forgotten)),
        // How things stood on that day. Last month's status must not count as true.
        _ if !rule && matches!(old.kind.as_str(), "status" | "handoff") => {
            (State::Retired, Some(Reason::Moved))
        }
        _ if !rule && note && !beside.seen => (State::Retired, Some(Reason::Moved)),
        _ if note => (State::Waiting, Some(Reason::Automated)),
        "stale" => (State::Disputed, Some(Reason::Wrong)),
        _ if beside.wrong || old.stale_cause.is_some() => (State::Disputed, Some(Reason::Wrong)),
        _ => (State::Current, None),
    }
}

/// A personal lesson that was about one project stays with it, also when only its words say which.
fn only_project(old: &Old, beside: &Beside, rule: bool) -> Option<String> {
    if old.scope != "personal" || old.chat_id_hash.is_some() {
        return None;
    }
    if old.applies_here && old.project_id.is_some() {
        return old.project_id.clone();
    }
    if rule {
        return None;
    }
    let text = format!("{} {}", old.title, old.summary).to_lowercase();
    let mut named = beside.projects.iter().filter(|(_, name)| {
        name.trim().chars().count() >= PROJECT_NAME && shelf::holds_name(&text, name)
    });
    match (named.next(), named.next()) {
        (Some((project, _)), None) => Some(project.clone()),
        _ => None,
    }
}

/// 0.1 has no topics. The service, command or module it names, else the first folder of a file that says
/// something, else `Other`. Never the kind: a list with “Gotcha, Decision, Fact” says nothing.
fn topic(names: &[(String, String)]) -> String {
    const FOLDERS: &str = "crates apps packages src lib libs app internal cmd pkg test tests docs";
    let first = |kind: &str| {
        let mut of_kind: Vec<&str> = names
            .iter()
            .filter(|(known, _)| known == kind)
            .map(|(_, name)| name.as_str())
            .collect();
        of_kind.sort_unstable();
        of_kind.into_iter().next()
    };
    let named = ["service", "command", "module"]
        .into_iter()
        .find_map(first)
        .and_then(|name| name.split_whitespace().next());
    let folder = || {
        let mut files: Vec<&str> = names
            .iter()
            .filter(|(kind, name)| {
                kind == "file" && !name.starts_with(['/', '~']) && !name.contains(':')
            })
            .map(|(_, name)| name.as_str())
            .collect();
        files.sort_unstable();
        files.into_iter().find_map(|file| {
            let (folders, _) = file.rsplit_once('/')?;
            folders.split('/').find(|folder| {
                let plain = folder.to_lowercase();
                !folder.is_empty()
                    && !folder.starts_with('.')
                    && !FOLDERS.split(' ').any(|known| known == plain)
            })
        })
    };
    named
        .or_else(folder)
        .unwrap_or("Other")
        .chars()
        .take(TOPIC)
        .collect()
}

/// All that the answer doesn't say. The fields of 0.1 keep their names.
fn more(old: &Old, answer: &str) -> String {
    let mut out = String::new();
    let mut add = |name: &str, text: &str| {
        if !text.trim().is_empty() && text != answer {
            let _ = writeln!(out, "{name}{text}");
        }
    };
    add("Title: ", &old.title);
    add("Summary: ", &old.summary);
    add("Reason: ", &old.reason);
    add("", &old.detail);
    if let Value::Object(fields) = &old.fields {
        for (name, value) in fields {
            let name = name.replace('_', " ");
            match value {
                Value::String(text) => add(&format!("{name}: "), text),
                Value::Array(lines) if lines.iter().all(Value::is_string) => {
                    for line in lines.iter().filter_map(Value::as_str) {
                        add(&format!("{name}: "), line);
                    }
                }
                Value::Null => {}
                value => add(&format!("{name}: "), &value.to_string()),
            }
        }
    }
    for proof in old.evidence.iter().skip(5) {
        add("Proof: ", proof);
    }
    let out = out.trim_end();
    match out.char_indices().nth(MORE) {
        Some((end, _)) => out[..end].to_owned(),
        None => out.to_owned(),
    }
}

fn names(
    old: &Old,
    answer: &str,
    when: &AppliesWhen,
    known: &[(String, String)],
) -> Vec<(String, String)> {
    let mut all = known.to_vec();
    let named = |kind: &str, names: &[String]| {
        let names = names.iter().map(|name| name.trim());
        names
            .filter(|name| !name.is_empty())
            .map(|name| (kind.to_owned(), name.to_owned()))
            .collect::<Vec<_>>()
    };
    all.extend(named("command", &when.commands));
    all.extend(named("file", &when.paths));
    // Names such as DATABASE_URL, as a new memory has them.
    let text = format!("{answer} {} {}", old.title, old.summary);
    all.extend(
        nearest::names(&text)
            .into_iter()
            .filter(|name| !name.contains(['/', '.', ' ']))
            .map(|name| ("name".to_owned(), name)),
    );
    all.sort();
    all.dedup();
    all
}

/// The newest handoff of a project is the work that goes on, when it says what it is about. Most don't: the
/// task line of 0.1 is the first message, and that can be a template or a greeting.
pub fn work(old: &Old) -> Option<Work> {
    static TASK: OnceLock<regex::Regex> = OnceLock::new();
    let task = TASK.get_or_init(|| {
        regex::Regex::new(
            r#"(?s)^Task: (.+?)(?:[.!?…]?["')\]]*\s+(?:Next: |Last request: |\d+ open items?\b|Last run: |\d+ project files?\b|Last activity: )|$)"#,
        )
        .expect("the summary of a handoff")
    });
    if old.kind != "handoff" || old.status != "active" {
        return None;
    }
    let text = task.captures(&old.summary)?.get(1)?.as_str().trim();
    // Without a stop at its end it was cut, and a beginning is still a goal.
    // “You are a worker of …” is what one agent writes to another.
    if speaker::is_from_orchestrator(text) || text.to_lowercase().starts_with("you are ") {
        return None;
    }
    let goal = work::goal(text, false)?;
    let lines = |name: &str| {
        let list = old.fields.get(name).and_then(Value::as_array);
        let lines = list.into_iter().flatten().filter_map(Value::as_str);
        lines.filter_map(without_label).collect::<Vec<_>>()
    };
    let next = lines("next_steps")
        .into_iter()
        .find(|line| !line.to_lowercase().starts_with("last request"));
    let few = |lines: Vec<String>| {
        let lines = lines.into_iter().map(|line| cut(&line, LINE));
        lines.take(LINES).collect::<Vec<_>>()
    };
    Some(Work {
        goal,
        next: next.map(|line| cut(&line, work::GOAL)).unwrap_or_default(),
        open: few(lines("open_questions")),
        dead_end: few(lines("dead_ends")),
        branch: old.repo_branch.clone(),
        ..Work::default()
    })
}

fn without_label(line: &str) -> Option<String> {
    let text = match agent_label(line) {
        Some(_) => line.split_once(':')?.1,
        None => line,
    };
    let text = text.trim_matches(['*', ' ', '-']);
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(test)]
mod tests;
