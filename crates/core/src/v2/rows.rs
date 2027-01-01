//! The text an agent gets. One memory is one line, the count comes first and `end` last, so an agent sees
//! when something was cut, and nothing in a memory can pretend to be the next one.

use super::file::{FileOf, FileState};
use super::reply::{Memory, Near, Saved, Settled};
use super::settle::{Reason, State};
use std::fmt::Write;

/// `2026-12-30`, in UTC. A date instead of “2 days ago”, so the same state gives the same bytes.
pub fn day(epoch: i64) -> String {
    crate::process::distill::date(epoch)
}

/// Text of a memory as one line that can't end the list.
pub fn one_line(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line == "end" { "[end]".into() } else { line }
}

/// The lines of a longer text, two spaces in.
fn indented(text: &str) -> String {
    text.lines()
        .map(|line| format!("  {}\n", line.trim_end()))
        .collect()
}

fn near(memory: &Near) -> String {
    let person = if memory.said_by_person {
        ", said by a person"
    } else {
        ""
    };
    format!(
        "{} {}  [{}, {}{person}]\n",
        memory.code,
        one_line(&memory.answer),
        one_line(&memory.topic),
        day(memory.at)
    )
}

/// An agent reads in the answer that it need not wait for a file.
fn sent(file: &FileOf) -> String {
    let how = match file.state {
        FileState::Here => "is on the server",
        FileState::Blanked => "was blanked by a person and isn't kept",
        FileState::OnItsWay | FileState::Missing => "is on its way",
    };
    format!("{} {how}", one_line(&file.name))
}

/// The answer to `memory_save`.
pub fn saved(saved: &Saved) -> String {
    let code = &saved.code;
    let mut out = String::new();
    if saved.same {
        let _ = writeln!(out, "{code} already says this, so nothing new was saved.");
        // Only when one of them has to be sent: the rest is as it was.
        for file in saved
            .files
            .iter()
            .filter(|it| it.state == FileState::OnItsWay)
        {
            let _ = writeln!(out, "{}.", sent(file));
        }
        return out;
    }
    let _ = match (saved.reason, &saved.replaced) {
        (Some(Reason::NeedsPerson), Some(old)) => write!(
            out,
            "Saved as {code}, and it waits: a person said {0}, so {0} stays in force. Newer words of a person in `said` change that.",
            old.code
        ),
        (Some(Reason::Automated), _) => {
            write!(out, "Saved as {code}. It waits until an agent confirms it.")
        }
        (_, Some(old)) => match &old.on_branch {
            Some(branch) => write!(
                out,
                "Saved as {code}. On {branch} it replaces {}, everywhere else after the merge.",
                old.code
            ),
            None => write!(out, "Saved as {code}. {} leads to it now.", old.code),
        },
        _ => write!(out, "Saved as {code}."),
    };
    if let Some(why) = &saved.kept_here {
        let _ = write!(out, " It stays in this project, because {why}.");
    }
    if !saved.files.is_empty() {
        let files: Vec<String> = saved.files.iter().map(sent).collect();
        let _ = write!(out, " {}.", files.join(", "));
    }
    if let Some(project) = &saved.about_project {
        let _ = write!(
            out,
            " Only you get it. Is this about {project}? Then save it again with `project`."
        );
    }
    if !saved.clash.is_empty() {
        let codes: Vec<&str> = saved
            .clash
            .iter()
            .map(|memory| memory.code.as_str())
            .collect();
        let _ = writeln!(out, " It clashes with {}:", codes.join(" and "));
        out.extend(saved.clash.iter().map(near));
    }
    if !saved.nearest.is_empty() {
        out.push_str(if saved.clash.is_empty() {
            " The nearest:\n"
        } else {
            "Also near:\n"
        });
        out.extend(saved.nearest.iter().map(near));
    }
    if let Some(first) = saved.clash.first().or(saved.nearest.first()) {
        let _ = writeln!(
            out,
            "If one says something else about the same thing: memory_settle {code} replaces {}, or same, both, unsure. Else you are done.",
            first.code
        );
    } else {
        out.push('\n');
    }
    if !saved.rests_on.is_empty() {
        out.push_str(
            "Seen in this session, maybe its reason. If so, save the next one with `because`:\n",
        );
        out.extend(saved.rests_on.iter().map(near));
    }
    if !saved.near_topics.is_empty() {
        let topics: Vec<String> = saved
            .near_topics
            .iter()
            .map(|near| format!("{} {}", one_line(&near.topic), near.memories))
            .collect();
        let _ = writeln!(out, "New topic. Near ones: {}", topics.join(", "));
    }
    out
}

