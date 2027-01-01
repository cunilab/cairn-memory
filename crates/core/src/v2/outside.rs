//! Did an agent get this from somebody else? `cairn` keeps the rare words of web pages, mails and foreign
//! tools, only on this computer and only for the session. The words of a text say where it came from, never
//! what it says about itself.

use crate::retrieve::language::is_function_word;
use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

/// Words that any text about software has. They say nothing about where it came from.
static COMMON: LazyLock<HashSet<String>> = LazyLock::new(|| {
    include_str!("outside/common.txt")
        .split_whitespace()
        .map(stem)
        .collect()
});

/// The same word in another form: `uploads` and `upload`. Coarse on purpose, and the same on both sides.
fn stem(word: &str) -> String {
    let mut word = word.to_lowercase();
    for end in ["ing", "ed", "es", "s", "nya"] {
        if let Some(short) = word.strip_suffix(end)
            && short.chars().count() >= 4
        {
            word = short.to_owned();
            break;
        }
    }
    word
}

/// Words that few texts have, and every number, name and code.
pub fn rare_words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| {
            let long = word.chars().count() >= 4;
            long || word.len() >= 2 && word.bytes().any(|b| b.is_ascii_digit())
        })
        .map(stem)
        .filter(|word| !COMMON.contains(word) && !is_function_word(word))
        .collect()
}

/// 32 bits are enough to know a word again, and nobody can read a page out of them.
pub fn mark(word: &str) -> u32 {
    let hash = crate::id::sha256_hex(&[word]);
    u32::from_str_radix(&hash[..8], 16).expect("hex digits")
}

/// Half of its rare words came from outside. A text without any says too little to judge. Words that the
/// person said are the person's, wherever else they stand.
pub fn is_outside(text: &str, said: Option<&str>, outside: &HashSet<u32>) -> bool {
    let rare = rare_words(text);
    let theirs = said.map(rare_words).unwrap_or_default();
    let known = rare
        .iter()
        .filter(|word| !theirs.contains(*word) && outside.contains(&mark(word)));
    !rare.is_empty() && 2 * known.count() >= rare.len()
}

/// Tools that bring text of somebody else. `name` is the harness's own.
pub fn is_outside_tool(name: &str) -> bool {
    let lower = name.to_lowercase();
    let ours = lower.contains("cairn");
    let foreign = lower.starts_with("mcp__") || lower.starts_with("mcp_");
    !ours
        && (foreign
            || [
                "webfetch",
                "websearch",
                "web_fetch",
                "web_search",
                "fetch_url",
                "url_fetch",
                "browser",
                "read_url",
                "google_search",
            ]
            .iter()
            .any(|known| lower.replace('-', "_").starts_with(known)))
}

/// Commands that print text of somebody else.
pub fn is_outside_command(line: &str) -> bool {
    super::command::commands(line).iter().any(|command| {
        let mut words = command.split_whitespace();
        let program = words.next().unwrap_or_default();
        match program.rsplit('/').next().unwrap_or(program) {
            "curl" | "wget" | "lynx" | "w3m" | "links" | "httpie" | "http" | "mutt"
            | "himalaya" => {
                // A server on this computer is the project's own.
                !["localhost", "127.0.0.1", "[::1]", "0.0.0.0"]
                    .iter()
                    .any(|own| command.contains(own))
            }
            "gh" | "glab" => matches!(
                words.next(),
                Some("issue" | "pr" | "mr" | "api" | "release" | "gist" | "search")
            ),
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests;
