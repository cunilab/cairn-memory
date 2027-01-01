use super::*;

/// What a first message becomes. 25 as people, templates and scripts write them: none of the goals may be a
/// greeting or a template.
const FIRST: [(&str, bool, Option<&str>); 32] = [
    (
        "Rewrite the checkout page",
        false,
        Some("Rewrite the checkout page"),
    ),
    (
        "Goal: rewrite checkout\nStart with the cart.",
        false,
        Some("rewrite checkout"),
    ),
    (
        "Tujuan: percepat halaman laporan",
        false,
        Some("percepat halaman laporan"),
    ),
    (
        "**Task:** move the importer to Rust",
        true,
        Some("move the importer to Rust"),
    ),
    ("hi", false, None),
    ("Hello there!", false, None),
    ("good morning, how are you?", false, None),
    ("halo, apa kabar?", false, None),
    (
        "selamat pagi Claude, tolong perbaiki halaman login",
        false,
        Some("tolong perbaiki halaman login"),
    ),
    (
        "Hi Claude, please fix the flaky login test",
        false,
        Some("please fix the flaky login test"),
    ),
    (
        "hey! the upload page hangs for big files",
        false,
        Some("the upload page hangs for big files"),
    ),
    ("thanks", false, None),
    ("continue", false, None),
    ("Continue with the payment page please", false, None),
    ("go on", false, None),
    ("lanjutkan kerjaan kemarin dong", false, None),
    ("please continue where we left off", false, None),
    ("/review the last commit please", false, None),
    ("<command-name>/init</command-name>", false, None),
    ("# AGENTS.md instructions for /srv/app", false, None),
    (
        "<environment_context>\n<cwd>/srv</cwd>\n</environment_context>\nAdd dark mode to the settings",
        false,
        Some("Add dark mode to the settings"),
    ),
    ("```\npanic at src/main.rs:3\n```", false, None),
    (
        "<system-reminder>\nThe tools have changed since last time.\n</system-reminder>\nhello",
        false,
        None,
    ),
    ("yes do it", false, Some("yes do it")),
    ("ok", false, None),
    (
        "You are a dispatched worker. Do exactly what the ticket says.",
        true,
        None,
    ),
    (
        "Implement the ticket below and report back when you are done",
        true,
        None,
    ),
    ("fix bug", false, None),
    ("$ npm test", false, None),
    ("> quoted words of a mail go here", false, None),
    ("can you hear me?", false, None),
    (
        "Morning! Bump every GitHub action to its newest version, and pin them",
        false,
        Some("Bump every GitHub action to its newest version, and pin them"),
    ),
];

#[test]
fn a_first_message_gives_a_goal_only_when_it_asks_for_something() {
    for (message, worker, wanted) in FIRST {
        assert_eq!(goal(message, worker).as_deref(), wanted, "{message}");
    }
    let long = goal(&"rewrite the importer ".repeat(40), false).unwrap();
    assert!(
        long.chars().count() <= GOAL && long.ends_with("rewrite…"),
        "{long}"
    );
}

fn event(kind: CaptureKind, content: &str, files: &[&str]) -> Observation {
    let mut event = crate::capture::normalize_observation(&crate::capture::ObservationInput {
        event_id: "e1".into(),
        session_id: "s1".into(),
        kind,
        ok: None,
        content: content.into(),
        context: Default::default(),
    })
    .unwrap();
    event.context.files = files.iter().map(|file| (*file).to_owned()).collect();
    event.context.branch = Some("feat/uploads".into());
    event
}

#[test]
fn a_session_says_what_it_works_on() {
    let prompt = |text| event(CaptureKind::Prompt, text, &[]);
    let edit = |files: &[&str]| event(CaptureKind::Edit, "edited", files);
    let answer = |text| event(CaptureKind::Assistant, text, &[]);
    // A question and its answer are no work.
    let asked = [
        prompt("What does the queue do here?"),
        answer("It sends mails."),
    ];
    assert_eq!(seen(&asked, false), None);

    let told = [
        prompt("Rewrite the checkout page"),
        edit(&["apps/web/cart.tsx"]),
        answer("Next: the cart page\nOpen: does the discount count twice?"),
        answer(
            "The cart is done.\n- Next: the payment page\nDead end: mocking the clock - the ORM ignores it",
        ),
        answer("Anything else?"),
    ];
    let work = seen(&told, false).unwrap();
    assert_eq!(work.goal.as_deref(), Some("Rewrite the checkout page"));
    assert_eq!(work.next.as_deref(), Some("the payment page"));
    assert_eq!(work.open, Vec::<String>::new());
    assert_eq!(work.dead_end, ["mocking the clock - the ORM ignores it"]);

    // Nothing said, so the branch and the files say it. On `main` they say nothing.
    let mut silent = [
        prompt("go"),
        edit(&["apps/web/a.ts", "apps/web/up/b.ts"]),
        edit(&["apps/web/a.ts"]),
    ];
    assert_eq!(
        seen(&silent, false).unwrap().goal.as_deref(),
        Some("feat/uploads, 2 files in apps/web")
    );
    for event in &mut silent {
        event.context.branch = Some("main".into());
    }
    assert_eq!(seen(&silent, false).unwrap().goal, None);
}

#[test]
fn work_changes_line_by_line() {
    let update = |value: serde_json::Value| -> Update {
        serde_json::from_value::<Update>(value)
            .unwrap()
            .checked()
            .unwrap()
    };
    let mut work = Work {
        code: "k7fq".into(),
        goal: "Rewrite checkout".into(),
        mine: true,
        ..Work::default()
    };
    work.change(&update(
        serde_json::json!({"next": "payment page", "open": ["Discount twice?", "Old links?"]}),
    ));
    work.change(&update(
        serde_json::json!({"done": ["discount twice?", "cart page"]}),
    ));
    assert_eq!(work.open, ["Old links?"]);
    assert_eq!(work.done, ["discount twice?", "cart page"]);
    assert_eq!(
        work.row(300),
        "k7fq Rewrite checkout  next: payment page  open: Old links?"
    );
    for n in 0..12 {
        work.change(&update(serde_json::json!({"done": [format!("step {n}")]})));
    }
    assert_eq!((work.done.len(), work.done[0].as_str()), (LINES, "step 2"));
    assert!(
        serde_json::from_value::<Update>(serde_json::json!({}))
            .unwrap()
            .checked()
            .is_err()
    );
    let text = text(&Work {
        state: WorkState::Done,
        project: Some("Shop".into()),
        branch: Some("feat/cart".into()),
        ..work
    });
    assert!(text.starts_with("k7fq Rewrite checkout  [done, Shop, on feat/cart]\n  next: payment page\n  done: step 2\n"), "{text}");
}
