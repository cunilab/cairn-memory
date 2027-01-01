//! Work is no memory. It is a goal that changes until it is done. An agent keeps it up to date, or Cairn
//! reads it from the session.

use super::memory::{few, invalid, line, some_line};
use super::refusal::Refusal;
use super::rows::one_line;
use crate::capture::{CaptureKind, Observation, redact_sensitive_content};
use crate::process::distill::{AgentLabel, agent_label};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

pub const GOAL: usize = 240;
pub const LINE: usize = 200;
pub const LINES: usize = 10;
/// Work that nobody touched for so long leaves the start of sessions.
pub const QUIET_DAYS: i64 = 7;
/// So many goals stand at the start of a session.
pub const SHOWN: usize = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkState {
    #[default]
    Active,
    /// No change for 7 days.
    Quiet,
    Done,
}

/// `work_update`. Without `code` it is about the work of this session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Update {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    /// These three add lines.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub done: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub open: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dead_end: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<WorkState>,
    /// True: everyone in the project sees it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared: Option<bool>,
}

impl Update {
    pub fn checked(mut self) -> Result<Self, Refusal> {
        if let Some(code) = &self.code
            && !super::code::is_code(code)
        {
            return Err(Refusal::not_found(code));
        }
        self.goal = some_line("goal", self.goal.as_deref(), GOAL)?;
        // An empty one clears it.
        if let Some(next) = &self.next {
            self.next = Some(line("next", next, GOAL)?);
        }
        for (name, lines) in [
            ("done", &mut self.done),
            ("open", &mut self.open),
            ("dead_end", &mut self.dead_end),
        ] {
            few(name, lines.len(), LINES)?;
            for text in lines.iter_mut() {
                *text = line(name, text, LINE)?;
            }
            lines.retain(|text| !text.is_empty());
        }
        if self == Self::default() {
            return Err(invalid(
                "Say what changed: `goal`, `next`, `done`, `open`, `dead_end` or `state`.",
            ));
        }
        Ok(self)
    }
}

/// One piece of work as it stands.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Work {
    pub code: String,
    pub goal: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub next: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub done: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub open: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dead_end: Vec<String>,
    pub state: WorkState,
    pub shared: bool,
    /// False: somebody in the project shared it.
    pub mine: bool,
    /// An agent that another agent started works on it.
    pub worker: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub at: i64,
}

impl Work {
    /// Changes what the update names. A line that is done is no longer open, and of more than 10 the newest stay.
    pub fn change(&mut self, update: &Update) {
        if let Some(goal) = &update.goal {
            self.goal.clone_from(goal);
        }
        if let Some(next) = &update.next {
            self.next.clone_from(next);
        }
        add(&mut self.open, &update.open);
        add(&mut self.done, &update.done);
        add(&mut self.dead_end, &update.dead_end);
        self.open
            .retain(|open| !update.done.iter().any(|done| same(open, done)));
        if let Some(state) = update.state {
            // `quiet` follows from the time, so nobody sets it.
            self.state = if state == WorkState::Done {
                state
            } else {
                WorkState::Active
            };
        }
        if let Some(shared) = update.shared {
            self.shared = shared;
        }
    }

    /// One line for the start of a session, of at most `most` bytes. What doesn't fit stays in `cairn work`.
    pub fn row(&self, most: usize) -> String {
        let end = match (self.mine, self.worker) {
            (false, _) => "  [shared]",
            (_, true) => "  [a worker began this]",
            _ => "",
        };
        let mut row = format!("{} {}", self.code, one_line(&self.goal));
        let next = Some(&self.next).filter(|next| !next.is_empty());
        for (name, line) in [
            ("next", next),
            ("open", self.open.last()),
            ("dead end", self.dead_end.last()),
        ] {
            let Some(line) = line else { continue };
            let more = format!("  {name}: {}", one_line(line));
            if row.len() + more.len() + end.len() <= most {
                row.push_str(&more);
            }
        }
        row.push_str(end);
        row
    }
}

/// A goal is the same one however it is spaced or capitalized.
pub fn same(one: &str, other: &str) -> bool {
    let plain = |text: &str| one_line(text).trim_end_matches('.').to_lowercase();
    plain(one) == plain(other)
}

fn add(lines: &mut Vec<String>, new: &[String]) {
    for line in new {
        if !lines.iter().any(|old| same(old, line)) {
            lines.push(line.clone());
        }
    }
    let over = lines.len().saturating_sub(LINES);
    lines.drain(..over);
}

