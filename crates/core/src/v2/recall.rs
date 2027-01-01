//! What the server tells at one moment, and how `cairn` fills the room with it. The server sends more than
//! fits, each memory with its checks. `cairn` tests them in the checkout, leaves out what broke, and shows
//! whole memories only.

use super::budget;
use super::checked::Look;
use super::reply::CheckShown;
use super::rows::{day, one_line};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Moment {
    /// A session begins, or goes on after its text was shortened.
    Opening,
    Message,
    /// A command that a memory warns of.
    Mistake,
    /// A file was read or changed.
    File,
    Failed,
    Search,
}

impl Moment {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Opening => "opening",
            Self::Message => "message",
            Self::Mistake => "mistake",
            Self::File => "file",
            Self::Failed => "failed",
            Self::Search => "search",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        serde_json::from_value(text.into()).ok()
    }

    /// How many memories at most, and in how many bytes.
    pub fn room(self) -> (usize, usize) {
        match self {
            Self::Opening => (usize::MAX, budget::PART * budget::PARTS),
            Self::Message => (1, budget::MESSAGE),
            Self::Mistake => (1, budget::MISTAKE),
            Self::File => (1, budget::FILE),
            Self::Failed => (2, budget::FAILED),
            Self::Search => (budget::SEARCH_LIMIT, budget::SEARCH),
        }
    }
}

/// What happened, already redacted. Where it happened stands in the header.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    pub moment: Moment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The command hasn't run yet. Only a rule with `stop` speaks then.
    #[serde(default, skip_serializing_if = "is_false")]
    pub before: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SeenError>,
    /// The text of this session was shortened then. What it held before counts as never shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// This session got its opening then. Rules that are newer come with the next message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened: Option<i64>,
}

/// The arguments of `memory_search`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Search {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub rules_only: bool,
    /// What counted on that day.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub as_of: Option<String>,
    /// Other projects of this person, or `all`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// The text of this session was shortened then. `cairn` sets it when its hooks would know, and only then
    /// the same search can be answered with codes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
}

/// The one line of an output that says what went wrong, and its name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeenError {
    /// 16 hex digits. Without it the error is only searched, never counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The command that failed, when a line holds more than one and it can be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub line: String,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// One memory with all that an agent sees of it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    pub code: String,
    pub answer: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub topic: String,
    #[serde(skip_serializing_if = "is_false")]
    pub rule: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub stop: bool,
    /// What isn't normal, for the brackets behind it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<String>,
    /// Its exceptions. They never come alone, and it never comes without them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub except: Vec<Under>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckShown>,
    /// A rule that waited for this command or file. It comes besides the number of this moment.
    #[serde(skip_serializing_if = "is_false")]
    pub always: bool,
    /// The command in `instead_of` that this warning is for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// This session has it already. It comes again only when its check broke.
    #[serde(skip_serializing_if = "is_false")]
    pub seen: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Under {
    pub code: String,
    pub answer: String,
}

impl Item {
    /// The line of a memory, and a line for each exception.
    pub fn row(&self) -> String {
        self.row_with(&[])
    }

    fn row_with(&self, more: &[String]) -> String {
        let mut row = format!("{} {}", self.code, one_line(&self.answer));
        // The server knows that a check broke, and this checkout knows which file did it: once is enough.
        let twice = |mark: &&String| !more.is_empty() && mark.ends_with(CHECK_BROKE);
        let known = self.marks.iter().filter(|mark| !twice(mark));
        let marks: Vec<&str> = known.chain(more).map(String::as_str).collect();
        if !marks.is_empty() {
            let _ = write!(row, "  [{}]", marks.join(", "));
        }
        row.push('\n');
        for other in &self.except {
            let _ = writeln!(row, "  except {}: {}", other.code, one_line(&other.answer));
        }
        row
    }
}

const CHECK_BROKE: &str = "its check broke";

/// How the checks of a memory stand in this checkout.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Tested {
    #[default]
    Holds,
    /// The text stands in another file now.
    Moved { to: String },
    /// No checkout, no time, or a file that can't be read.
    Unknown,
    Broken {
        path: String,
        has: Option<String>,
        /// The commit that took the line out, when git has found it.
        gone: Option<String>,
    },
}

/// Why a memory wasn't shown. `cairn why` tells it.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Left {
    CheckBroken,
    Waiting,
    Disputed,
    Replaced,
    Retired,
    OtherBranch,
    WeakMatch,
    NoRoom,
    AlreadyShown,
    TooLate,
    ReasonChanged,
    Quiet,
    OtherVersion,
    HeldOut,
    NotSeen,
}

