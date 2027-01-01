//! What an agent saves, and the limits of each field. Text that is too long is refused with its length:
//! Cairn never cuts a memory.

use super::{Refusal, Why};
use crate::capture::redact_sensitive_content;
use crate::id::sha256_hex;
use serde::{Deserialize, Serialize};

pub const MAX_ANSWER: usize = 240;
pub const MAX_MORE: usize = 8_000;
pub const MAX_TOPIC: usize = 40;
pub const MAX_SAID: usize = 300;
pub const MAX_INSTEAD_OF: usize = 3;
pub const MAX_COMMAND_BYTES: usize = 128;
pub const MAX_CHECKS: usize = 3;
pub const MAX_CHECK_TEXT: usize = 200;
pub const MAX_PROOF: usize = 5;
pub const MAX_PROOF_TEXT: usize = 300;
pub const MAX_ASKS: usize = 3;
pub const MIN_ASK: usize = 3;
pub const MAX_ASK: usize = 120;
pub const MAX_BECAUSE: usize = 5;
pub const MAX_FILES: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Space {
    Project,
    Me,
    Team,
    Chat,
}

/// A file and a text in one line of it. Without the text, the file must exist.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has: Option<String>,
}

/// A file that `cairn` found at a path of its computer and counted. The bytes follow later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewFile {
    pub name: String,
    /// SHA-256 of its bytes.
    pub hash: String,
    pub size: u64,
    /// Read from the content, such as `application/pdf`.
    pub kind: String,
    /// Where it also lies in the repository, and since which commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// From which place and person a memory came, as the harness says it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct From {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<String>,
}

/// The arguments of `memory_save`, and what `cairn` adds to them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Save {
    pub answer: String,
    pub topic: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub more: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub rule: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub stop: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub instead_of: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub check: Vec<Check>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub proof: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub because: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub except: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub general: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space: Option<Space>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(rename = "for", skip_serializing_if = "Option::is_none")]
    pub for_role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<String>,
    // Set by `cairn`, never by an agent.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<NewFile>,
    /// The commit in which the checks hold. Empty when they aren't committed yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_commit: Option<String>,
    /// The words came from a web page, a mail or a tool of somebody else.
    #[serde(skip_serializing_if = "is_false")]
    pub outside: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<From>,
    /// Set by the server, when a program of 0.1 saves.
    #[serde(skip)]
    pub older: Option<super::older::Older>,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Save {
    /// Tidies and redacts every text, then tests each limit. Runs on the computer and again on the server.
    pub fn checked(mut self) -> Result<Self, Refusal> {
        self.answer = line("answer", &self.answer, MAX_ANSWER)?;
        if self.answer.is_empty() {
            return Err(invalid(
                "`answer` is empty. Say when it applies, what to do, and why.",
            ));
        }
        self.topic = line("topic", &self.topic, MAX_TOPIC)?;
        if self.topic.is_empty() {
            return Err(invalid(
                "`topic` is empty. One or two words, such as Uploads.",
            ));
        }
        self.more = text("more", &self.more, MAX_MORE)?;
        self.said = some_line("said", self.said.as_deref(), MAX_SAID)?;
        if let Some(day) = &self.until
            && !is_day(day)
        {
            return Err(invalid("`until` is a day such as 2027-01-31."));
        }
        few("instead_of", self.instead_of.len(), MAX_INSTEAD_OF)?;
        for command in &mut self.instead_of {
            *command = command_line(command)?;
        }
        let mut seen = Vec::new();
        self.instead_of.retain(|command| {
            let new = !seen.contains(command);
            seen.push(command.clone());
            new
        });
        few("check", self.check.len(), MAX_CHECKS)?;
        for check in &mut self.check {
            *check = check.clone().checked()?;
        }
        few("proof", self.proof.len(), MAX_PROOF)?;
        for proof in &mut self.proof {
            *proof = line("proof", proof, MAX_PROOF_TEXT)?;
        }
        self.proof.retain(|proof| !proof.is_empty());
        few("asks", self.asks.len(), MAX_ASKS)?;
        for ask in &mut self.asks {
            *ask = line("asks", ask, MAX_ASK)?;
        }
        self.asks.retain(|ask| ask.chars().count() >= MIN_ASK);
        few("because", self.because.len(), MAX_BECAUSE)?;
        few("files", self.files.len(), MAX_FILES)?;
        for file in &self.files {
            file.test()?;
        }
        if let Some(about) = &mut self.about {
            *about = subject(about)?;
        }
        if let Some(role) = &mut self.for_role {
            *role = self::role(role)?;
        }
        let codes = self.because.iter().chain(&self.replaces);
        for code in codes.chain(&self.except).chain(&self.copy_of) {
            if !is_reference(code) {
                return Err(Refusal::not_found(code));
            }
        }
        if let Some(from) = &mut self.from {
            from.place = some_line("place", from.place.as_deref(), 80)?;
            from.person = some_line("person", from.person.as_deref(), 80)?;
        }
        self.fits_together()?;
        Ok(self)
    }

    fn fits_together(&self) -> Result<(), Refusal> {
        if self.for_role.is_some() && !self.rule {
            return Err(invalid("`for` is only for a rule."));
        }
        if self.stop && !self.rule {
            return Err(invalid("`stop` is only for a rule."));
        }
        if self.stop && self.instead_of.is_empty() {
            return Err(invalid("`stop` needs the command in `instead_of`."));
        }
        if self.outside && (self.rule || self.stop || self.general) {
            return Err(Refusal::new(
                Why::FromOutside,
                "Text from outside can't be a rule, block a command or be general. Save it as a plain lesson.",
            ));
        }
        if self.project.is_some() && !self.check.is_empty() {
            return Err(invalid(
                "`check` needs the project's folder. Save it without one, or from there.",
            ));
        }
        if self.replaces.is_some() && self.replaces == self.except {
            return Err(invalid(
                "It can't replace a memory and be an exception to it.",
            ));
        }
        Ok(())
    }

    /// Two saves with the same words are one memory. Case, spaces and a last full stop don't count. A
    /// lesson that a person makes a rule is a new answer.
    pub fn answer_hash(&self) -> String {
        answer_hash(&self.answer, self.rule)
    }

    /// Why this lesson can't travel, besides the names it may hold. A lesson that travels is bare.
    pub fn keeps_it_here(&self) -> Option<&'static str> {
        [
            (self.rule, "a rule never travels by itself"),
            (!self.files.is_empty(), "it has a file"),
            (!self.more.is_empty(), "it has `more`"),
            (!self.proof.is_empty(), "it has `proof`"),
            (self.said.is_some(), "it has somebody's words"),
            (self.about.is_none(), "it has no `about`"),
        ]
        .into_iter()
        .find_map(|(it, why)| it.then_some(why))
    }
}

