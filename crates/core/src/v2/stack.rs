//! What a project uses: names and versions, read by `cairn` from its lock files. A lesson about one of them
//! reaches other projects with the same one.

use super::shelf::Shelf;
use super::{Refusal, Why};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// More than the largest lock files that were looked at.
pub const MOST: usize = 5_000;
const NAME: usize = 80;
const VERSION: usize = 40;
/// Before the name of a package that isn't public, so it never meets a public one with the same name.
pub const OWN: &str = "own/";

/// One thing that a project uses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Used {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// `thing`: a package that isn't public. Never a practice, a person or a project.
    pub shelf: Shelf,
}

/// All of it. What was there before and isn't any more is gone from the list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stack {
    pub uses: Vec<Used>,
}

/// The one name of a subject that has several. Agents and lock files write all of them.
pub fn one_name(subject: &str) -> &str {
    match subject {
        "postgres" | "pg" => "postgresql",
        "nodejs" | "node.js" => "node",
        "golang" => "go",
        "js" => "javascript",
        "ts" => "typescript",
        "k8s" => "kubernetes",
        "docker-compose" | "compose" => "docker",
        "gh-actions" | "github-action" => "github-actions",
        "tsc" => "typescript",
        other => other,
    }
}

fn fits(name: &str) -> bool {
    let mut letters = name.bytes();
    let good = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"@+._/-".contains(&b);
    name.len() <= NAME
        && letters
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'@')
        && letters.all(good)
}

/// `v1.2.3`, `=1.2.3` and `1.2.3+build` are 1.2.3.
fn plain(version: &str) -> Option<String> {
    let version = version.trim().trim_start_matches(['v', '=', '^', '~', ' ']);
    let version = version.split('+').next()?;
    (version.bytes().next()?.is_ascii_digit())
        .then(|| version.chars().take(VERSION).collect::<String>())
}

/// Collects what the files of a project say. What the project names itself wins over what only its packages
/// need, and of two the first one stays, so the files nearest to the top come first.
#[derive(Default)]
pub struct Collected(BTreeMap<String, (bool, Used)>);

impl Collected {
    /// Something that only another package needs.
    pub fn add(&mut self, name: &str, version: Option<&str>, shelf: Shelf) {
        self.take(name, version, shelf, false);
    }

    /// The project names it itself.
    pub fn named(&mut self, name: &str, version: Option<&str>, shelf: Shelf) {
        self.take(name, version, shelf, true);
    }

    fn take(&mut self, name: &str, version: Option<&str>, shelf: Shelf, itself: bool) {
        let name = name.trim().to_lowercase();
        let name = match shelf {
            Shelf::Thing => format!("{OWN}{name}"),
            _ => one_name(&name).to_owned(),
        };
        if !fits(&name) {
            return;
        }
        let version = version.and_then(plain);
        let new = Used {
            name: name.clone(),
            version,
            shelf,
        };
        let (named, one) = self.0.entry(name).or_insert_with(|| (itself, new.clone()));
        let says_more = new.version.is_some() && (one.version.is_none() || itself && !*named);
        if says_more {
            *one = new;
        }
        *named |= itself;
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn stack(self) -> Stack {
        Stack {
            uses: self.0.into_values().map(|(_, it)| it).take(MOST).collect(),
        }
    }
}

impl Stack {
    /// The client read it, and the server believes none of it.
    pub fn checked(&self) -> Result<(), Refusal> {
        let wrong = |text: String| Err(Refusal::new(Why::Validation, text));
        if self.uses.len() > MOST {
            return wrong(format!("at most {MOST} names"));
        }
        for used in &self.uses {
            let own = used.name.starts_with(OWN);
            let public = matches!(
                used.shelf,
                Shelf::Language | Shelf::Package | Shelf::Tool | Shelf::Service | Shelf::Platform
            );
            if !fits(&used.name) || own == public || !(public || used.shelf == Shelf::Thing) {
                return wrong(format!(
                    "“{}” is no name of something that a project uses",
                    used.name
                ));
            }
            if used
                .version
                .as_deref()
                .is_some_and(|it| plain(it).as_deref() != Some(it))
            {
                return wrong(format!("“{}” has a wrong version", used.name));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
