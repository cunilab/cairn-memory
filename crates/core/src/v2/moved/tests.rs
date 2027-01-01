use super::*;
use serde_json::json;

fn old(more: Value) -> Old {
    let mut row = json!({
        "memory_id": "mem_a", "project_id": "p1", "scope": "project", "kind": "fact",
        "title": "Port", "summary": "Staging runs on port 4100.", "status": "active",
        "origin": "agent", "rank": "normal"
    });
    row.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    serde_json::from_value(row).unwrap()
}

fn plain(more: Value) -> New {
    item(&old(more), &Beside::default())
}

#[test]
fn a_rule_is_what_the_owner_wrote_or_pinned() {
    assert!(!plain(json!({})).rule);
    assert!(plain(json!({"kind": "rule"})).rule);
    assert!(plain(json!({"kind": "preference", "scope": "personal"})).rule);
    let pinned = plain(json!({"kind": "status", "pinned_at": "2026-12-01T10:00:00+00:00"}));
    assert_eq!((pinned.rule, pinned.state), (true, State::Current));
    // One agent on a rule is a role. Two are none, and on a lesson it stays in the old record.
    let agents = |kind: &str, agents: Value| {
        plain(json!({"kind": kind, "applies_when": {"agents": agents}})).for_role
    };
    assert_eq!(agents("rule", json!(["Codex"])).unwrap(), "codex");
    assert_eq!(agents("rule", json!(["codex", "claude"])), None);
    assert_eq!(agents("fact", json!(["codex"])), None);
}

#[test]
fn what_was_true_on_a_day_is_history() {
    let is = |more: Value, seen: bool, wrong: bool| {
        let beside = Beside {
            seen,
            wrong,
            ..Beside::default()
        };
        let new = item(&old(more), &beside);
        format!(
            "{}{}",
            new.state.as_str(),
            new.state_reason
                .map(|reason| format!(" {}", reason.as_str()))
                .unwrap_or_default()
        )
    };
    assert_eq!(is(json!({}), false, false), "current");
    assert_eq!(is(json!({"kind": "status"}), true, false), "retired moved");
    assert_eq!(
        is(json!({"kind": "handoff", "origin": "system"}), true, false),
        "retired moved"
    );
    // A note that Cairn wrote. Confirmed ones are `normal`.
    let note = json!({"origin": "system", "rank": "candidate"});
    assert_eq!(is(note.clone(), false, false), "retired moved");
    assert_eq!(is(note, true, false), "waiting automated");
    assert_eq!(is(json!({"origin": "system"}), false, false), "current");
    assert_eq!(
        is(json!({"stale_cause": "missing"}), false, false),
        "disputed wrong"
    );
    assert_eq!(is(json!({}), false, true), "disputed wrong");
    assert_eq!(
        is(json!({"status": "stale"}), false, false),
        "disputed wrong"
    );
    assert_eq!(
        is(json!({"status": "held"}), false, false),
        "waiting automated"
    );
    assert_eq!(is(json!({"status": "superseded"}), false, true), "replaced");
    assert_eq!(
        is(
            json!({"status": "forgotten", "kind": "status"}),
            false,
            false
        ),
        "retired forgotten"
    );
}

#[test]
fn no_word_is_lost() {
    let short = plain(json!({
        "reason": "Seen in the compose file.", "detail": "Line one.\nLine two.",
        "fields": {"source": "compose.yaml", "next_steps": ["a", "b"], "nothing": null, "count": 2},
        "evidence": (1..=7).map(|n| format!("proof {n}")).collect::<Vec<_>>()
    }));
    assert_eq!(short.answer, "Staging runs on port 4100.");
    assert_eq!(
        short.more,
        "Title: Port\nReason: Seen in the compose file.\nLine one.\nLine two.\ncount: 2\nnext steps: a\n\
         next steps: b\nsource: compose.yaml\nProof: proof 6\nProof: proof 7"
    );
    assert_eq!(short.proof.len(), 5);

    let long = "word ".repeat(60);
    let cut = plain(json!({"summary": long}));
    assert_eq!(cut.answer, "Port");
    assert_eq!(cut.more, format!("Summary: {}", long.trim_end()));
    // A title that says the same isn't repeated, and a row without words still has an answer.
    assert_eq!(
        plain(json!({"title": "Same.", "summary": "Same."})).more,
        ""
    );
    assert_eq!(plain(json!({"title": "", "summary": ""})).answer, "mem_a");
    assert_eq!(
        plain(json!({"title": "", "summary": long}))
            .answer
            .chars()
            .count(),
        240
    );
}

#[test]
fn the_largest_memory_of_an_older_server_fits() {
    let most = |letter: &str, n: usize| letter.repeat(n);
    let big = plain(json!({
        "kind": "gotcha", "title": most("t", 200), "summary": most("s", 1000), "reason": most("r", 1000),
        "detail": most("d", 8000),
        "fields": {"symptom": most("x", 1000), "cause": most("y", 1000), "fix": most("z", 1000)},
        "evidence": vec![most("e", 300); 20]
    }));
    let length = big.more.chars().count();
    assert!((16_000..MORE).contains(&length), "{length}");
    assert!(big.more.ends_with('e'));
}

