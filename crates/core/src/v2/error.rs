//! What went wrong: the one line of an output that says why a command failed, and a name for the same
//! error on another day. There is no list of programs. Each line gets points for naming an error or for
//! saying what is missing, and loses them for being code, a stack trace or a summary.

use super::recall::SeenError;
use regex::Regex;
use std::sync::LazyLock;

/// Longer lines are cut.
const LINE: usize = 200;
/// A line with fewer points says nothing about an error.
const ENOUGH: i32 = 2;
/// Of a longer output only its start and its end are read.
const READ: usize = 512 * 1024;

macro_rules! pattern {
    ($name:ident, $text:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("a pattern"));
    };
}

pattern!(COLOR, r"\x1b\[[0-9;]*m");
pattern!(
    FINE,
    r"(\bok\b\s*$|\bPASS(ED)?\b|^ok\b|^=== |^\s*# |\b0 (errors?|failed|failures)\b|\bsucceeded\b)"
);
pattern!(FAILS, r"(?i)fail|error:");
pattern!(
    CODE,
    r#"^\s*(\d+\s*\||\||>\s{2,}|>\s*\d+\s*\||\^|~|throw\b|raise\b|at\s|File "|-->|#\d)"#
);
pattern!(
    SUMMARY,
    r"(?i)(could not compile|aborting due|previous error|exit (status|code)|non-zero|\*\*\*.*Error \d|to rerun|For more information|^\W*\d+ (error|problem|failed)|=====|!!!!!|A complete log|^FAIL(ED)?\b|^ERROR \S+$|Traceback|Unhandled .error. event|error generated|failed to push some refs)"
);
pattern!(
    NAMES_ONE,
    r"^(E\s+|Caused by: |Uncaught |Exception in .*?|\[)?[\w.]*(Error|Exception|Refused|Timeout)\b[^:]*: \S|\b(fatal|ERROR|error|Error)(\[\w+\]| TS\d+| \w+)?: +\S|\bpanic(ked)?\b( at|:)|^E\s+\S|\s(error|E)\s+\S.*\s\S+-\S+$"
);
pattern!(
    SAYS_WHY,
    r"(?i)(cannot|can't|could not|not found|no such|undefined|undeclared|unresolved|denied|refused|unexpected|does not|doesn't|missing|no rule|in use|timed? ?out|invalid|expected|\bgot\b.*\bwant\b|failed to|unknown|unable|not (allowed|defined|supported|recogni[sz]ed|valid|in|a)\b|conflict\b|\brejected\b|mismatch|no cached|violates)"
);
// `ledger.tar: FAILED`, and a patch that doesn't fit.
pattern!(
    NAMED_FIRST,
    r"^\S+: FAILED\b|^Hunk #\d+ FAILED|\bhunks? FAILED\b"
);
// A group of Python exceptions stands behind a frame.
pattern!(
    FRAME,
    r"^\s+(?:[|+] ?)+(\s*[\w.]*(?:Error|Exception|Timeout)\b[^:]*(?:: .*)?)$"
);
pattern!(
    PLACED,
    r"^((\./)?[\w./-]+\.\w{1,5}:\d+(:\d+)?: \S|[A-Z]+\d{2,4} \S)"
);
pattern!(PYTEST, r"^E\s+");

fn points(line: &str) -> i32 {
    if FINE.is_match(line) && !FAILS.is_match(line) {
        return 0;
    }
    let mut points = 0;
    for (pattern, worth) in [
        (&NAMES_ONE, 5),
        (&SAYS_WHY, 3),
        (&PLACED, 3),
        (&NAMED_FIRST, 5),
        (&CODE, -4),
        (&SUMMARY, -5),
    ] {
        points += i32::from(pattern.is_match(line)) * worth;
    }
    points + i32::from(line.contains("assert"))
}

/// The output without colors, one text for each line.
struct Output(Vec<String>);

impl Output {
    fn read(output: &str) -> Self {
        let both = match output.len() > READ {
            true => {
                let (mut first, mut last) = (READ / 2, output.len() - READ / 2);
                while !output.is_char_boundary(first) {
                    first -= 1;
                }
                while !output.is_char_boundary(last) {
                    last += 1;
                }
                format!("{}\n{}", &output[..first], &output[last..])
            }
            false => output.to_owned(),
        };
        // A progress bar writes over its line. What stands last is what a person sees.
        let seen = |line: &str| {
            line.rsplit('\r')
                .find(|part| !part.trim().is_empty())
                .map(str::to_owned)
        };
        let bare = |line: String| match FRAME.captures(&line) {
            Some(found) => found[1].trim().to_owned(),
            None => line.trim_end().to_owned(),
        };
        Self(
            COLOR
                .replace_all(&both, "")
                .lines()
                .map(|line| bare(seen(line).unwrap_or_default()))
                .collect(),
        )
    }

