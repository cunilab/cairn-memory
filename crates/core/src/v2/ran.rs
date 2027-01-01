//! What became of the commands of a session. `cairn` sees each one on the computer: which one failed and
//! works again, what lay between, and if an advice was followed. The server counts. No model reads any of it.

use super::command::commands;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// Between a failure and its end. More of them explain nothing.
pub const MOST: usize = 20;
/// A command on its way to the end of an error counts up to this many steps.
pub const STEPS: u8 = 10;
/// A longer command is no line for the start of a session.
pub const RUN: usize = 120;

/// One report. Each list is mostly empty.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Ran {
    /// Errors that are over: the command works again.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ended: Vec<Ended>,
    /// A memory had warned of this command, and it ran again.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub again: Vec<Again>,
    /// The first try after a failure, with or without help.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tries: Vec<Try>,
    /// An advice was followed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub used: Vec<Used>,
    /// A command that does a job of this project, and worked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<Worked>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Ended {
    pub error: String,
    pub steps: u8,
    /// What lay between: commands that change something, and edited files.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Again {
    pub code: String,
    /// As the memory has it in `instead_of`.
    pub command: String,
    pub worked: bool,
}

/// A lesson was shown or held back after a failure. `worked` comes with the next try, `steps` when it is over.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Try {
    pub held: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Used {
    pub code: String,
    pub worked: bool,
    /// It was the answer to a failed command. Only then it can carry a lesson to other projects.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub after_failure: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Worked {
    pub command: String,
    /// The length of its output.
    pub bytes: usize,
}

impl Ran {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// What the server knows better than `cairn`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Heard {
    /// These errors ended for the second time, and no memory knows them. A good moment to save.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub worth_saving: Vec<String>,
}

/// Without `2>&1` and `> out.txt`: where the output goes makes no other command of it.
fn bare(command: &str) -> Vec<&str> {
    static TO_FILE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(\d|&)?(>>?|<)(&\d|\S+)?$").expect("a pattern"));
    let mut words = Vec::new();
    let mut skip = false;
    for word in command.split_whitespace() {
        if std::mem::take(&mut skip) {
            continue;
        }
        if TO_FILE.is_match(word) {
            skip = word.ends_with(['>', '<']);
            continue;
        }
        words.push(word);
    }
    words
}

/// The failed command runs again: the same one, or a wider one, such as `cargo test` after `cargo test cart`.
pub fn same_run(failed: &str, now: &str) -> bool {
    let (failed, now) = (bare(failed), bare(now));
    now.len() >= failed.len().min(2) && failed.starts_with(&now)
}

/// Programs that say nothing about the work: they only read, move or filter.
const ASIDE: [&str; 38] = [
    "git", "gh", "cd", "ls", "cat", "echo", "printf", "head", "tail", "grep", "rg", "sed", "awk",
    "sort", "uniq", "wc", "find", "xargs", "tee", "jq", "true", "false", "test", "rm", "cp", "mv",
    "mkdir", "touch", "chmod", "export", "source", ".", "set", "sleep", "kill", "which", "curl",
    "cairn",
];

fn is_aside(command: &str) -> bool {
    let program = command.split_whitespace().next().unwrap_or_default();
    let program = program.rsplit('/').next().unwrap_or(program);
    ASIDE.contains(&program)
}

/// The command of a line that an error belongs to. `None` when it can't be told: then the error gets no ending.
pub fn whose(line: &str, error: &str) -> Option<String> {
    let all = commands(line);
    if let [one] = &all[..] {
        return Some(one.clone());
    }
    let mut real: Vec<&String> = all.iter().filter(|command| !is_aside(command)).collect();
    if real.len() > 1 {
        let names_it = |command: &&String| {
            let program = command.split_whitespace().next().unwrap_or_default();
            error
                .split(|c: char| !c.is_alphanumeric() && c != '-')
                .any(|word| word.eq_ignore_ascii_case(program))
        };
        let named: Vec<&String> = real.iter().copied().filter(|it| names_it(it)).collect();
        real = named;
    }
    match &real[..] {
        [one] => Some((*one).clone()),
        _ => None,
    }
}

/// The words of each job, as they stand in commands of any tool.
const JOBS: [(&str, &[&str]); 7] = [
    (
        "test",
        &[
            "test", "tests", "nextest", "pytest", "unittest", "jest", "vitest", "rspec", "phpunit",
            "ctest", "tox",
        ],
    ),
    (
        "format",
        &["fmt", "format", "prettier", "rustfmt", "gofmt", "black"],
    ),
    (
        "lint",
        &[
            "lint",
            "clippy",
            "eslint",
            "vet",
            "golangci-lint",
            "flake8",
            "shellcheck",
            "stylelint",
        ],
    ),
    (
        "types",
        &["typecheck", "type-check", "types", "tsc", "mypy", "pyright"],
    ),
    ("migrate", &["migrate", "migration", "migrations"]),
    ("build", &["build", "compile", "assemble"]),
    ("start", &["start", "serve", "dev", "up", "runserver"]),
];

