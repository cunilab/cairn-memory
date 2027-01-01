//! Who may change the state of a memory. Cairn never decides that two memories mean the same: an agent or
//! a person says it, and these rules say what their word may do. See “Who may change a state” and
//! “Who wins” in the docs.

use super::{Refusal, Why};
use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Current,
    Waiting,
    Disputed,
    Replaced,
    Retired,
}

/// Why a memory isn't current.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, rename = "StateReason"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Unsure,
    Automated,
    NeedsPerson,
    Check,
    Wrong,
    Forgotten,
    Until,
    Moved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Replaces,
    Same,
    Both,
    Unsure,
    Right,
    Wrong,
    Forget,
    Restore,
}

macro_rules! words {
    ($type:ty: $($name:ident = $word:literal),*) => {
        impl $type {
            /// As the database holds it.
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$name => $word),* }
            }

            pub fn parse(word: &str) -> Option<Self> {
                match word { $($word => Some(Self::$name),)* _ => None }
            }
        }
    };
}
words!(State: Current = "current", Waiting = "waiting", Disputed = "disputed", Replaced = "replaced", Retired = "retired");
words!(Reason: Unsure = "unsure", Automated = "automated", NeedsPerson = "needs_person", Check = "check", Wrong = "wrong",
    Forgotten = "forgotten", Until = "until", Moved = "moved");
words!(Choice: Replaces = "replaces", Same = "same", Both = "both", Unsure = "unsure", Right = "right", Wrong = "wrong",
    Forget = "forget", Restore = "restore");

impl Choice {
    /// It is about two memories.
    pub fn is_about_two(self) -> bool {
        matches!(
            self,
            Self::Replaces | Self::Same | Self::Both | Self::Unsure
        )
    }
}

/// Whose word it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Voice {
    /// The person, in the app.
    App,
    /// An agent, with words of the person that Cairn found in this session.
    Said,
    /// An agent or its worker, and whatever is typed in a terminal.
    Agent,
    /// A script or CI.
    Script,
}

impl Voice {
    fn is_person(self) -> bool {
        matches!(self, Self::App | Self::Said)
    }
}

/// How the checks of a memory stood the last time. All of them must hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checked {
    Never,
    Holds,
    Broken,
}

/// What the rules need to know of one memory.
#[derive(Clone, Debug)]
pub struct Known {
    pub code: String,
    pub state: State,
    pub reason: Option<Reason>,
    pub replaced_by: Option<String>,
    pub rule: bool,
    pub stop: bool,
    /// It stands on the words of a person.
    pub by_person: bool,
    pub outside: bool,
    pub space: String,
    /// How many read it: 1 for me or a chat, 2 project, 3 team, 4 library.
    pub width: i32,
    pub checked: Checked,
    /// When it began to count, in microseconds.
    pub since: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Nothing,
    To(State, Option<Reason>),
}

fn script() -> Refusal {
    Refusal::new(
        Why::Forbidden,
        "A script can't settle anything. What it saves waits until an agent confirms it.",
    )
}

fn needs_person(text: &str) -> Refusal {
    Refusal::new(Why::NeedsPerson, text)
}

fn already_replaced(memory: &Known) -> Refusal {
    Refusal::new(
        Why::AlreadyReplaced,
        match &memory.replaced_by {
            Some(now) => format!("{} was replaced. Now {now} counts.", memory.code),
            None => format!("{} was replaced.", memory.code),
        },
    )
}