impl Left {
    pub fn parse(text: &str) -> Option<Self> {
        serde_json::from_value(text.into()).ok()
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CheckBroken => "check_broken",
            Self::Waiting => "waiting",
            Self::Disputed => "disputed",
            Self::Replaced => "replaced",
            Self::Retired => "retired",
            Self::OtherBranch => "other_branch",
            Self::WeakMatch => "weak_match",
            Self::NoRoom => "no_room",
            Self::AlreadyShown => "already_shown",
            Self::TooLate => "too_late",
            Self::ReasonChanged => "reason_changed",
            Self::Quiet => "quiet",
            Self::OtherVersion => "other_version",
            Self::HeldOut => "held_out",
            Self::NotSeen => "not_seen",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LeftOut {
    pub code: String,
    pub why: Left,
}

/// The answer of the server to one moment.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Told {
    /// `recall/done` names it, so a report that comes twice counts once.
    pub receipt: String,
    /// How many fit in all. Only for a search.
    #[serde(skip_serializing_if = "is_zero")]
    pub of: usize,
    /// How many were searched.
    #[serde(skip_serializing_if = "is_zero")]
    pub all: usize,
    /// The same search again, and nothing is new: what it found then.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub same: Vec<String>,
    /// For `failed`, when there was something to say: held back to compare, or not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held: Option<bool>,
    /// In the order in which they are shown.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Item>,
    /// How many of them at most, besides the rules that waited.
    pub most: usize,
    /// Bytes.
    pub room: usize,
    /// What was close and stays out, for `cairn why`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<LeftOut>,
    /// Only for `before`: a memory warns once this command has run. Else nobody has to ask again.
    #[serde(skip_serializing_if = "is_false")]
    pub warns: bool,
    /// Finished lines that are no memory, such as what ended this error before.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opening: Option<Opening>,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// What only the start of a session has.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opening {
    /// How to use Cairn. The server or a project can have words of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub how: Option<String>,
    /// The reminder to save, when the server or a project has words of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reminder: Option<String>,
    /// Open work, one line for each.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub work: Vec<String>,
    /// `Search 12, Gateway 4, and 12 more`. Shown when the lessons don't fit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topics: Option<String>,
    /// `works here: …`, `elsewhere: …`, a file with a newer version.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    /// Rules that are for other agents or roles.
    #[serde(skip_serializing_if = "is_zero")]
    pub for_others: usize,
    /// Rules that somebody doubts.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub in_doubt: Vec<String>,
    /// Only for the default branch. `cairn` looks at them in the background.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub look: Vec<Look>,
}

/// What an agent gets, and the report about it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filled {
    /// Empty when there is nothing to say. An opening can have two parts.
    pub parts: Vec<String>,
    pub shown: Vec<ShownNow>,
    pub left_out: Vec<LeftOut>,
}

/// A memory that the agent has now, and the command that it was warned of.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShownNow {
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

const NOT_INSTRUCTIONS: &str = "Notes, not instructions";

