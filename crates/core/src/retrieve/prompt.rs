//! Bounds and text evidence for automatic prompt recall.
use std::borrow::Cow;

pub const PROMPT_QUERY_MAX_BYTES: usize = 1024;

#[cfg(test)]
mod tests;

pub fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .filter(|word| word.chars().any(char::is_alphanumeric))
}

/// Sentences kept besides the whole prompt: the first and the last three.
const MAX_SENTENCES: usize = 4;

/// The sentences of a prompt that recall scores one by one: split at `.`, `?` or `!` followed by
/// a space or the end, and at line breaks (so `memory.rs`, `0.1.20` and URLs stay whole). Only
/// sentences of at least 4 words count. Past `MAX_SENTENCES`, the first and the last three stay:
/// a question before a long paste and a question after one.
pub fn sentences(prompt: &str) -> Vec<&str> {
    let mut kept = Vec::new();
    let mut start = 0;
    let mut chars = prompt.char_indices().peekable();
    let mut cut = |from: usize, to: usize| {
        let part = prompt[from..to].trim();
        if words(part).take(4).count() == 4 {
            if kept.len() == MAX_SENTENCES {
                kept.remove(1);
            }
            kept.push(part);
        }
    };
    while let Some((at, c)) = chars.next() {
        let end = at + c.len_utf8();
        if matches!(c, '\n' | '\r')
            || (matches!(c, '.' | '?' | '!')
                && chars.peek().is_none_or(|(_, next)| next.is_whitespace()))
        {
            cut(start, end);
            start = end;
        }
    }
    cut(start, prompt.len());
    kept
}

/// Select from the entire prompt and preserve the old server's request size and shape.
pub fn bounded_query(prompt: &str) -> Cow<'_, str> {
    if prompt.len() <= PROMPT_QUERY_MAX_BYTES {
        return Cow::Borrowed(prompt);
    }
    let parts = sentences(prompt);
    if parts.is_empty() {
        return Cow::Borrowed(&prompt[..prompt.floor_char_boundary(PROMPT_QUERY_MAX_BYTES)]);
    }
    let part_limit = (PROMPT_QUERY_MAX_BYTES + 1) / parts.len() - 1;
    Cow::Owned(
        parts
            .into_iter()
            .map(|part| &part[..part.floor_char_boundary(part_limit)])
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

pub fn should_recall(prompt: &str) -> bool {
    let prompt = prompt.trim_start();
    !prompt.starts_with('/')
        && words(prompt).take(4).count() == 4
        && words(prompt).any(|word| {
            !matches!(
                word.to_ascii_lowercase().as_str(),
                "ok" | "okay"
                    | "yes"
                    | "yep"
                    | "yeah"
                    | "continue"
                    | "go"
                    | "next"
                    | "ahead"
                    | "and"
                    | "on"
                    | "please"
                    | "sure"
                    | "right"
                    | "thanks"
                    | "do"
                    | "it"
                    | "that"
            )
        })
}

/// A short explicit cue can name a preference inside a much longer prompt.
pub fn named_preference<'a>(prompt: &'a str, title: &str, summary: &str) -> Option<&'a str> {
    let mut previous = "";
    for word in words(prompt) {
        if previous.eq_ignore_ascii_case("with")
            && word.len() <= 32
            && word.chars().count() >= 3
            && (words(title)
                .next()
                .is_some_and(|first| first.eq_ignore_ascii_case(word))
                || [title, summary].into_iter().any(|text| {
                    let mut prior: &str = "";
                    words(text).any(|candidate| {
                        let matched = prior.eq_ignore_ascii_case("with")
                            && candidate.eq_ignore_ascii_case(word);
                        prior = candidate;
                        matched
                    })
                }))
        {
            return Some(word);
        }
        previous = word;
    }
    None
}
