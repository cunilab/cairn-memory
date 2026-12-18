use super::{Fields, Kind};
use crate::capture::redact_sensitive_content;
use std::collections::HashSet;
use unicode_normalization::char::is_combining_mark;

const MAX_HINTS: usize = 4;
const MAX_HINT_BYTES: usize = 120;
const GENERIC_WORDS: &[&str] = &[
    "fix", "update", "bug", "change", "note", "misc", "stuff", "todo", "wip", "test", "task",
    "issue", "work", "patch", "other",
];

/// One save hint. `gate` is set when the hint is about what a pushed card shows (the title, the
/// summary, a likely duplicate): the note then stays a candidate and is not pushed. Every other
/// hint is advice only. `gate` is the reason for the reply's `Not shown automatically` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    pub text: String,
    pub gate: Option<&'static str>,
}

impl Hint {
    fn advice(text: &str) -> Self {
        Self {
            text: text.into(),
            gate: None,
        }
    }

    fn gating(text: String, gate: &'static str) -> Self {
        Self {
            text,
            gate: Some(gate),
        }
    }
}

/// Advise on a validated save. The duplicate, if any, has already been checked for visibility.
pub fn save_hints(
    title: &str,
    summary: &str,
    reason: &str,
    fields: &Fields,
    duplicate: Option<(&str, &str)>,
) -> Vec<Hint> {
    save_hints_with_words(title, summary, reason, fields, duplicate, true)
}

/// The 0.1.19 checks, for reasoning about candidate rows saved by that version.
pub fn legacy_save_hints(
    title: &str,
    summary: &str,
    reason: &str,
    fields: &Fields,
    duplicate: Option<(&str, &str)>,
) -> Vec<Hint> {
    save_hints_with_words(title, summary, reason, fields, duplicate, false)
}

fn save_hints_with_words(
    title: &str,
    summary: &str,
    reason: &str,
    fields: &Fields,
    duplicate: Option<(&str, &str)>,
    script_aware: bool,
) -> Vec<Hint> {
    if fields.kind() == Kind::Handoff {
        return Vec::new();
    }
    let title = words(title);
    let summary = words(summary);
    let reason = reason.trim();
    let reason_words = words(reason);
    let mut hints = Vec::new();
    if let Some((id, title)) = duplicate {
        let prefix = format!("Looks like {id} '");
        let suffix = format!("'. Use supersedes={id}.");
        if let Some(budget) = MAX_HINT_BYTES.checked_sub(prefix.len() + suffix.len()) {
            let title = redact_sensitive_content(title);
            let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
            let title = &title[..title.floor_char_boundary(budget)];
            hints.push(Hint::gating(
                format!("{prefix}{title}{suffix}"),
                "it looks like a duplicate of another note",
            ));
        }
    }
    if (!reason.is_empty() || fields.kind() != Kind::Note)
        && (reason.chars().count() < 20
            || reason_words.is_empty()
            || reason_words == title
            || reason_words == summary)
    {
        hints.push(Hint::advice(
            "Reason should explain why this is true or was chosen in at least 20 characters.",
        ));
    }
    let title = if script_aware {
        specificity_words(&title)
    } else {
        title
    };
    let summary = if script_aware {
        specificity_words(&summary)
    } else {
        summary
    };
    let count = |units: &[String]| {
        if script_aware {
            specificity_len(units)
        } else {
            units.len()
        }
    };
    if count(&title) < 3
        || title
            .iter()
            .all(|word| GENERIC_WORDS.contains(&word.as_str()))
    {
        hints.push(Hint::gating(
            if script_aware && title.iter().any(|unit| unit.starts_with(unspaced_letter)) {
                "Use more specific text in the title to name the lesson."
            } else {
                "Use at least three specific words in the title to name the lesson."
            }
            .into(),
            "its title is too weak",
        ));
    }
    if count(&summary) < 5 || title.windows(summary.len()).any(|part| part == summary) {
        hints.push(Hint::gating(
            if script_aware && summary.iter().any(|unit| unit.starts_with(unspaced_letter)) {
                "Write a more specific summary that adds to the title."
            } else {
                "Write a summary of at least five words that adds to the title."
            }
            .into(),
            "its summary is too weak",
        ));
    }
    let fields = match fields {
        Fields::Gotcha(fields)
            if [&fields.symptom, &fields.cause, &fields.fix]
                .iter()
                .any(|text| text.trim().is_empty()) =>
        {
            Some("Fill in the gotcha's symptom, cause and fix.")
        }
        Fields::Decision(fields)
            if fields.context.trim().is_empty()
                && !fields
                    .alternatives
                    .iter()
                    .any(|text| !text.trim().is_empty()) =>
        {
            Some("Add decision context or list the alternatives you considered.")
        }
        Fields::Procedure(fields) if !fields.steps.iter().any(|text| !text.trim().is_empty()) => {
            Some("List the steps of the procedure in order.")
        }
        _ => None,
    };
    hints.extend(fields.map(Hint::advice));
    hints.truncate(MAX_HINTS);
    hints
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

// Meaningful letters in Han, Kana, Hangul and Thai. Punctuation, combining marks and emoji
// never supply specificity on their own.
fn unspaced_letter(c: char) -> bool {
    c.is_alphabetic()
        && matches!(c,
            '\u{0e01}'..='\u{0e30}' | '\u{0e32}'..='\u{0e33}' | '\u{0e40}'..='\u{0e45}'
            | '\u{1100}'..='\u{11ff}' | '\u{3040}'..='\u{30ff}' | '\u{3130}'..='\u{318f}'
            | '\u{31f0}'..='\u{31ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
            | '\u{a960}'..='\u{a97f}' | '\u{ac00}'..='\u{d7ff}' | '\u{f900}'..='\u{faff}'
            | '\u{ff66}'..='\u{ff9d}' | '\u{1b000}'..='\u{1b16f}' | '\u{20000}'..='\u{323af}'
        )
}

fn specificity_words(words: &[String]) -> Vec<String> {
    let mut units = Vec::new();
    for word in words {
        let mut token = String::new();
        for letter in word.chars().filter(|&letter| !is_combining_mark(letter)) {
            if unspaced_letter(letter) {
                if !token.is_empty() {
                    units.push(std::mem::take(&mut token));
                }
                units.push(letter.to_string());
            } else {
                token.push(letter);
            }
        }
        if !token.is_empty() {
            units.push(token);
        }
    }
    units
}

fn specificity_len(units: &[String]) -> usize {
    let mut letters = HashSet::new();
    units
        .iter()
        .filter(|unit| !unit.starts_with(unspaced_letter) || letters.insert(unit.as_str()))
        .count()
}

#[cfg(test)]
mod tests;