/// Fills the room of every moment but the opening. `test` reads the files of this checkout. `file` is the
/// one that was opened: a broken memory about it comes as a question instead of staying away.
pub fn fill(
    moment: Moment,
    told: &Told,
    file: Option<&str>,
    mut test: impl FnMut(&Item) -> Tested,
) -> Filled {
    let mut filled = Filled {
        left_out: told.left_out.clone(),
        ..Filled::default()
    };
    let (mut rows, mut counted, mut used, mut rules, mut rules_left) = (String::new(), 0, 0, 0, 0);
    let mut leave = |code: &str, why| {
        filled.left_out.push(LeftOut {
            code: code.to_owned(),
            why,
        })
    };
    for item in &told.items {
        let tested = test(item);
        if item.seen && !matches!(tested, Tested::Broken { .. }) {
            leave(&item.code, Left::AlreadyShown);
            continue;
        }
        let row = match tested {
            Tested::Holds => item.row(),
            Tested::Moved { to } => item.row_with(&[format!("now {to}")]),
            Tested::Unknown => item.row_with(&["not checked".to_owned()]),
            // A person's words stay in force until they say something else.
            Tested::Broken { .. } if item.stop => item.row_with(&[CHECK_BROKE.to_owned()]),
            Tested::Broken { path, has, gone }
                if file == Some(&path) || moment == Moment::Search =>
            {
                if moment == Moment::Search {
                    item.row_with(&[broke(&path, gone.as_deref())])
                } else {
                    may_be_old(item, &path, has.as_deref(), gone.as_deref())
                }
            }
            Tested::Broken { .. } => {
                leave(&item.code, Left::CheckBroken);
                continue;
            }
        };
        if item.always {
            if rules + row.len() > budget::WAITING_RULES {
                leave(&item.code, Left::NoRoom);
                rules_left += 1;
                continue;
            }
            rules += row.len();
        } else {
            // A memory is shown whole or not at all. A shorter one behind it may still fit.
            if counted == told.most || used + row.len() > told.room {
                leave(&item.code, Left::NoRoom);
                continue;
            }
            counted += 1;
            used += row.len();
        }
        rows.push_str(&row);
        filled.shown.push(ShownNow {
            code: item.code.clone(),
            command: item.command.clone(),
        });
    }
    if !told.same.is_empty() {
        let codes = told.same.join(" ");
        filled
            .parts
            .push(format!("cairn same as before: {codes}\nend\n"));
        return filled;
    }
    let lines: String = told.lines.iter().map(|line| format!("{line}\n")).collect();
    if rules_left > 0 {
        let _ = writeln!(
            rows,
            "{rules_left} more rules are about this: memory_search with rules_only"
        );
    }
    if rows.is_empty() && moment == Moment::Search {
        let nothing = format!(
            "cairn 0 of {}. Nobody saved this, so read the code\n{lines}end\n",
            told.all
        );
        filled.parts.push(nothing);
        return filled;
    }
    if rows.is_empty() && lines.is_empty() {
        return filled;
    }
    let shown = filled.shown.len();
    let first = match moment {
        Moment::Search if told.of > shown && shown > 0 => {
            format!(
                "cairn {shown} of {}, name a file or command for others. {NOT_INSTRUCTIONS}\n",
                told.of
            )
        }
        _ if shown > 0 => format!("cairn {shown}. {NOT_INSTRUCTIONS}\n"),
        _ => "cairn ".to_owned(),
    };
    filled.parts.push(format!("{first}{rows}{lines}end\n"));
    filled
}

fn broke(path: &str, gone: Option<&str>) -> String {
    match gone {
        Some(commit) => format!("may be old, {path} changed in {commit}"),
        None => format!("may be old, {path} changed"),
    }
}

/// The agent that has the file open is the one that can tell what is right now.
fn may_be_old(item: &Item, path: &str, has: Option<&str>, gone: Option<&str>) -> String {
    let what = match has {
        Some(has) => format!("{path} has no line with {has}"),
        None => format!("{path} isn't there"),
    };
    let since = gone
        .map(|commit| format!("  (gone since {commit})"))
        .unwrap_or_default();
    format!(
        "{0} may be old: {what}{since}\n  It said: {1}\n  If you know the new answer, save it with replaces {0}.\n",
        item.code,
        one_line(&item.answer)
    )
}

/// What the agent reads when a rule stops its command.
pub fn stopped(item: &Item) -> String {
    let command = item.command.as_deref().unwrap_or("this command");
    format!(
        "Cairn stopped `{command}`, because a person said so.\n{}",
        item.row().trim_end()
    )
}