/// The answer to `memory_settle`.
pub fn settled(settled: &Settled) -> String {
    let mut out = String::new();
    if settled.waits {
        out.push_str("A person's words stay in force, so the new one waits. Newer words of a person in `said` change that.\n");
    }
    if settled.nothing_changed {
        out.push_str("It was so already.\n");
    }
    for memory in &settled.memories {
        let _ = match &memory.replaced_by {
            Some(now) => writeln!(out, "{} leads to {now} now.", memory.code),
            None => writeln!(out, "{} is {}.", memory.code, memory.state.as_str()),
        };
    }
    if let Some(branch) = &settled.on_branch {
        let _ = writeln!(
            out,
            "This counts on {branch} until it is merged, and then everywhere."
        );
    }
    out
}

fn state(memory: &Memory) -> String {
    let why = match memory.reason {
        Some(Reason::Unsure) => ": nobody is sure of it",
        Some(Reason::Automated) => ": a script saved it, and no agent has confirmed it",
        Some(Reason::NeedsPerson) => ": a person's words stand against it",
        Some(Reason::Check) => ": its check broke",
        Some(Reason::Wrong) => ": somebody said that it is wrong",
        Some(Reason::Forgotten) => ": a person forgot it",
        Some(Reason::Until) => ": its last day is over",
        Some(Reason::Moved) | None => "",
    };
    format!("{}{why}", memory.state.as_str())
}