/// The reply to `work_update`, and one entry of `cairn work`.
pub fn text(work: &Work) -> String {
    let mut out = format!("{} {}", work.code, one_line(&work.goal));
    let mut notes = Vec::new();
    match work.state {
        WorkState::Active => {}
        WorkState::Quiet => notes.push("quiet".to_owned()),
        WorkState::Done => notes.push("done".to_owned()),
    }
    notes.extend(work.project.clone());
    notes.extend(work.branch.as_ref().map(|branch| format!("on {branch}")));
    if work.shared {
        notes.push(
            if work.mine {
                "shared"
            } else {
                "somebody else's"
            }
            .to_owned(),
        );
    }
    if work.worker {
        notes.push("a worker's".to_owned());
    }
    if !notes.is_empty() {
        let _ = write!(out, "  [{}]", notes.join(", "));
    }
    out.push('\n');
    if !work.next.is_empty() {
        let _ = writeln!(out, "  next: {}", one_line(&work.next));
    }
    for (name, lines) in [
        ("done", &work.done),
        ("open", &work.open),
        ("dead end", &work.dead_end),
    ] {
        for line in lines {
            let _ = writeln!(out, "  {name}: {}", one_line(line));
        }
    }
    out
}

/// What a session says about its work, when no agent did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    /// Empty when nothing says what it is about. Then it only goes on with work that exists.
    pub goal: Option<String>,
    pub next: Option<String>,
    pub open: Vec<String>,
    pub dead_end: Vec<String>,
}

/// Names of a branch that say nothing about the work.
const PLAIN_BRANCHES: [&str; 5] = ["main", "master", "trunk", "develop", "dev"];

/// Reads the work from what a session did. None when it changed nothing and left no line: a question and
/// its answer are no work.
pub fn seen(session: &[Observation], worker: bool) -> Option<Seen> {
    let files: Vec<&String> = session
        .iter()
        .filter(|event| event.kind == CaptureKind::Edit)
        .flat_map(|event| &event.context.files)
        .collect();
    let lines = session
        .iter()
        .rev()
        .filter(|event| event.kind == CaptureKind::Assistant)
        .map(|event| labelled(&event.content))
        .find(|lines| !lines.is_empty())
        .unwrap_or_default();
    if files.is_empty() && lines.is_empty() {
        return None;
    }
    let first = session
        .iter()
        .find(|event| event.kind == CaptureKind::Prompt)
        .map(|event| event.content.as_str())
        .unwrap_or_default();
    let branch = session
        .iter()
        .rev()
        .find_map(|event| event.context.branch.as_deref());
    let of = |label: AgentLabel| {
        let texts = lines.iter().filter(move |(found, _)| *found == label);
        texts.map(|(_, text)| text.clone()).collect::<Vec<_>>()
    };
    Some(Seen {
        goal: goal(first, worker).or_else(|| from_branch(branch, &files)),
        next: of(AgentLabel::Next).pop().map(|text| cut(&text, GOAL)),
        open: of(AgentLabel::Open),
        dead_end: of(AgentLabel::DeadEnd),
    })
}

/// The `Next:`, `Open:` and `Dead end:` lines of an answer.
fn labelled(text: &str) -> Vec<(AgentLabel, String)> {
    text.lines()
        .filter_map(|line| {
            let label = agent_label(line)?;
            let (_, text) = line.split_once(':')?;
            Some((label, cut(text, LINE)))
        })
        .collect()
}

/// What the first message wants: a line that says so, or the message itself.
pub fn goal(first: &str, worker: bool) -> Option<String> {
    const LABELS: [&str; 4] = ["goal", "task", "tujuan", "tugas"];
    let labelled = first.lines().find_map(|line| {
        let (label, text) = line
            .trim()
            .trim_start_matches(['#', '*', '-', ' '])
            .split_once(':')?;
        let text = text.trim_matches(['*', ' ']);
        (LABELS.contains(&label.trim_matches(['*', ' ']).to_lowercase().as_str())
            && text.split_whitespace().count() >= 2)
            .then_some(text)
    });
    if let Some(text) = labelled {
        return Some(cut(text, GOAL));
    }
    // The first message of a worker is a template of the agent that started it.
    if worker {
        return None;
    }
    let text = request(first)?;
    Some(cut(text, GOAL))
}

/// The first line that asks for something, without a greeting in front. Code, quotes and what a harness puts
/// around a message aren't the person's words.
fn request(message: &str) -> Option<&str> {
    const OTHER: [char; 11] = ['<', '#', '$', '>', '/', '{', '[', '`', '|', '@', '!'];
    let mut until: Option<String> = None;
    for line in message.lines().map(str::trim) {
        if let Some(end) = &until {
            if line.contains(end.as_str()) {
                until = None;
            }
            continue;
        }
        if let Some(code) = line.strip_prefix("```") {
            until = (!code.contains("```")).then(|| "```".to_owned());
            continue;
        }
        if let Some(tag) = opened(line) {
            until = Some(format!("</{tag}>"));
            continue;
        }
        if line.is_empty() || line.starts_with(OTHER) {
            continue;
        }
        let line = without_greeting(line);
        let words: Vec<String> = line
            .split_whitespace()
            .map(|word| {
                word.trim_matches(|c: char| !c.is_alphanumeric())
                    .to_lowercase()
            })
            .filter(|word| !word.is_empty())
            .collect();
        if words.len() >= 3 && !goes_on(&words) {
            return Some(line);
        }
    }
    None
}