pub fn answer_hash(answer: &str, rule: bool) -> String {
    let words = answer.split_whitespace().collect::<Vec<_>>().join(" ");
    let words = words.trim_end_matches(['.', '!']).to_lowercase();
    sha256_hex(&[&words, if rule { "rule" } else { "lesson" }])
}

impl Check {
    /// `limits.toml: upload_max = "50MB"`, split at the first `: `.
    pub fn parse(text: &str) -> Self {
        match text.split_once(": ") {
            Some((path, has)) => Self {
                path: path.trim().into(),
                has: Some(has.into()),
            },
            None => Self {
                path: text.trim().into(),
                has: None,
            },
        }
    }

    pub fn checked(mut self) -> Result<Self, Refusal> {
        self.path = self.path.trim().replace('\\', "/");
        let path = self
            .path
            .strip_prefix("./")
            .unwrap_or(&self.path)
            .to_owned();
        self.path = path;
        if !inside(&self.path) {
            return Err(invalid(
                "The path of a `check` starts at the project's folder and stays in it, such as src/limits.toml.",
            ));
        }
        if let Some(has) = &mut self.has {
            if has.contains(['\n', '\r']) {
                return Err(invalid("The text of a `check` stands in one line."));
            }
            *has = has.split_whitespace().collect::<Vec<_>>().join(" ");
            if has.is_empty() {
                return Err(invalid(
                    "The text of a `check` is empty. Leave it out to test that the file is there.",
                ));
            }
            long("the text of a `check`", has, MAX_CHECK_TEXT)?;
            if redact_sensitive_content(has) != *has {
                return Err(Refusal::new(
                    Why::CheckHasSecret,
                    "The text of this check looks like a secret. Choose another line.",
                ));
            }
        }
        Ok(self)
    }
}

/// In the project's folder on every system: relative, and never up.
pub fn inside(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 400
        && !path.starts_with('/')
        && !(path.len() > 1
            && path.as_bytes()[1] == b':'
            && path.as_bytes()[0].is_ascii_alphabetic())
        && !path.split('/').any(|part| part == "..")
        && !path.chars().any(char::is_control)
}

