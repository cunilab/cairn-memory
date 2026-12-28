use super::super::{distill, legacy_handoff};
use crate::capture::{CaptureKind, Observation, WorkContext};
use crate::memory::validate::FIELDS_MAX_BYTES;
use crate::memory::{Kind, SaveInput};
use crate::process::{NewMemory, Origin, prepare_save};
use serde_json::{Value, json};

fn ob(kind: CaptureKind, content: &str, ok: Option<bool>, file: Option<&str>) -> Observation {
    let command =
        (kind == CaptureKind::Command).then(|| content.lines().next().unwrap_or("").to_owned());
    Observation {
        event_id: "e".into(),
        session_id: "s".into(),
        content: content.into(),
        role: kind.role().into(),
        source: kind.as_str().into(),
        kind,
        ok,
        content_hash: String::new(),
        context: WorkContext {
            files: file.map(str::to_owned).into_iter().collect(),
            commands: command.into_iter().collect(),
            branch: Some("feat/x".into()),
            ..WorkContext::default()
        },
        captured_at: 1_790_000_000,
        expires_at: 0,
    }
}

fn says(text: &str) -> Observation {
    ob(CaptureKind::Assistant, text, None, None)
}

fn edit(file: &str) -> Observation {
    ob(CaptureKind::Edit, "Edit", None, Some(file))
}

fn saved(input: &SaveInput) -> NewMemory {
    let new = prepare_save(
        input.clone(),
        &WorkContext::default(),
        false,
        Origin::System,
        0,
    )
    .unwrap_or_else(|error| panic!("{}: {error}", input.title));
    assert!(new.fields.to_json().to_string().len() <= FIELDS_MAX_BYTES);
    new
}

