//! Is this session the person, or an agent that another agent started? An orchestrator writes the first
//! message of its workers. If Cairn took that for the person's words, a program could make rules.

use serde::Deserialize;

/// How many first characters of a message are compared. Shorter ones say nothing: people type “go on” often.
pub const BEGINNING: usize = 60;
/// In so many other sessions of 30 days, the same beginning is a template. The trigger `who_began` of
/// `migrations/v2/0001_tables.sql` holds the same numbers.
pub const OTHER_SESSIONS: usize = 3;

#[derive(Deserialize)]
struct Known {
    /// The orchestrator.
    from: String,
    /// The day it was seen.
    seen: String,
    begins: String,
}

/// The sentences with which an orchestrator begins, from one file, so that a new one is one line.
fn known() -> &'static [Known] {
    static KNOWN: std::sync::OnceLock<Vec<Known>> = std::sync::OnceLock::new();
    KNOWN.get_or_init(|| {
        serde_json::from_str(include_str!("speaker/known.json")).expect("the list of this crate")
    })
}

/// The first message of a session was written by an orchestrator. Spaces and line breaks don't count.
pub fn is_from_orchestrator(first_message: &str) -> bool {
    let words = first_message
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    known().iter().any(|known| {
        debug_assert!(!known.from.is_empty() && super::memory::is_day(&known.seen));
        words.starts_with(&known.begins)
    })
}

#[cfg(test)]
mod tests;