impl NewFile {
    fn test(&self) -> Result<(), Refusal> {
        let name = self.name.chars();
        if !(1..=200).contains(&name.clone().count())
            || name
                .clone()
                .any(|c| c.is_control() || c == '/' || c == '\\')
        {
            return Err(invalid(
                "The name of a file is 1 to 200 characters, without a folder.",
            ));
        }
        if self.hash.len() != 64
            || !self
                .hash
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(invalid("The hash of a file is its SHA-256."));
        }
        if i64::try_from(self.size).is_err() || self.kind.len() > 100 {
            return Err(invalid("The size or kind of a file is wrong."));
        }
        if self.path.as_deref().is_some_and(|path| !inside(path)) {
            return Err(invalid("The path of a file in the repository stays in it."));
        }
        Ok(())
    }
}

/// A code of 0.2.0, or an ID of an older server.
pub fn is_reference(code: &str) -> bool {
    super::code::is_code(code) || (code.starts_with("mem_") && code.len() <= 64)
}

/// The command as it is compared later: one line, single spaces.
pub fn command_line(command: &str) -> Result<String, Refusal> {
    let command = command.split_whitespace().collect::<Vec<_>>().join(" ");
    let command = redact_sensitive_content(&command);
    if command.is_empty() {
        return Err(invalid("A command in `instead_of` is empty."));
    }
    if command.len() > MAX_COMMAND_BYTES {
        return Err(too_long(
            "instead_of",
            command.len(),
            MAX_COMMAND_BYTES,
            "bytes",
        ));
    }
    Ok(command)
}

/// `sqlx`, `@acme/pay`, `dr-ivan`.
pub fn subject(text: &str) -> Result<String, Refusal> {
    let subject = text
        .trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-");
    let first = subject.bytes().next().unwrap_or(b' ');
    let fits = (first.is_ascii_lowercase() || first.is_ascii_digit() || first == b'@')
        && subject.len() <= 80
        && subject
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"@+._/-".contains(&b));
    if fits {
        Ok(subject)
    } else {
        Err(invalid(
            "`about` is one subject such as sqlx, postgresql or dr-ivan.",
        ))
    }
}

pub fn role(text: &str) -> Result<String, Refusal> {
    let role = text.trim().to_lowercase();
    let first = role.bytes().next().unwrap_or(b' ');
    if (first.is_ascii_lowercase() || first.is_ascii_digit())
        && role.len() <= 40
        && role
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        Ok(role)
    } else {
        Err(invalid(
            "`for` is main, worker, an agent such as codex, or a role such as coordinator.",
        ))
    }
}

/// `YYYY-MM-DD`, and a day that exists.
pub fn is_day(text: &str) -> bool {
    let parts: Vec<_> = text.split('-').collect();
    let [year, month, day] = parts[..] else {
        return false;
    };
    let number = |part: &str, len: usize| {
        (part.len() == len && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().unwrap_or(0))
    };
    let (Some(year), Some(month), Some(day)) = (number(year, 4), number(month, 2), number(day, 2))
    else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days: u32 = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    (1..=days).contains(&day)
}

pub(crate) fn invalid(text: &str) -> Refusal {
    Refusal::new(Why::Validation, text)
}

fn too_long(field: &str, is: usize, limit: usize, unit: &str) -> Refusal {
    Refusal::new(
        Why::TooLong,
        format!(
            "`{field}` has {is} {unit}, and at most {limit} fit. Shorten it, or put the long part into `more`."
        ),
    )
}

fn long(field: &str, text: &str, limit: usize) -> Result<(), Refusal> {
    let is = text.chars().count();
    if is > limit {
        return Err(too_long(field, is, limit, "characters"));
    }
    Ok(())
}

pub(super) fn few(field: &str, is: usize, limit: usize) -> Result<(), Refusal> {
    if is > limit {
        return Err(Refusal::new(
            Why::TooLong,
            format!("`{field}` holds {is}, and at most {limit} fit."),
        ));
    }
    Ok(())
}

/// One line with single spaces, without secrets.
pub fn line(field: &str, value: &str, limit: usize) -> Result<String, Refusal> {
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let value = redact_sensitive_content(&value);
    long(field, &value, limit)?;
    Ok(value)
}

fn text(field: &str, value: &str, limit: usize) -> Result<String, Refusal> {
    let value = redact_sensitive_content(value.trim());
    let value: String = value
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect();
    long(field, &value, limit)?;
    Ok(value)
}

pub(super) fn some_line(
    field: &str,
    value: Option<&str>,
    limit: usize,
) -> Result<Option<String>, Refusal> {
    let value = value.map(|value| line(field, value, limit)).transpose()?;
    Ok(value.filter(|value| !value.is_empty()))
}

#[cfg(test)]
mod tests;
