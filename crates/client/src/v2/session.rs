//! What a session has got so far, kept on this computer between two hooks.

use cairn_core::v2::recall::{Done, Filled, Moment, Told};
use serde::{Deserialize, Serialize};

/// A command, a file or a line that was asked about already. The oldest are forgotten.
const KEPT: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// When the agent got the opening.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened: Option<i64>,
    /// When its text was shortened. What it had before is lost to the agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// Waits for the next event that can carry text: part 2, or what came at an event that can't.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<Piece>,
    /// Commands that nothing warns of, as a hash.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub calm: Vec<String>,
    /// Files as they were when they were asked about.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Lines that are no memory, such as the name of another project. Each comes once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    /// Commands that failed, and what became of them.
    #[serde(skip_serializing_if = "super::ran::Running::is_nothing")]
    pub ran: super::ran::Running,
}

/// A text for the agent, and the report that goes out once it was printed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Piece {
    pub text: String,
    pub done: Done,
}

impl Session {
    pub fn is_new(&self) -> bool {
        *self == Self::default()
    }

    /// The agent's text was shortened, so the opening comes again, and a memory may too.
    pub fn shortened(&mut self, now: i64) {
        *self = Self {
            since: Some(now),
            calm: std::mem::take(&mut self.calm),
            ran: std::mem::take(&mut self.ran),
            ..Self::default()
        };
    }
}

/// True the first time.
pub fn first_time(list: &mut Vec<String>, entry: String) -> bool {
    if list.contains(&entry) {
        return false;
    }
    if list.len() == KEPT {
        list.remove(0);
    }
    list.push(entry);
    true
}

/// One piece for each part. What the agent never gets is never reported as shown.
pub fn pieces(moment: Moment, told: &Told, filled: Filled) -> Vec<Piece> {
    let done = |shown, left_out| Done {
        receipt: told.receipt.clone(),
        moment: Some(moment),
        shown,
        left_out,
        ..Done::default()
    };
    let Filled {
        parts,
        mut shown,
        left_out,
    } = filled;
    let mut left_out = Some(left_out);
    let mut pieces: Vec<Piece> = parts
        .into_iter()
        .map(|text| {
            let here = |code: &str| {
                text.starts_with(&format!("{code} ")) || text.contains(&format!("\n{code} "))
            };
            let (now, later) = std::mem::take(&mut shown)
                .into_iter()
                .partition(|it| here(&it.code));
            shown = later;
            let done = done(now, left_out.take().unwrap_or_default());
            Piece { text, done }
        })
        .collect();
    // Nothing to say is worth a report too: `cairn why` tells it.
    if pieces.is_empty()
        && let Some(left_out) = left_out.filter(|left| !left.is_empty())
    {
        pieces.push(Piece {
            text: String::new(),
            done: done(Vec::new(), left_out),
        });
    }
    pieces
}
