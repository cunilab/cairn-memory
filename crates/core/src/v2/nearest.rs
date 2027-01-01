//! Which older memories lie nearest to a new one. There is no limit: the agent gets the three with the most
//! points and says if one of them clashes. The numbers come from the tests in `bench/v0.2.0/clashes.py`.

use regex::Regex;
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// How many a save lists.
pub const LISTED: usize = 3;

const SAME_TOPIC: f64 = 0.5;
const SHARED_NAME: f64 = 0.25;
const NEGATION: f64 = 0.15;
/// What one standard deviation of nearness adds, when there is a search model.
const MEANING: f64 = 0.3;

/// A word that only one memory has counts 1, whether there are 70 memories or 1,000.
pub fn rarity(memories: usize, with_the_word: usize) -> f64 {
    let all = memories.max(1) as f64;
    (1.0 + all / with_the_word.max(1) as f64).ln() / (1.0 + all).ln()
}

/// One older memory against the new one.
#[derive(Clone, Debug, Default)]
pub struct Shared {
    /// The rarity of each word that both hold.
    pub words: Vec<f64>,
    pub same_topic: bool,
    /// Files, commands and names that both hold.
    pub names: usize,
    /// One of them says not, never or only, and the other doesn't.
    pub negation: bool,
    /// How far its meaning stands out among all memories, in standard deviations.
    pub meaning: Option<f64>,
}

impl Shared {
    /// None when they share nothing. Such a memory isn't listed.
    pub fn points(&self) -> Option<f64> {
        let meaning = self.meaning.unwrap_or_default().max(0.0);
        if self.words.is_empty() && !self.same_topic && self.names == 0 && meaning == 0.0 {
            return None;
        }
        let mut words = self.words.clone();
        words.sort_by(|a, b| b.total_cmp(a));
        let word = |n: usize| words.get(n).copied().unwrap_or_default();
        Some(
            word(0)
                + (word(1) + word(2)) / 2.0
                + if self.same_topic { SAME_TOPIC } else { 0.0 }
                + SHARED_NAME * self.names.min(2) as f64
                + if self.negation { NEGATION } else { 0.0 }
                + MEANING * meaning,
        )
    }
}

/// Files, commands in backticks, and names such as `DATABASE_URL` or `SaveInput`, in lower case.
pub fn names(text: &str) -> BTreeSet<String> {
    static NAME: OnceLock<Regex> = OnceLock::new();
    let name = NAME.get_or_init(|| {
        Regex::new(r"`[^`]+`|[\w-]*[/_.][\w/._-]*\w|\b[A-Z][a-z]*[A-Z]\w*|\b[A-Z]{2,}\w*")
            .expect("name pattern")
    });
    name.find_iter(text)
        .map(|found| found.as_str().trim_matches('`').to_lowercase())
        .filter(|name| {
            !name
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.' || c == ',')
        })
        .collect()
}

/// These words turn an answer around, so they are never left out when two are compared.
pub fn is_negated(text: &str) -> bool {
    text.to_lowercase()
        .split(|c: char| !c.is_alphabetic() && c != '\'')
        .any(|word| {
            matches!(
                word,
                "not"
                    | "never"
                    | "only"
                    | "no"
                    | "without"
                    | "longer"
                    | "any"
                    | "don't"
                    | "doesn't"
                    | "isn't"
                    | "can't"
                    | "tidak"
                    | "jangan"
                    | "bukan"
                    | "hanya"
                    | "tanpa"
                    | "lagi"
            )
        })
}

/// What a check looks at: the file and the text before the first `=` or `:`. Two memories that check the same
/// key clash, whatever value each one wants.
pub fn checked_key(path: &str, has: Option<&str>) -> Option<(String, String)> {
    let has = has?;
    let end = has.find(['=', ':'])?;
    let key = has[..end].trim().trim_matches(['"', '\'']).to_lowercase();
    (!key.is_empty()).then(|| (path.to_lowercase(), key))
}

#[cfg(test)]
mod tests;