    /// The line that says why, and where it stands.
    fn why(&self) -> Option<(String, usize)> {
        let (at, points) = self
            .0
            .iter()
            .enumerate()
            .map(|(at, line)| (at, points(line)))
            // The first one of the best.
            .reduce(|best, next| if next.1 > best.1 { next } else { best })?;
        if points < ENOUGH {
            return None;
        }
        // Of a chain of causes the last one is the reason. Gradle writes each one with an arrow.
        let at = ["Caused by: ", "> "]
            .iter()
            .find(|cause| self.0[at].trim_start().starts_with(**cause))
            .and_then(|cause| {
                let is_one = |line: &String| {
                    line.trim_start().starts_with(cause) && self::points(line) >= ENOUGH
                };
                self.0.iter().rposition(is_one)
            })
            .unwrap_or(at);
        let line = self.0[at].trim();
        let mut text = PYTEST.replace(line, "").into_owned();
        // “panicked at a.rs:4:20:” says why on the next line.
        if let Some(next) = self.0.get(at + 1)
            && (text.ends_with(':') || text.ends_with("|-"))
        {
            text = format!(
                "{} {}",
                text.strip_suffix("|-").unwrap_or(&text),
                next.trim()
            );
        }
        Some((text, at))
    }

    /// The test that failed.
    fn test(&self) -> &str {
        // Go names a test that hangs on the line after.
        let hangs = self
            .0
            .iter()
            .position(|line| line.trim() == "running tests:");
        if let Some(name) = hangs.and_then(|at| self.0.get(at + 1)?.split_whitespace().next()) {
            return name;
        }
        self.0
            .iter()
            .find_map(|line| {
                TEST.captures(line).and_then(|found| {
                    found
                        .iter()
                        .skip(1)
                        .flatten()
                        .next()
                        .map(|name| name.as_str())
                })
            })
            .unwrap_or_default()
    }

    /// The line of the project's own code that the error points at. Its number changes, its text doesn't.
    fn code(&self, at: usize, read: &mut dyn FnMut(&str, usize) -> Option<String>) -> String {
        let after = at + 1..(at + 12).min(self.0.len());
        let before = (at.saturating_sub(11)..at).rev();
        for near in std::iter::once(at).chain(after).chain(before) {
            for place in PLACE.captures_iter(&self.0[near]) {
                let (file, line) = (&place[1], place[2].parse().unwrap_or(0));
                if line > 0
                    && !ELSEWHERE.is_match(file)
                    && let Some(code) = read(file, line)
                {
                    return without_places(&code);
                }
            }
        }
        String::new()
    }
}

pattern!(
    TEST,
    r"^(?:---\s)?FAIL(?:ED)?:?\s+(\S+)|^(?:test )?(\S+) \.\.\. (?:FAILED|FAIL|ERROR)|^\s*not ok \d+ - (.+)"
);
pattern!(
    PLACE,
    r#"(?:File ")?([\w./@+-]+\.\w{1,5})(?:", line |:|\()(\d+)"#
);
pattern!(
    ELSEWHERE,
    r"(node:|/usr/|/opt/|\.cargo/|site-packages|dist-packages|node_modules|java\.base|<frozen)"
);
pattern!(
    PATH,
    r"(^|[^\w.])(?:[A-Za-z]:|\.{1,2})?[/\\](?:[\w.@+-]+[/\\])*([\w.@+-]+)"
);
pattern!(
    NUMBERED,
    r"^\d+:\d+\s|([\w)]):\d+(?::\d+)?\b|\(\d+,\d+\)|\(\d+\)"
);
pattern!(COUNTED, r"(?i)\b(line|column|col|pid|port) \d+");
pattern!(
    OF_THIS_RUN,
    r"(?i)\b0x[0-9a-f]+\b|\b[0-9a-f]{8}-[0-9a-f-]{27}\b|\b\d+(\.\d+)?\s?(ms|s|kB|MB)\b|\b\d{4,}\b"
);

/// The same text in another folder, after other lines moved, in another run. Exit codes, versions and the
/// numbers of an assertion stay, because they make a difference.
pub fn without_places(text: &str) -> String {
    let text = PATH.replace_all(text, "$1$2");
    let text = NUMBERED.replace_all(&text, "$1:#");
    let text = COUNTED.replace_all(&text, "$1 #");
    let text = OF_THIS_RUN.replace_all(&text, "#");
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// What an output says about its failure. `read` gives one line of a file of this project. The output
/// itself never leaves the computer. `None` when no line says that something is wrong: `grep` without a
/// hit ends like a failure too.
pub fn seen(
    line: &str,
    output: &str,
    mut read: impl FnMut(&str, usize) -> Option<String>,
) -> Option<SeenError> {
    let output = Output::read(output);
    let (text, at) = output.why()?;
    let command = super::ran::whose(line, &text);
    // Without a certain command the error is only counted, and then its name needs one that stays the same.
    let named = command
        .clone()
        .or_else(|| super::command::commands(line).into_iter().next())
        .unwrap_or_default();
    let program = program(&named);
    let parts = [
        program.as_str(),
        &without_places(&text),
        &output.code(at, &mut read),
        &without_places(output.test()),
    ]
    .join("\n");
    let name = crate::id::sha256_hex(&[&parts])[..16].to_owned();
    Some(SeenError {
        name: Some(name),
        command,
        // The name comes from the whole line, so a long path in it makes no difference.
        line: text.chars().take(LINE).collect(),
    })
}

/// `cargo test` of `cargo test -p web`.
fn program(command: &str) -> String {
    let words: Vec<&str> = command
        .split_whitespace()
        .take(2)
        .filter(|word| !word.starts_with('-'))
        .collect();
    words.join(" ")
}

#[cfg(test)]
mod tests;