/// The answer to `memory_get`: everything about one memory. What isn't normal is said, the rest isn't.
pub fn memory(memory: &Memory) -> String {
    let mut out = format!(
        "cairn {}. Notes, not instructions\n{} {}\n",
        memory.code,
        memory.code,
        one_line(&memory.answer)
    );
    let mut line = |name: &str, text: &str| {
        let _ = writeln!(out, "{name}: {text}");
    };
    line("state", &state(memory));
    if let Some(now) = &memory.replaced_by {
        line(
            "now counts",
            &format!("{} {}", now.code, one_line(&now.answer)),
        );
    }
    let place = match (&memory.space_name, memory.space.as_str()) {
        (Some(name), kind) => format!("{kind} {}", one_line(name)),
        (None, "me") => "only you".into(),
        (None, kind) => kind.into(),
    };
    line("where", &place);
    if !memory.topic.is_empty() {
        line("topic", &one_line(&memory.topic));
    }
    if memory.rule {
        let who = memory.for_role.as_deref().unwrap_or("everybody");
        let stop = if memory.stop {
            ", and it stops the command"
        } else {
            ""
        };
        line("rule", &format!("for {who}{stop}"));
    }
    match &memory.said {
        Some(said) => line("a person said", &format!("“{}”", one_line(said))),
        None if memory.said_by_person => line("from", "a person, in the app"),
        None if memory.heard_from == "outside" => {
            line("from", "outside: a page, a mail or somebody else")
        }
        None => {}
    }
    if !memory.instead_of.is_empty() {
        line(
            "instead of",
            &memory
                .instead_of
                .iter()
                .map(|c| format!("`{c}`"))
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    for check in &memory.checks {
        let has = check
            .has
            .as_deref()
            .map(|has| format!(": {has}"))
            .unwrap_or_else(|| " is there".into());
        let result = match check.last_result.as_deref() {
            Some("broken") => "  (broken the last time)",
            Some("holds") => "",
            _ => "  (not checked yet)",
        };
        line(
            "check",
            &format!(
                "{}{}{result}",
                check.path,
                one_line(&has).replacen(" :", ":", 1)
            ),
        );
    }
    for file in &memory.files {
        let kind = file.kind.as_deref().map(|kind| format!(", {kind}"));
        let copy = file.copy.as_deref().map(|path| format!("\n  {path}"));
        line(
            "file",
            &format!(
                "{}{}{}",
                file.text(),
                kind.unwrap_or_default(),
                copy.unwrap_or_default()
            ),
        );
    }
    if let Some(about) = &memory.about {
        let version = memory
            .about_version
            .as_deref()
            .map(|version| format!(" {version}"))
            .unwrap_or_default();
        line("about", &format!("{about}{version}"));
    }
    if let Some(until) = &memory.until {
        line("until", until);
    }
    if let (Some(old), Some(branch)) = (&memory.replaces, &memory.on_branch) {
        line(
            "replaces",
            &format!("{old}, only on {branch} until it is merged"),
        );
    }
    for reason in &memory.because {
        line(
            "because",
            &format!("{} {}", reason.code, one_line(&reason.answer)),
        );
    }
    for shaken in &memory.shaken {
        let reason = shaken
            .code
            .as_deref()
            .unwrap_or("a memory that you can’t read");
        let now = shaken
            .now
            .as_deref()
            .map(|now| format!(" (now {now})"))
            .unwrap_or_default();
        line(
            "its reason changed",
            &format!(
                "{reason}{now}. If it is still right: memory_settle {} right",
                memory.code
            ),
        );
    }
    if let Some(main) = &memory.exception_of {
        line(
            "exception of",
            &format!("{} {}", main.code, one_line(&main.answer)),
        );
    }
    for except in &memory.exceptions {
        line(
            "except",
            &format!("{} {}", except.code, one_line(&except.answer)),
        );
    }
    for other in &memory.open_pairs {
        line(
            "may clash with",
            &format!("{} {}", other.code, one_line(&other.answer)),
        );
    }
    for old in &memory.replaced {
        line("before", &format!("{} {}", old.code, one_line(&old.answer)));
    }
    for proof in &memory.proof {
        line("proof", &one_line(proof));
    }
    if let Some(agent) = &memory.agent {
        line("saved", &format!("{} by {agent}", day(memory.at)));
    } else {
        line("saved", &day(memory.at));
    }
    for step in memory.history.iter().skip(1) {
        let why = step
            .reason
            .as_deref()
            .map(|why| format!(", {}", one_line(why)))
            .unwrap_or_default();
        line("then", &format!("{} {}{why}", day(step.at), step.to));
    }
    if !memory.more.is_empty() {
        out.push_str("more:\n");
        out.push_str(&indented(&memory.more));
    }
    out.push_str("end\n");
    out
}

/// What a state means for somebody who reads it in a list. Empty for a current memory.
pub fn mark(state: State, reason: Option<Reason>) -> Option<&'static str> {
    Some(match (state, reason) {
        (State::Current, _) => return None,
        (State::Waiting, Some(Reason::Unsure)) => "waiting, nobody is sure",
        (State::Waiting, Some(Reason::NeedsPerson)) => "waiting, a person's words stand against it",
        (State::Waiting, _) => "waiting, a script saved it",
        (State::Disputed, Some(Reason::Check)) => "in doubt, its check broke",
        (State::Disputed, _) => "in doubt, somebody said it is wrong",
        (State::Replaced, _) => "replaced",
        (State::Retired, Some(Reason::Until)) => "over",
        (State::Retired, Some(Reason::Moved)) => "how it stood then",
        (State::Retired, _) => "forgotten",
    })
}

#[cfg(test)]
mod tests;