/// `<environment_context>` without its end on the same line.
fn opened(line: &str) -> Option<&str> {
    let (name, rest) = line.strip_prefix('<')?.split_once('>')?;
    let name = name.split_whitespace().next()?;
    let plain = name
        .chars()
        .all(|c| c.is_alphanumeric() || "-_".contains(c));
    (plain && !rest.contains(&format!("</{name}>"))).then_some(name)
}

const GREETINGS: [&str; 22] = [
    "hi",
    "hello",
    "hey",
    "yo",
    "good morning",
    "good afternoon",
    "good evening",
    "morning",
    "thanks",
    "thank you",
    "halo",
    "hai",
    "pagi",
    "siang",
    "sore",
    "malam",
    "selamat pagi",
    "selamat siang",
    "selamat sore",
    "selamat malam",
    "terima kasih",
    "makasih",
];
/// Words that a greeting goes on with: “hi there Claude, …”, “hello, how are you?”
const SMALL_TALK: [&str; 10] = [
    "how are you",
    "how is it going",
    "how's it going",
    "what's up",
    "apa kabar",
    "are you there",
    "are you ready",
    "can you hear me",
    "nice to meet you",
    "welcome back",
];

fn without_greeting(line: &str) -> &str {
    let mut rest = line;
    loop {
        let lower = rest.to_lowercase();
        let found = GREETINGS.iter().chain(&SMALL_TALK).filter(|greeting| {
            lower.strip_prefix(**greeting).is_some_and(|after| {
                after.is_empty() || after.starts_with(|c: char| !c.is_alphanumeric())
            })
        });
        let Some(greeting) = found.max_by_key(|greeting| greeting.len()) else {
            return rest;
        };
        // Lower case can have another length. Then the line stays as it is.
        let Some(after) = rest.get(greeting.len()..) else {
            return rest;
        };
        // “hi Claude, …”: a name of one or two words before a comma belongs to the greeting.
        let after = match after.split_once([',', '!', '.', '?']) {
            Some((name, more)) if name.split_whitespace().count() <= 2 => more,
            _ => after,
        };
        let after = after.trim_start_matches(|c: char| !c.is_alphanumeric());
        if after.len() == rest.len() {
            return rest;
        }
        rest = after;
    }
}

/// “Continue with the payment page”: it goes on with what is there, so it is no new goal.
fn goes_on(words: &[String]) -> bool {
    const STARTS: [&str; 14] = [
        "continue",
        "resume",
        "go on",
        "carry on",
        "keep going",
        "pick up where",
        "proceed",
        "let's continue",
        "lets continue",
        "lanjut",
        "lanjutkan",
        "teruskan",
        "ayo lanjut",
        "tolong lanjutkan",
    ];
    const YES: [&str; 12] = [
        "ok", "okay", "oke", "yes", "yep", "ya", "sure", "great", "good", "and", "then", "please",
    ];
    let said = words.iter().position(|word| !YES.contains(&word.as_str()));
    let text = words[said.unwrap_or(0)..].join(" ");
    STARTS.iter().any(|start| {
        text.strip_prefix(start)
            .is_some_and(|after| after.is_empty() || after.starts_with(' '))
    })
}

/// `feat/uploads, 15 files in apps/web`.
fn from_branch(branch: Option<&str>, files: &[&String]) -> Option<String> {
    let branch = branch.filter(|branch| !PLAIN_BRANCHES.contains(branch) && !branch.is_empty())?;
    let mut all: Vec<&str> = files.iter().map(|file| file.as_str()).collect();
    all.sort_unstable();
    all.dedup();
    let folder = |file: &str| {
        file.rsplit_once('/')
            .map_or("", |(folder, _)| folder)
            .to_owned()
    };
    let mut shared = all.first().map(|file| folder(file))?;
    for file in &all {
        while !shared.is_empty() && !format!("{}/", folder(file)).starts_with(&format!("{shared}/"))
        {
            shared = folder(&shared);
        }
    }
    let count = if all.len() == 1 {
        "1 file".to_owned()
    } else {
        format!("{} files", all.len())
    };
    let place = if shared.is_empty() {
        String::new()
    } else {
        format!(" in {shared}")
    };
    Some(cut(&format!("{branch}, {count}{place}"), GOAL))
}

/// One line without secrets, cut at a word.
pub(super) fn cut(text: &str, most: usize) -> String {
    let text = redact_sensitive_content(&one_line(text));
    if text.chars().count() <= most {
        return text;
    }
    let short: String = text.chars().take(most - 1).collect();
    let end = short
        .rfind(' ')
        .filter(|end| *end > most / 2)
        .unwrap_or(short.len());
    format!("{}…", short[..end].trim_end())
}

#[cfg(test)]
mod tests;