/// `right`, `wrong`, `forget` and `restore`.
pub fn one(choice: Choice, memory: &Known, voice: Voice) -> Result<Change, Refusal> {
    if voice == Voice::Script {
        return Err(script());
    }
    let to = |state, reason| Ok(Change::To(state, reason));
    match (choice, memory.state) {
        (_, State::Replaced) => Err(already_replaced(memory)),
        (Choice::Right, State::Current)
        | (Choice::Wrong, State::Disputed)
        | (Choice::Forget, State::Retired)
        | (Choice::Restore, State::Current) => Ok(Change::Nothing),
        (Choice::Right, State::Waiting)
            if memory.reason == Some(Reason::NeedsPerson) && !voice.is_person() =>
        {
            Err(needs_person(
                "A person's words stand against it. Only newer words of a person, or a check that holds while the old one broke, change that.",
            ))
        }
        (Choice::Right, State::Waiting | State::Disputed) => to(State::Current, None),
        (Choice::Right, State::Retired) => Err(needs_person(
            "It was forgotten or has ended. `restore` brings it back, with the person's words in `said`.",
        )),
        (Choice::Wrong, State::Current | State::Waiting) => {
            if memory.by_person && !voice.is_person() {
                return Err(needs_person(
                    "A person said it, so it stays. With proof, save the new answer with a `check`.",
                ));
            }
            to(State::Disputed, Some(Reason::Wrong))
        }
        (Choice::Forget | Choice::Restore, _) if !voice.is_person() => Err(needs_person(
            "Only a person forgets or restores. Put their exact words into `said`.",
        )),
        (Choice::Forget, _) => to(State::Retired, Some(Reason::Forgotten)),
        (Choice::Restore, _) => to(State::Current, None),
        (Choice::Wrong, State::Retired) => Ok(Change::Nothing),
        (Choice::Replaces | Choice::Same | Choice::Both | Choice::Unsure, _) => Err(Refusal::new(
            Why::Validation,
            "This choice is about two memories. Name the other one in `other`.",
        )),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Replace {
    /// It is so already.
    Nothing,
    /// The new one counts, and the old one leads to it.
    Now,
    /// The person's words stay in force, and the new one waits.
    Waits,
}

/// May `new` take the place of `old`?
pub fn replace(new: &Known, old: &Known, voice: Voice) -> Result<Replace, Refusal> {
    if voice == Voice::Script {
        return Err(script());
    }
    if old.state == State::Replaced && old.replaced_by.as_deref() == Some(&new.code) {
        return Ok(Replace::Nothing);
    }
    for memory in [new, old] {
        if memory.state == State::Replaced {
            return Err(already_replaced(memory));
        }
    }
    if new.state == State::Retired {
        return Err(Refusal::new(
            Why::Conflict,
            format!(
                "{} was forgotten, so it can't take the place of another one.",
                new.code
            ),
        ));
    }
    if new.space != old.space {
        return Err(Refusal::new(
            Why::OtherSpace,
            "The two are in different spaces, so one can't replace the other. Save it as its own answer, or choose `both`.",
        ));
    }
    if new.outside && old.by_person {
        return Err(Refusal::new(
            Why::FromOutside,
            "Text from outside can't replace a person's words.",
        ));
    }
    if !old.by_person || voice.is_person() {
        return Ok(Replace::Now);
    }
    if new.by_person {
        return if new.since >= old.since {
            Ok(Replace::Now)
        } else {
            Err(needs_person(
                "Two people's words disagree, and the later one counts.",
            ))
        };
    }
    let proven = old.checked == Checked::Broken && new.checked == Checked::Holds;
    Ok(if proven && !old.stop {
        Replace::Now
    } else {
        Replace::Waits
    })
}

/// Both say the same. Which one stays? The other one leads to it.
pub fn same<'a>(
    new: &'a Known,
    old: &'a Known,
    voice: Voice,
) -> Result<Option<(&'a Known, &'a Known)>, Refusal> {
    if voice == Voice::Script {
        return Err(script());
    }
    for (one, other) in [(new, old), (old, new)] {
        if one.state == State::Replaced {
            return if one.replaced_by.as_deref() == Some(&other.code) {
                Ok(None)
            } else {
                Err(already_replaced(one))
            };
        }
    }
    let weight = |m: &Known| (m.by_person, m.rule, m.checked == Checked::Holds, !m.outside);
    let (stays, leads) = if new.width != old.width {
        if new.width > old.width {
            (new, old)
        } else {
            (old, new)
        }
    } else if weight(new) > weight(old) {
        (new, old)
    } else {
        (old, new)
    };
    if stays.space != leads.space
        && (stays.width == leads.width || weight(leads).0 && !weight(stays).0)
    {
        return Err(Refusal::new(
            Why::OtherSpace,
            "The two are in different spaces, and neither holds all of the other. Choose `both`.",
        ));
    }
    if stays.state == State::Retired {
        return Err(Refusal::new(
            Why::Conflict,
            format!("{} was forgotten, so nothing can lead to it.", stays.code),
        ));
    }
    Ok(Some((stays, leads)))
}

#[cfg(test)]
mod tests;