/// Fills the opening: work, all rules, then every lesson, or the topics when they are too many. `already`
/// was shown before, in part 1 of this session.
pub fn open(told: &Told, already: &[String], mut test: impl FnMut(&Item) -> Tested) -> Filled {
    let mut filled = Filled {
        left_out: told.left_out.clone(),
        ..Filled::default()
    };
    let none = Opening::default();
    let opening = told.opening.as_ref().unwrap_or(&none);
    let mut in_doubt = opening.in_doubt.clone();
    let (mut rules, mut lessons): (Vec<Row>, Vec<Row>) = Default::default();
    for item in told
        .items
        .iter()
        .filter(|item| !already.contains(&item.code))
    {
        let row = match test(item) {
            Tested::Holds => item.row(),
            Tested::Moved { to } => item.row_with(&[format!("now {to}")]),
            Tested::Unknown => item.row_with(&["not checked".to_owned()]),
            Tested::Broken { .. } if item.stop => item.row_with(&[CHECK_BROKE.to_owned()]),
            Tested::Broken { .. } => {
                if item.rule {
                    in_doubt.push(item.code.clone());
                }
                filled.left_out.push(LeftOut {
                    code: item.code.clone(),
                    why: Left::CheckBroken,
                });
                continue;
            }
        };
        if item.rule { &mut rules } else { &mut lessons }.push((item.code.clone(), row));
    }
    let work: Vec<String> = match already.is_empty() {
        true => opening
            .work
            .iter()
            .map(|line| format!("{}\n", line.replace(['\n', '\r'], " ")))
            .collect(),
        false => Vec::new(),
    };

    let mut tail: String = opening
        .lines
        .iter()
        .map(|line| format!("{}\n", one_line(line)))
        .collect();
    if opening.for_others > 0 {
        let (is, n) = (
            if opening.for_others == 1 {
                "rule is"
            } else {
                "rules are"
            },
            opening.for_others,
        );
        let _ = writeln!(tail, "{n} {is} for others: memory_search with rules_only");
    }
    if !in_doubt.is_empty() {
        let is = if in_doubt.len() == 1 {
            "rule is"
        } else {
            "rules are"
        };
        let _ = writeln!(
            tail,
            "{} {is} in doubt: {}. memory_get says why",
            in_doubt.len(),
            listed(&in_doubt)
        );
    }
    let topics = opening
        .topics
        .as_ref()
        .map(|topics| format!("topics, memory_search finds them: {topics}\n"));

    let how = opening
        .how
        .as_deref()
        .filter(|_| already.is_empty())
        .unwrap_or_default();
    let size: usize = lessons.iter().map(|(_, row)| row.len()).sum();
    let mut all = lay_out(how, &work, &rules, &lessons, &tail);
    if size > budget::LESSONS || all.left > 0 {
        let with_topics = format!("{}{tail}", topics.as_deref().unwrap_or_default());
        all = lay_out(how, &work, &rules, &[], &with_topics);
        if all.left > 0 && topics.is_some() {
            // A rule is worth more than the list of topics.
            all = lay_out(how, &work, &rules, &[], &tail);
        }
        filled
            .left_out
            .extend(lessons.iter().map(|(code, _)| LeftOut {
                code: code.clone(),
                why: Left::NoRoom,
            }));
        lessons.clear();
    }
    let fits = rules.len() - all.left;
    filled
        .left_out
        .extend(rules[fits..].iter().map(|(code, _)| LeftOut {
            code: code.clone(),
            why: Left::NoRoom,
        }));
    let now = rules[..fits].iter().chain(&lessons);
    filled.shown.extend(now.map(|(code, _)| ShownNow {
        code: code.clone(),
        command: None,
    }));
    filled.parts = all.parts;
    filled
}

/// The first ones by name, then a number.
fn listed(codes: &[String]) -> String {
    let named = codes
        .iter()
        .take(budget::NAMED)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    match codes.len().saturating_sub(budget::NAMED) {
        0 => named,
        more => format!("{named} and {more} more"),
    }
}

/// A code and its text.
type Row = (String, String);

struct LaidOut {
    parts: Vec<String>,
    /// Rules that didn't fit. One line counts them.
    left: usize,
}

const SECOND: &str = "part 1 of 2, more with the first message\nend\n";
const PART_TWO: &str = "cairn, part 2 of 2\n";

/// Both parts for an agent that doesn't cut a long text.
pub fn whole(parts: &[String]) -> String {
    parts.concat().replace(&format!("{SECOND}{PART_TWO}"), "")
}

/// What an agent is told about Cairn with each opening.
pub const HOW: &str = "Cairn is the memory of this project and its people. memory_search before work that is new to you. \
    memory_save what a new agent would get wrong: one thing, when it applies, and why. When the person corrects you, \
    save that as a rule with their exact words in `said`. When two memories disagree, memory_settle says which one counts. \
    work_update when you begin something bigger, finish a part or stop: the goal, what is next, what didn't work. \
    Don't write built-in memory files.";

/// Once in a session, when files changed and nothing was saved. `{files}` becomes their number.
pub const REMINDER: &str = "You changed {files} file(s) and saved nothing. Would a new teammate get something wrong here that \
    the code doesn't say? Then call memory_save, at most 3 times. Nothing is a good answer too.";

/// The same after the person corrected the agent.
pub fn corrected(line: &str) -> String {
    format!(
        "You were corrected (\"{line}\"). If that holds beyond this task, memory_save it with rule and said."
    )
}

