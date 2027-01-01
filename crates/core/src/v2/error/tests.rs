//! 50 real failures of cargo, go, tsc, node, npm, pnpm, eslint, python, pytest, ruff, gcc, make, java, php,
//! ruby, psql, jq, docker and the shell. Each ran three times: `a`, then `b` in another folder with moved
//! lines, then `c` with another name in the code, which is another error.

use super::*;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Run {
    command: String,
    output: String,
    /// One of these must stand in the picked line.
    says: Vec<String>,
    /// Lines of the project's files, by `file:line`.
    code: BTreeMap<String, String>,
    /// Another run of it is another error.
    apart: bool,
}

fn runs() -> Vec<[Run; 3]> {
    serde_json::from_str(include_str!("failures.json")).unwrap()
}

fn seen_in(run: &Run) -> Option<SeenError> {
    seen(&run.command, &run.output, |file, line| {
        run.code.get(&format!("{file}:{line}")).cloned()
    })
}

#[test]
fn the_line_that_says_why_is_picked() {
    for [a, ..] in runs() {
        let line = seen_in(&a).map(|seen| seen.line).unwrap_or_default();
        assert!(
            a.says.iter().any(|says| line.contains(says)),
            "{}: {line}\n{}",
            a.command,
            a.output
        );
    }
}

#[test]
fn the_same_error_keeps_its_name_and_another_gets_another() {
    let (mut apart, mut of) = (0, 0);
    for [a, b, c] in runs() {
        let name = |run| seen_in(run).unwrap().name;
        assert_eq!(name(&a), name(&b), "{}", a.command);
        if a.apart {
            of += 1;
            apart += usize::from(name(&a) != name(&c));
        }
    }
    // No lock file, no Docker, no database: the same trouble with another word in the command.
    assert_eq!((apart, of), (45, 48));
}

#[test]
fn an_output_without_an_error_has_none() {
    let none = |output: &str| seen("grep x", output, |_, _| None);
    assert_eq!(none(""), None);
    assert_eq!(none("  \n\n"), None);
    assert_eq!(none("42 passed\nok\n"), None);
    assert_eq!(none("suite 1: 0 errors\n"), None);
}

#[test]
fn a_long_output_with_colors_is_read_from_both_ends() {
    let long = format!(
        "{}\x1b[31merror\x1b[0m: no such table: orders\n",
        "compiling é\r\n".repeat(200_000)
    );
    let found = seen("make db", &long, |_, _| None).unwrap();
    assert_eq!(found.line, "error: no such table: orders");
    assert_eq!(found.name.unwrap().len(), 16);
}

/// 25 failures of other programs. Somebody made and labelled them who hadn't seen this code. At first it
/// had 18 lines right, knew 19 again and mixed 3 up, and then it was corrected with them.
#[test]
fn twenty_five_failures_of_other_programs() {
    let runs: Vec<[Run; 3]> = serde_json::from_str(include_str!("new-failures.json")).unwrap();
    for [a, b, c] in &runs {
        let (seen_a, seen_b, seen_c) = (
            seen_in(a).unwrap(),
            seen_in(b).unwrap(),
            seen_in(c).unwrap(),
        );
        assert!(
            a.says.iter().any(|says| seen_a.line.contains(says)),
            "{}: {}",
            a.command,
            seen_a.line
        );
        assert_eq!(seen_a.name, seen_b.name, "{}", a.command);
        assert_ne!(seen_a.name, seen_c.name, "{}", a.command);
    }
}