#[test]
fn a_lesson_that_names_one_project_stays_there() {
    let projects = [
        ("p1".to_owned(), "Beta API".to_owned()),
        ("p2".to_owned(), "Acme Shop".to_owned()),
        ("p3".to_owned(), "lab".to_owned()),
    ];
    let about = |more: Value| {
        let beside = Beside {
            projects: &projects,
            ..Beside::default()
        };
        let mut row = json!({"scope": "personal", "project_id": null, "title": "Colors"});
        row.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        item(&old(row), &beside).only_project
    };
    let one = json!({"summary": "The buttons of beta api are green."});
    assert_eq!(about(one).unwrap(), "p1");
    assert_eq!(
        about(json!({"summary": "Beta API is green, Acme Shop is blue."})),
        None
    );
    assert_eq!(
        about(json!({"summary": "AlphaBeta APIs are red, in the lab."})),
        None
    );
    assert_eq!(
        about(json!({"summary": "Ask before Beta API.", "kind": "rule"})),
        None
    );
    assert_eq!(
        about(json!({"summary": "Beta API", "chat_id_hash": "c"})),
        None
    );
    let here = json!({"summary": "Green.", "applies_here": true, "project_id": "p2"});
    assert_eq!(about(here).unwrap(), "p2");
}

#[test]
fn a_topic_is_a_thing_and_never_the_kind() {
    let of = |names: &[(&str, &str)]| {
        let names: Vec<_> = names
            .iter()
            .map(|(kind, name)| ((*kind).to_owned(), (*name).to_owned()))
            .collect();
        topic(&names)
    };
    assert_eq!(
        of(&[
            ("module", "sqlx"),
            ("command", "cargo test"),
            ("service", "redis")
        ]),
        "redis"
    );
    assert_eq!(
        of(&[("module", "sqlx"), ("command", "cargo test")]),
        "cargo"
    );
    assert_eq!(of(&[("file", "crates/store/src/stats.rs")]), "store");
    assert_eq!(
        of(&[
            ("file", "D:/notes/a.md"),
            ("file", "/etc/hosts"),
            ("file", "src/a.rs")
        ]),
        "Other"
    );
    assert_eq!(of(&[("term", "deploy")]), "Other");
}

#[test]
fn a_warning_knows_its_command_and_every_memory_its_names() {
    let when = json!({"commands": ["npm  test", "npm run a", "npm run b", "npm run c"], "paths": ["web/a.ts"]});
    let gotcha = plain(json!({"kind": "gotcha", "applies_when": when}));
    assert_eq!(gotcha.instead_of, ["npm test", "npm run a", "npm run b"]);
    let fact = plain(json!({"summary": "DATABASE_URL names it.", "applies_when": when}));
    assert!(fact.instead_of.is_empty());
    for name in [("command", "npm run c"), ("file", "web/a.ts")] {
        let name = (name.0.to_owned(), name.1.to_owned());
        assert!(fact.names.contains(&name), "{:?}", fact.names);
    }
    assert!(
        fact.names
            .iter()
            .any(|(kind, name)| kind == "name" && name.eq_ignore_ascii_case("DATABASE_URL"))
    );
}

#[test]
fn only_a_handoff_with_a_goal_is_work() {
    let from = |summary: &str, fields: Value| {
        work(&old(
            json!({"kind": "handoff", "summary": summary, "fields": fields, "repo_branch": "feat/cart"}),
        ))
    };
    let goes_on = from(
        "Task: Move the cart to the new API. Next: write the tests. 2 open items. Last activity: 2026-12-28.",
        json!({
            "next_steps": ["Next: write the tests"],
            "open_questions": ["Open: who owns the old route?", "`cargo test` still fails"],
            "dead_ends": ["Dead end: the v1 client has no types"]
        }),
    )
    .unwrap();
    assert_eq!(goes_on.goal, "Move the cart to the new API");
    assert_eq!(goes_on.next, "write the tests");
    assert_eq!(
        goes_on.open,
        ["who owns the old route?", "`cargo test` still fails"]
    );
    assert_eq!(goes_on.dead_end, ["the v1 client has no types"]);
    assert_eq!(goes_on.branch.unwrap(), "feat/cart");

    let last = from(
        "Task: Move the cart.",
        json!({"next_steps": ["Last request: and the tests"]}),
    );
    assert_eq!(last.unwrap().next, "");
    for none in [
        "0 open items. Last activity: 2026-12-28.",
        "Task: ok go on. 0 open items.",
        "Task: hello there. 0 open items.",
        "Task: You are a worker started by Orca to do one task. 0 open items.",
    ] {
        assert_eq!(from(none, json!({})), None, "{none}");
    }
    assert!(
        work(&old(
            json!({"summary": "Task: Move the cart to the new API."})
        ))
        .is_none()
    );
}