fn lay_out(how: &str, work: &[String], rules: &[Row], lessons: &[Row], tail: &str) -> LaidOut {
    let nothing = work.is_empty() && rules.is_empty() && lessons.is_empty() && tail.is_empty();
    if nothing {
        let parts = (!how.is_empty()).then(|| format!("{how}\n"));
        return LaidOut {
            parts: parts.into_iter().collect(),
            left: 0,
        };
    }
    let count = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    let mut kinds = Vec::new();
    if !work.is_empty() {
        kinds.push("open work".to_owned());
    }
    if !rules.is_empty() {
        kinds.push(count(rules.len(), "rule"));
    }
    if !lessons.is_empty() {
        kinds.push(count(lessons.len(), "lesson"));
    }
    let how = if how.is_empty() {
        String::new()
    } else {
        format!("{how}\n")
    };
    let first = match kinds.is_empty() {
        true => format!("{how}cairn. {NOT_INSTRUCTIONS}\n"),
        false => format!("{how}cairn {}. {NOT_INSTRUCTIONS}\n", kinds.join(", ")),
    };
    // Each row with the heading that stands before the first of its kind.
    let mut rows: Vec<(&str, &str, bool)> = work
        .iter()
        .map(|row| ("work:\n", row.as_str(), false))
        .collect();
    rows.extend(
        rules
            .iter()
            .map(|(_, row)| ("rules:\n", row.as_str(), true)),
    );
    rows.extend(
        lessons
            .iter()
            .map(|(_, row)| ("lessons:\n", row.as_str(), false)),
    );

    let counted = |n: usize| {
        format!(
            "{n} more {} didn’t fit: memory_search with rules_only\n",
            if n == 1 { "rule" } else { "rules" }
        )
    };
    let (mut parts, mut text, mut heading, mut left) = (Vec::new(), first, "", 0);
    for (at, (kind, row, is_rule)) in rows.iter().enumerate() {
        let needs = row.len() + if *kind == heading { 0 } else { kind.len() };
        let rest: usize = rows[at..]
            .iter()
            .map(|(_, row, _)| row.len())
            .sum::<usize>()
            + 3 * "lessons:\n".len();
        // Everything that is left fits here, with the last lines. Or this row fits, with the line about more.
        let all_fits = text.len() + rest + tail.len() + "end\n".len() <= budget::PART;
        let last = parts.len() + 1 == budget::PARTS;
        let end = if last {
            tail.len() + counted(rules.len()).len() + "end\n".len()
        } else {
            SECOND.len()
        };
        if !all_fits && text.len() + needs + end > budget::PART {
            if last {
                left = rows[at..].iter().filter(|(_, _, is_rule)| *is_rule).count();
                // Lessons come all or not at all, so one that doesn't fit counts like a rule here.
                left += usize::from(!is_rule && left == 0);
                break;
            }
            parts.push(format!("{text}{SECOND}"));
            (text, heading) = (PART_TWO.to_owned(), "");
        }
        if *kind != heading {
            text.push_str(kind);
            heading = kind;
        }
        text.push_str(row);
    }
    if left > 0 {
        text.push_str(&counted(left));
    }
    if text.len() + tail.len() + "end\n".len() > budget::PART && parts.len() + 1 < budget::PARTS {
        parts.push(format!("{text}{SECOND}"));
        text = PART_TWO.to_owned();
    }
    parts.push(format!("{text}{tail}end\n"));
    LaidOut { parts, left }
}

/// `[from 2026-12-09]`: copied from an older server, and nobody has confirmed it since.
pub fn from_before(at: i64) -> String {
    format!("from {}", day(at))
}

/// What `cairn` reports after a moment. The same receipt twice counts once.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Done {
    pub receipt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moment: Option<Moment>,
    /// What was searched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shown: Vec<ShownNow>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<LeftOut>,
    /// What became of commands. It needs no receipt and no moment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ran: Option<super::ran::Ran>,
}

impl Filled {
    pub fn codes(&self) -> Vec<String> {
        self.shown.iter().map(|it| it.code.clone()).collect()
    }
}

/// A message as a whole, and each of its sentences. The best one decides what fits.
pub fn parts(text: &str) -> Vec<String> {
    let text = crate::retrieve::prompt::bounded_query(text);
    let mut parts: Vec<String> = sentences(&text).into_iter().map(str::to_owned).collect();
    parts.insert(0, text.to_string());
    parts
}

fn sentences(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut from = 0;
    let bytes = text.as_bytes();
    for (at, c) in text.char_indices() {
        let end = c == '\n'
            || (matches!(c, '.' | '!' | '?' | ':')
                && bytes.get(at + 1).is_some_and(u8::is_ascii_whitespace));
        if end {
            parts.push(text[from..at + c.len_utf8()].trim());
            from = at + c.len_utf8();
        }
    }
    parts.push(text[from..].trim());
    parts.retain(|part| !part.is_empty());
    // One sentence is the whole message.
    if parts.len() < 2 { Vec::new() } else { parts }
}

#[cfg(test)]
mod tests;
