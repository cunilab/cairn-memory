//! Why Cairn didn't do something. The code is the contract with agents and the app, the text says what
//! to do next.

use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! reasons {
    ($($name:ident = $code:literal, $status:literal;)*) => {
        #[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        pub enum Why {
            $(#[serde(rename = $code)] $name,)*
        }

        impl Why {
            pub fn code(self) -> &'static str {
                match self { $(Self::$name => $code,)* }
            }

            /// The status of the HTTP answer.
            pub fn status(self) -> u16 {
                match self { $(Self::$name => $status,)* }
            }

            /// A code of `migrations/v2/`, which raises them as plain text.
            pub fn from_code(code: &str) -> Option<Self> {
                match code { $($code => Some(Self::$name),)* _ => None }
            }
        }
    };
}

reasons! {
    Validation = "validation", 400;
    TooLong = "too_long", 400;
    CheckFails = "check_fails", 400;
    CheckHasSecret = "check_has_secret", 400;
    HoldsSecret = "holds_secret", 400;
    SaidNotFound = "said_not_found", 400;
    OtherSpace = "other_space", 400;
    Forbidden = "forbidden", 403;
    NeedsPerson = "needs_person", 403;
    FromOutside = "from_outside", 403;
    OthersCanRead = "others_can_read", 403;
    ClosedProject = "closed_project", 403;
    NotFound = "not_found", 404;
    AlreadyReplaced = "already_replaced", 409;
    Conflict = "conflict", 409;
    NotHere = "not_here", 409;
    NoRoom = "no_room", 507;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub why: Why,
    /// One or two sentences for the agent.
    pub text: String,
}

impl Refusal {
    pub fn new(why: Why, text: impl Into<String>) -> Self {
        Self {
            why,
            text: text.into(),
        }
    }

    /// Also for what the person may not read, so that its existence doesn't leak.
    pub fn not_found(code: &str) -> Self {
        Self::new(Why::NotFound, format!("There is no memory {code}."))
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.why.code(), self.text)
    }
}

impl std::error::Error for Refusal {}