/// The job of a command, known by its words: test, build, lint, format, types, start or migrate.
pub fn job(command: &str) -> Option<&'static str> {
    if is_aside(command) {
        return None;
    }
    let words: Vec<String> = bare(command)
        .iter()
        .take(6)
        .filter(|word| !word.starts_with('-') && !word.contains(['/', '.']))
        .take(3)
        .map(|word| word.to_lowercase())
        .collect();
    for word in &words {
        // `test:unit` is a test, and `db:migrate` a migration.
        for part in std::iter::once(word.as_str()).chain(word.split(':')) {
            if let Some((job, _)) = JOBS.iter().find(|(_, known)| known.contains(&part)) {
                return Some(job);
            }
        }
    }
    match [
        words.first().map(String::as_str),
        words.get(1).map(String::as_str),
    ] {
        [Some("ruff" | "biome"), Some("check")] => Some("lint"),
        [Some("cargo" | "deno"), Some("check")] => Some("types"),
        [Some("make" | "just"), Some("check")] => Some("test"),
        [Some("cargo" | "go" | "dotnet" | "flutter"), Some("run")] => Some("start"),
        _ => bare(command).contains(&"--test").then_some("test"),
    }
}

/// A command that does a job from the top of the project, with the filters behind it. What stands in front,
/// such as `cd web`, makes it a command of another folder.
pub fn job_line(line: &str) -> Option<String> {
    let all = commands(line);
    let (first, rest) = all.split_first()?;
    let line = line.trim();
    let fits = line.len() <= RUN
        && !line.contains('\n')
        && !line.contains("&&")
        && !line.contains(';')
        && !line.contains("||")
        && rest.iter().all(|command| is_aside(command));
    (fits && job(first).is_some()).then(|| line.to_owned())
}

/// It changes files, a database or what is installed. Tests and builds don't.
pub fn changes(command: &str) -> bool {
    !is_aside(command) && !matches!(job(command), Some("test" | "build" | "lint" | "types" | "start"))
        // These change files although they stand aside elsewhere.
        || command.split_whitespace().next().is_some_and(|program| matches!(program, "rm" | "cp" | "mv" | "mkdir" | "chmod" | "touch"))
        || command.starts_with("sed -i")
        || starts(command, &["git checkout", "git stash", "git pull", "git merge", "git rebase", "git reset", "git restore", "git switch", "git submodule", "git clean"])
}

fn starts(command: &str, known: &[&str]) -> bool {
    known
        .iter()
        .any(|known| super::command::starts_with(command, known))
}

/// Commands and options that a memory names and that the agent hasn't tried yet.
pub fn advice(answer: &str, failed: &str) -> Vec<String> {
    static NAMED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"`([^`]+)`|(?:^|[\s(])(--?[a-zA-Z][\w-]*)").expect("a pattern")
    });
    let mut names: Vec<String> = Vec::new();
    for found in NAMED.captures_iter(answer) {
        let name = found
            .get(1)
            .or(found.get(2))
            .map_or("", |name| name.as_str())
            .trim();
        // A file or a value isn't something to run.
        let runs = name.starts_with('-')
            || name.contains(' ') && name.starts_with(|c: char| c.is_ascii_lowercase() || c == '.');
        if runs && !holds(failed, name) && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// The line runs this command, or has this option.
pub fn holds(line: &str, name: &str) -> bool {
    let all = commands(line);
    if name.starts_with('-') {
        return all.iter().any(|command| {
            command
                .split_whitespace()
                .any(|word| word == name || word.split('=').next() == Some(name))
        });
    }
    let name: Vec<&str> = name.split_whitespace().collect();
    all.iter().any(|command| {
        let words: Vec<&str> = command.split_whitespace().collect();
        words.windows(name.len().max(1)).any(|part| part == name)
    })
}

/// What ended an error in other sessions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Before {
    /// A command or a file. Empty when it worked again without any change.
    pub what: String,
    pub kind: String,
    pub times: i64,
    pub sessions: i64,
    /// A day, such as 2026-12-03.
    pub last: String,
}

/// 45 tokens, without the first word and the last line.
const BEFORE: usize = 170;

/// At most 45 tokens, as facts and not as advice. Nothing when nobody knows how it ended.
pub fn seen_before(before: &[Before]) -> Option<String> {
    let first = before.first()?;
    let times = |n: i64| if n == 1 { "session" } else { "sessions" };
    let head = format!(
        "seen in {} {} here, last on {}",
        first.sessions,
        times(first.sessions),
        first.last
    );
    if first.kind == "again" {
        return Some(format!(
            "{head}\nit worked again without any change ({} of {}). Run it once more first",
            first.times, first.sessions
        ));
    }
    let mut line = format!("{head}\nit worked again after: ");
    let empty = line.len();
    for it in before.iter().filter(|it| it.kind != "again") {
        let next = match it.kind.as_str() {
            "file" => format!("a change in {} ({})", it.what, it.times),
            _ => format!("`{}` ({})", super::rows::one_line(&it.what), it.times),
        };
        let comma = if line.len() == empty { "" } else { ", " };
        if line.len() + comma.len() + next.len() <= BEFORE {
            line.push_str(comma);
            line.push_str(&next);
        }
    }
    (line.len() > empty).then_some(line)
}

/// At the end of a turn, once, when this error has ended for the second time and no memory knows it.
pub fn worth_saving(line: &str) -> String {
    format!(
        "This error ended for the second time, and no memory knows it: \"{}\". If you know what solved it, \
         memory_save it: when it comes, what to do, and why.",
        super::rows::one_line(line)
    )
}

#[cfg(test)]
mod tests;
