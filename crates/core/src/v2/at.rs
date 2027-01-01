//! Who asks and where. `cairn` says it in the header `cairn-at` of every request, and the server tells
//! the database before it reads anything.

use super::{Refusal, Why};
use serde::{Deserialize, Serialize};

/// The header that holds an `At` as JSON.
pub const HEADER: &str = "cairn-at";

/// Who speaks in a session: the person, an agent that another agent started, or a script.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    #[default]
    Person,
    Worker,
    Automation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaceKind {
    Chat,
    Mail,
    Other,
}

impl PlaceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Mail => "mail",
            Self::Other => "other",
        }
    }
}

/// Who sees the answer. A harness that can't tell says `many`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Audience {
    One,
    #[default]
    Many,
}

/// A chat, a mail thread or another place outside a project folder. What the harness leaves out counts
/// as the careful answer: somebody else speaks, and others see it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub kind: PlaceKind,
    /// A hash of the chat or the mail thread. Cairn never gets the ID itself.
    pub id: String,
    /// A hash of who wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
    /// The speaker is the owner of the account.
    #[serde(default)]
    pub owner: bool,
    #[serde(default)]
    pub audience: Audience,
}

/// Where a request comes from. Empty fields mean: not known, and for `origin` the person.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct At {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The project of the folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The default branch of the repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    /// The branch and the folder in a repository, elsewhere the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<String>,
    /// The agent, such as `codex`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "is_person")]
    pub origin: Origin,
    /// `CAIRN_ROLE`, such as `coordinator`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The session that started this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
}

fn is_person(origin: &Origin) -> bool {
    *origin == Origin::Person
}

impl At {
    /// Reads the header. A field it doesn't know is refused, because it could be one that keeps
    /// something private.
    pub fn parse(header: &str) -> Result<Self, Refusal> {
        let wrong = |text: String| Refusal::new(Why::Validation, format!("{HEADER}: {text}"));
        if !header.starts_with('{') {
            return Err(wrong("expected a JSON object".into()));
        }
        let at: Self = serde_json::from_str(header).map_err(|error| wrong(error.to_string()))?;
        let texts = [
            ("session", &at.session, 200),
            ("project", &at.project, 200),
            ("branch", &at.branch, 300),
            ("main", &at.main, 300),
            ("checkout", &at.checkout, 400),
            ("agent", &at.agent, 40),
            ("role", &at.role, 40),
            ("parent", &at.parent, 200),
        ];
        for (name, value, limit) in texts {
            let Some(value) = value else { continue };
            if value.is_empty() || value.len() > limit || value.chars().any(char::is_control) {
                return Err(wrong(format!(
                    "`{name}` must be 1 to {limit} bytes without line breaks"
                )));
            }
        }
        if let Some(place) = &at.place {
            let hash = |text: &str| {
                (16..=128).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit())
            };
            if !hash(&place.id) || !place.speaker.as_deref().is_none_or(hash) {
                return Err(wrong(
                    "send hashes of the place and the speaker, never their IDs".into(),
                ));
            }
            if at.project.is_some() {
                return Err(wrong(
                    "a request comes from a project folder or from a place".into(),
                ));
            }
        }
        Ok(at)
    }

    /// As the value of the header: one line of ASCII.
    pub fn header(&self) -> String {
        let json = serde_json::to_string(self).expect("plain fields");
        let mut line = String::with_capacity(json.len());
        for unit in json.chars() {
            if unit.is_ascii() {
                line.push(unit);
            } else {
                let mut pair = [0; 2];
                for half in unit.encode_utf16(&mut pair) {
                    line.push_str(&format!("\\u{half:04x}"));
                }
            }
        }
        line
    }

    /// The branch, when it isn't the default one. What replaces a memory there counts only there.
    pub fn side_branch(&self) -> Option<&str> {
        let (branch, main) = (self.branch.as_deref()?, self.main.as_deref()?);
        (branch != main).then_some(branch)
    }

    /// The owner of the account speaks: in a folder always, in a place only when the harness knows it.
    pub fn owner_speaks(&self) -> bool {
        self.place.as_ref().is_none_or(|place| place.owner)
    }

    /// Nobody else sees the answer.
    pub fn alone(&self) -> bool {
        self.place
            .as_ref()
            .is_none_or(|place| place.audience == Audience::One)
    }

    /// Only the owner of the account speaks and reads, so their own memories and projects may be used.
    pub fn private(&self) -> bool {
        self.owner_speaks() && self.alone()
    }
}

#[cfg(test)]
mod tests;
