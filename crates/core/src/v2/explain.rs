//! “Why didn't it show this?” What happened to one memory in the last 7 days, and what holds it back now.

use super::recall::{Left, Moment};
use super::reply::CheckShown;
use super::rows::{day, one_line};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Explained {
    pub code: String,
    pub answer: String,
    /// What keeps it from coming by itself now. The checks are tested on the computer that asks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub now: Vec<Left>,
    /// The memory that took its place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_branch: Option<String>,
    /// Commands that it no longer interrupts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quiet_for: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckShown>,
    /// The newest first.
    #[serde(default)]
    pub moments: Vec<Happened>,
}

/// The same thing, as often as it happened in the last 7 days.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Happened {
    pub moment: Moment,
    pub shown: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<Left>,
    /// For a warning: the command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub times: i64,
    pub last_at: i64,
}

/// One reason in words.
pub fn because(why: Left) -> &'static str {
    match why {
        Left::CheckBroken => "its check doesn't hold in this checkout",
        Left::Waiting => "it waits for an agent or a person to confirm it",
        Left::Disputed => "somebody or a check said that it is wrong, and nobody has settled it",
        Left::Replaced => "a newer one took its place",
        Left::Retired => "it is retired",
        Left::OtherBranch => "it counts on another branch only",
        Left::WeakMatch => "it was close, but under the limit",
        Left::NoRoom => "better ones filled the room",
        Left::AlreadyShown => "it came earlier in this session",
        Left::TooLate => "the answer came too late",
        Left::ReasonChanged => "what it rests on has changed",
        Left::Quiet => "it warned before this command in two sessions, and the command worked",
        Left::OtherVersion => "it is for another main version than this project uses",
        Left::HeldOut => "held back, to measure if Cairn helps",
        Left::NotSeen => "it wasn't close to anything in the last 7 days",
    }
}

fn at(moment: Moment) -> &'static str {
    match moment {
        Moment::Opening => "at the start of a session",
        Moment::Message => "at a message",
        Moment::Mistake => "at a command it warns of",
        Moment::File => "at a file",
        Moment::Failed => "after a failed command",
        Moment::Search => "in a search",
    }
}

/// What `cairn why <code>` prints.
pub fn text(about: &Explained) -> String {
    let mut out = format!("{} {}\n", about.code, one_line(&about.answer));
    for why in &about.now {
        let more = match why {
            Left::Replaced => about.replaced_by.as_ref().map(|code| format!(": {code}")),
            Left::OtherBranch => about.on_branch.as_ref().map(|branch| format!(": {branch}")),
            Left::Quiet => Some(format!(": `{}`", about.quiet_for.join("`, `"))),
            _ => None,
        };
        let _ = writeln!(out, "now: {}{}", because(*why), more.unwrap_or_default());
    }
    if about.moments.is_empty() {
        let _ = writeln!(out, "{}", because(Left::NotSeen));
    }
    for it in &about.moments {
        let command = it
            .command
            .as_ref()
            .filter(|_| it.moment == Moment::Mistake)
            .map(|command| format!(", `{}`", one_line(command)))
            .unwrap_or_default();
        let what = match (it.shown, it.why) {
            (true, _) => "shown",
            (false, Some(why)) => because(why),
            (false, None) => "not shown",
        };
        let times = if it.times > 1 {
            format!(" ({} times)", it.times)
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "{} {}{command}: {what}{times}",
            day(it.last_at),
            at(it.moment)
        );
    }
    out
}

#[cfg(test)]
mod tests;
