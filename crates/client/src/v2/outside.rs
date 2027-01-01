//! The words that an agent read in this session and that somebody else wrote. A file with numbers, so nobody
//! can read a page out of it. It is never sent.

use crate::Config;
use crate::hook::state;
use cairn_core::v2::outside::{is_outside, mark, rare_words};
use std::collections::HashSet;
use std::io::Write;
use std::path::PathBuf;

/// Everything that comes now counts as from outside: a tool ran, and the harness didn't say what it brought.
const ALL: u32 = u32::MAX;
/// 1 MB. A session that reads more is judged by what it read first.
const MOST: u64 = 1024 * 1024;

fn file(config: &Config, agent: &str, session: &str) -> Option<PathBuf> {
    state::beside(config, agent, session, "outside")
}

/// An agent got this text. `None`: it got one that nobody passed on.
pub(crate) fn note(config: &Config, agent: &str, session: &str, text: Option<&str>) {
    let Some(file) = file(config, agent, session) else {
        return;
    };
    if file.metadata().is_ok_and(|meta| meta.len() > MOST) {
        return;
    }
    let marks: Vec<u8> = match text {
        Some(text) => rare_words(text)
            .iter()
            .flat_map(|word| mark(word).to_le_bytes())
            .collect(),
        None => ALL.to_le_bytes().to_vec(),
    };
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    if let Ok(mut file) = state::private_open(&file, &mut options) {
        // One write, so two hooks at once don't mix.
        let _ = file.write_all(&marks);
    }
}

/// Is this answer somebody else's? `said` are the exact words of the person.
pub(crate) fn wrote(
    config: &Config,
    agent: Option<&str>,
    session: Option<&str>,
    answer: &str,
    said: Option<&str>,
) -> bool {
    let (Some(agent), Some(session)) = (agent, session) else {
        return false;
    };
    let Some(bytes) = file(config, agent, session).and_then(|file| std::fs::read(file).ok()) else {
        return false;
    };
    let marks: HashSet<u32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|four| u32::from_le_bytes(*four))
        .collect();
    marks.contains(&ALL) && said.is_none() || is_outside(answer, said, &marks)
}
