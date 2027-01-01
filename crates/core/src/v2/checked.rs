//! What `cairn` found out about checks and branches in a checkout. Only numbers, paths and results are sent,
//! never the text of a file.

use super::reply::CheckShown;
use serde::{Deserialize, Serialize};

/// The body of `POST /checks`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Checks {
    /// The commit of this checkout, when it is on the default branch. Without it nothing counts for everyone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<CheckResult>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub moved: Vec<MovedCheck>,
    /// New answers of a side branch that is merged now, or whose check holds on the default branch.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub merged: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckResult {
    pub code: String,
    pub n: i16,
    pub holds: bool,
    /// The default branch is checked out, the file is as in its newest commit, and that commit isn't older than `held`.
    #[serde(default)]
    pub everyone: bool,
    /// The commit that `cairn` knew as the last one where the check held. When another computer was faster,
    /// this result says nothing new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<String>,
}

/// The line of a check stands in another file now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MovedCheck {
    pub code: String,
    pub n: i16,
    pub from: String,
    pub to: String,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// Something that may change once this checkout was looked at: a new answer of a side branch, work on one, or
/// a memory whose check broke.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// When it was saved.
    pub since: i64,
    /// Work of this very folder. When its branch is gone here, it is over.
    #[serde(default, skip_serializing_if = "is_false")]
    pub from_here: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckShown>,
}