fn list(new: &NewMemory, key: &str) -> Vec<String> {
    new.fields.to_json()[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// `count` lines `<label>: item NN xxx…`, each 300 characters.
fn lines(label: &str, count: usize) -> Vec<String> {
    (0..count)
        .map(|i| {
            let head = format!("{label}: item {i:02} ");
            let fill = "x".repeat(300 - head.len());
            format!("{head}{fill}")
        })
        .collect()
}

fn path(i: usize) -> String {
    format!("src/module{i:02}/{}.rs", "p".repeat(60))
}

#[test]
fn a_long_session_handoff_fits_and_keeps_the_most_useful_of_every_list() {
    let next = lines("Next", 20);
    let open = lines("Open", 5);
    let dead = lines("Dead end", 20);
    let mut observations: Vec<Observation> = (0..20).map(|i| edit(&path(i))).collect();
    observations.push(ob(
        CaptureKind::Command,
        "cargo test\nexit 101: one test fails",
        Some(false),
        None,
    ));
    observations.push(says(
        &[next.clone(), open.clone(), dead.clone()]
            .concat()
            .join("\n"),
    ));

    let handoff = distill(&observations).handoff.expect("handoff");
    let new = saved(&handoff);
    assert!(
        handoff.summary.contains("6 open items"),
        "{}",
        handoff.summary
    );
    assert!(
        handoff.summary.contains("20 project files"),
        "the counts stay real: {}",
        handoff.summary
    );
    let kept_next = list(&new, "next_steps");
    let kept_dead = list(&new, "dead_ends");
    let kept_open = list(&new, "open_questions");
    let kept_files = list(&new, "files");
    assert!(
        !kept_next.is_empty() && kept_next.len() < 20,
        "{kept_next:?}"
    );
    assert_eq!(
        kept_next,
        next[..kept_next.len()],
        "whole entries, in order"
    );
    assert!(!kept_dead.is_empty() && kept_dead.len() < 20);
    assert_eq!(kept_dead, dead[..kept_dead.len()]);
    assert_eq!(
        kept_open[0], "`cargo test` still failing: one test fails",
        "what still fails comes first"
    );
    assert_eq!(kept_files[0], path(19), "the last edited file comes first");

    // The input that decides whether an older handoff is the same one fits too.
    saved(&legacy_handoff(&observations).expect("identity"));
}

#[test]
fn prompt_next_steps_keep_the_first_and_then_the_newest() {
    let next = lines("todo", 20);
    let prompt = ob(CaptureKind::Prompt, &next.join("\n"), None, None);
    let mut observations: Vec<Observation> = (0..20).map(|i| edit(&path(i))).collect();
    observations.push(prompt);
    let new = saved(&distill(&observations).handoff.expect("handoff"));
    let kept = list(&new, "next_steps");
    assert_eq!(kept[0], next[0], "the step the summary names");
    assert_eq!(kept[1], next[19]);
    assert_eq!(kept[2], next[18]);
}

#[test]
fn bytes_are_counted_for_other_scripts_and_escaped_text() {
    for filler in ["\u{2070e}", "\"", "\\", "\u{1}"] {
        let long = filler.repeat(280);
        let observations = [
            edit(&format!("src/{long}.rs")),
            says(&format!(
                "Next: {long}\nOpen: {long}\nDead end: {long}\nNext: second {long}"
            )),
        ];
        let new = saved(&distill(&observations).handoff.expect("handoff"));
        for key in ["next_steps", "open_questions", "files", "dead_ends"] {
            assert!(!list(&new, key).is_empty(), "{filler:?} {key}");
        }
        assert!(list(&new, "next_steps")[0].starts_with("Next: "));
    }
}

#[test]
fn a_cut_redaction_mark_does_not_push_an_entry_over_its_limit() {
    // The 300 character cut falls inside `[REDACTED]`, which redaction then writes out again.
    let line = format!("Next: {} token=[REDACTED]", "x".repeat(282));
    let observations = [edit("src/a.rs"), says(&line)];
    let new = saved(&distill(&observations).handoff.expect("handoff"));
    assert_eq!(list(&new, "next_steps").len(), 1);
}

#[test]
fn a_handoff_that_fits_is_left_as_it_is() {
    let next = lines("Next", 4);
    let dead = lines("Dead end", 4);
    let observations = [
        edit("src/a.rs"),
        edit("src/b.rs"),
        says(&[next.clone(), dead.clone()].concat().join("\n")),
    ];
    let new = saved(&distill(&observations).handoff.expect("handoff"));
    assert_eq!(
        new.fields.to_json(),
        json!({ "next_steps": next, "files": ["src/a.rs", "src/b.rs"], "dead_ends": dead })
    );
}

#[test]
fn typed_notes_with_long_text_and_lists_fit() {
    let long = |unit: &str| unit.repeat(1_500);
    let numbered = |label: &str| {
        (0..20)
            .map(|i| format!("{label}: {i:02} {}", "y".repeat(296)))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let text = [
        "Decision: keep the queue in one table".to_owned(),
        format!("Reason: {}", long("r")),
        format!("Decision context: {}", long("c")),
        numbered("Alternative"),
        format!("Consequences: {}", long("\u{e9}")),
        String::new(),
        "Procedure: ship a release safely".to_owned(),
        numbered("Step"),
        format!("When: {}", long("w")),
        String::new(),
        "Gotcha: the lock times out under load".to_owned(),
        format!("Symptom: {}", long("\u{20ac}")),
        format!("Cause: {}", long("\"")),
        format!("Fix: {}", long("\u{fc}")),
        String::new(),
        "Rule: never edit applied migrations".to_owned(),
        format!("Exceptions: {}", long("e")),
        String::new(),
        "Fact: the crates compile on stable".to_owned(),
        format!("Source: {}", long("\u{20ac}")),
    ]
    .join("\n");

    let notes = distill(&[says(&text)]).notes;
    assert_eq!(notes.len(), 5);
    for note in &notes {
        let new = saved(&note.input);
        let fields = new.fields.to_json();
        let keys: &[&str] = match new.kind {
            Kind::Decision => &["context", "alternatives", "consequences"],
            Kind::Procedure => &["steps", "when"],
            Kind::Gotcha => &["symptom", "cause", "fix"],
            Kind::Rule => &["exceptions"],
            _ => &["source"],
        };
        for key in keys {
            let empty = fields[key].as_str().is_some_and(str::is_empty);
            assert!(fields[key] != Value::Null && !empty, "{:?} {key}", new.kind);
        }
        if new.kind == Kind::Procedure {
            let steps = list(&new, "steps");
            assert!(steps.len() >= 2 && steps[1].starts_with("01 "), "{steps:?}");
        }
    }
}

#[test]
fn a_fail_then_fix_note_with_a_long_error_fits() {
    let error = format!("cargo test\nexit 101: {}", "\u{2070e}".repeat(1_200));
    let mut observations = vec![ob(CaptureKind::Command, &error, Some(false), None)];
    observations.extend((0..5).map(|i| edit(&path(i))));
    observations.push(ob(CaptureKind::Command, "cargo test", Some(true), None));
    let notes = distill(&observations).notes;
    let gotcha = notes
        .iter()
        .find(|note| note.input.kind == Kind::Gotcha)
        .expect("gotcha");
    let fields = saved(&gotcha.input).fields.to_json();
    assert!(fields["symptom"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(
        fields["fix"]
            .as_str()
            .is_some_and(|s| s.starts_with("Edited "))
    );
}

#[test]
fn an_event_id_too_long_to_store_is_left_out_of_the_evidence() {
    // Redaction writes the short value out as a mark, which takes the first id past 300.
    let grows = format!("{} token=x", "x".repeat(292));
    let long = "y".repeat(301);
    let command = |ok: bool, content: &str| ob(CaptureKind::Command, content, Some(ok), None);
    let mut observations = vec![
        ob(
            CaptureKind::Prompt,
            "todo: verify the queue retry",
            None,
            None,
        ),
        command(false, "cargo test\nerror: the queue retry never stops"),
        edit("src/queue.rs"),
        command(true, "cargo test"),
        says(
            "Decision: keep the queue in Postgres\nReason: one database is enough here\n\
             Next: write the release note",
        ),
    ];
    for bad in [&grows, &long] {
        for o in &mut observations {
            o.event_id.clone_from(bad);
        }
        let distilled = distill(&observations);
        assert_eq!(distilled.notes.len(), 3, "typed, fixed failure, test fact");
        let inputs: Vec<SaveInput> = distilled
            .notes
            .into_iter()
            .map(|note| note.input)
            .chain(distilled.handoff)
            .chain(legacy_handoff(&observations))
            .collect();
        assert_eq!(inputs.len(), 5);
        for input in &inputs {
            // Left out, not cut: a cut id names no event.
            assert!(saved(input).evidence.is_empty(), "{:?}", input.evidence);
        }
    }
    // An id that fits is stored as it is.
    for o in &mut observations {
        o.event_id = "e".repeat(300);
    }
    let distilled = distill(&observations);
    assert_eq!(
        saved(&distilled.handoff.unwrap()).evidence,
        ["e".repeat(300)]
    );
}
