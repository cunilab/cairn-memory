//! What the server answers. Programs read this JSON, agents read it as text (`rows`).

use super::file::FileOf;
use super::memory::{Check, Space};
use super::settle::{Choice, Reason, State};
use serde::{Deserialize, Serialize};

fn is_false(value: &bool) -> bool {
    !value
}

/// A memory in a list, with no more than an agent needs to know it again.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Near {
    pub code: String,
    pub answer: String,
    pub topic: String,
    pub said_by_person: bool,
    /// Epoch seconds.
    pub at: i64,
}

/// The answer to `memory_save`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub code: String,
    pub state: Option<State>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    /// The code already held these words, and nothing new was saved.
    #[serde(skip_serializing_if = "is_false")]
    pub same: bool,
    /// The one that `replaces` named, and whether it gave way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced: Option<Replaced>,
    /// Why a lesson that was marked `general` stays in its project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept_here: Option<String>,
    /// Its files, and which of them still have to be sent.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileOf>,
    /// Your project that the words name, when they were saved for you alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about_project: Option<String>,
    /// Memories that this session has seen and that share words with it. One of them may be its reason.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rests_on: Vec<Near>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clash: Vec<Near>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub nearest: Vec<Near>,
    /// Only after a new topic: the largest near ones.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub near_topics: Vec<TopicSize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TopicSize {
    pub topic: String,
    pub memories: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Replaced {
    pub code: String,
    /// It leads to the new one now. Else a person's words stay in force, and the new one waits.
    pub now: bool,
    /// Only on this branch, until it is merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_branch: Option<String>,
}

/// The arguments of `memory_settle`, but for the code.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settle {
    pub choice: Choice,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub check: Vec<Check>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub except: Option<String>,
    #[serde(rename = "for", default, skip_serializing_if = "Option::is_none")]
    pub for_role: Option<String>,
    /// Set by `cairn`: the commit in which the checks hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_commit: Option<String>,
}

/// The answer to `memory_settle`: how the memories stand now.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Settled {
    pub memories: Vec<Stands>,
    /// It was so already.
    #[serde(default, skip_serializing_if = "is_false")]
    pub nothing_changed: bool,
    /// A person's words stay in force, so the new answer waits.
    #[serde(default, skip_serializing_if = "is_false")]
    pub waits: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_branch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stands {
    pub code: String,
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<String>,
}

/// One check and how it stood the last time.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CheckShown {
    pub n: i16,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub was_at: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_commit: Option<String>,
    /// `holds`, `broken` or `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_at: Option<i64>,
}

/// One step of its history.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The account, for a member of the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
}

/// A reason that changed. Without a code, the person may not read it.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shaken {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The code that counts now, or its state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now: Option<String>,
}

/// Everything about one memory: the answer to `memory_get`.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub code: String,
    pub answer: String,
    pub topic: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub more: String,
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    pub rule: bool,
    pub stop: bool,
    #[serde(rename = "for", default, skip_serializing_if = "Option::is_none")]
    pub for_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    /// A person stands behind it, with these words or in the app.
    pub said_by_person: bool,
    /// `person`, `work` or `outside`.
    pub heard_from: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instead_of: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proof: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckShown>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about_version: Option<String>,
    pub general: bool,
    /// Where it is: `me`, `project`, `team`, `chat` or `library`, with the name of the project or team.
    pub space: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Who saved it. Left out for a lesson of the library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_by: Option<Near>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaced: Vec<Near>,
    /// It takes the place of this one, but only on `on_branch` so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_branch: Option<String>,
    /// Others that disagree with it, and nobody has settled it yet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_pairs: Vec<Near>,
    /// Its reasons. When one of them changes, this one goes quiet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub because: Vec<Near>,
    /// What changed below it since somebody last said that it is right.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shaken: Vec<Shaken>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<Near>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exception_of: Option<Near>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<Step>,
    /// Its ID on an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileOf>,
}

impl Space {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Me => "me",
            Self::Team => "team",
            Self::Chat => "chat",
        }
    }
}
