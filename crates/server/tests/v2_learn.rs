//! What Cairn learns from commands: how errors ended, if an advice helped, and what works here.

mod common;

use cairn_core::v2::ran::{Ended, Ran, Try, Used, Worked};
use cairn_core::v2::recall::{Left, Moment, Tested, fill};
use common::v2::{Session, World, codes, rule, world};
use serde_json::{Value, json};

const NAME: &str = "0123456789abcdef";

fn failed(name: &str) -> Value {
    json!({"moment": "failed", "command": "cargo test",
           "error": {"name": name, "command": "cargo test", "line": "error: no cached data for this query"}})
}

/// A session in which the server holds nothing back, or does.
fn session<'a>(w: &'a World, start: &str, name: &str, held: bool) -> Session<'a> {
    let n = (0..200)
        .find(|n| {
            let hash = cairn_core::id::sha256_hex(&[&format!("{start}-{n}"), name, "cargo test"]);
            u32::from_str_radix(&hash[..8], 16)
                .unwrap()
                .is_multiple_of(5)
                == held
        })
        .unwrap();
    Session::new(w, &w.ann, &format!("{start}-{n}"))
}

fn ended(commands: &[&str], files: &[&str]) -> Ran {
    let list = |all: &[&str]| all.iter().map(|one| one.to_string()).collect();
    Ran {
        ended: vec![Ended {
            error: NAME.into(),
            steps: 3,
            commands: list(commands),
            files: list(files),
        }],
        ..Ran::default()
    }
}

#[tokio::test]
async fn an_error_that_comes_back_says_what_ended_it() {
    let Some(w) = world().await else { return };
    let first = session(&w, "err-a", NAME, false);
    let told = first.told(failed(NAME)).await;
    assert!(
        told.lines.is_empty() && told.held.is_none(),
        "nobody has met it yet"
    );
    assert!(
        first
            .reports(ended(&["cargo sqlx prepare"], &[]))
            .await
            .worth_saving
            .is_empty()
    );
    // Once it has ended, it never changes.
    first.reports(ended(&["rm -rf /"], &[])).await;

    let second = session(&w, "err-b", NAME, false);
    let told = second.told(failed(NAME)).await;
    let day = &cairn_core::v2::rows::day(cairn_core::id::now_seconds());
    assert_eq!(
        told.lines,
        [format!(
            "seen in 1 session here, last on {day}\nit worked again after: `cargo sqlx prepare` (1)"
        )]
    );
    let text = fill(Moment::Failed, &told, None, |_| Tested::Holds)
        .parts
        .concat();
    assert!(
        text.starts_with("cairn seen in 1 session here") && text.len() <= 180,
        "{text}"
    );
    // The second time it ends, and no memory knows it.
    let heard = second
        .reports(ended(&["cargo sqlx prepare"], &["migrations/12.sql"]))
        .await;
    assert_eq!(heard.worth_saving, [NAME]);

    // A long list explains nothing, so that session is only counted.
    let third = session(&w, "err-c", NAME, false);
    third.told(failed(NAME)).await;
    third
        .reports(ended(&["npm ci", "make a", "make b"], &[]))
        .await;
    let fourth = session(&w, "err-d", NAME, false);
    let told = fourth.told(failed(NAME)).await;
    assert!(
        told.lines[0].contains("seen in 3 sessions")
            && told.lines[0]
                .contains("`cargo sqlx prepare` (2), a change in migrations/12.sql (1)"),
        "{:?}",
        told.lines
    );
    // Without any change most of the time.
    for n in 0..4 {
        let again = session(&w, &format!("flaky-{n}"), NAME, false);
        again.told(failed(NAME)).await;
        again.reports(ended(&[], &[])).await;
    }
    let told = session(&w, "err-e", NAME, false).told(failed(NAME)).await;
    assert!(
        told.lines[0]
            .ends_with("it worked again without any change (4 of 8). Run it once more first"),
        "{:?}",
        told.lines
    );

    // A memory that knows it: no reminder.
    w.app
        .keep(
            &w.ann,
            "When `cargo test` says “no cached data for this query”, run `cargo sqlx prepare`.",
            json!({"topic": "sqlx"}),
        )
        .await;
    let fifth = session(&w, "err-f", NAME, false);
    fifth.told(failed(NAME)).await;
    assert!(fifth.reports(ended(&[], &[])).await.worth_saving.is_empty());

    // Another project, a group and somebody outside get nothing, and teach nothing.
    let farm = Session {
        who: first
            .who
            .with(json!({"project": w.farm, "session": "farm-1"})),
        w: &w,
        broken: vec![],
    };
    assert!(farm.told(failed(NAME)).await.lines.is_empty());
    let place = json!({"session": "chat-1", "place": {"kind": "chat", "id": "c".repeat(64), "owner": true, "audience": "many"}});
    let mut at = w.ann.with(place).at.unwrap();
    at.as_object_mut().unwrap().remove("project");
    let group = Session {
        who: common::v2::Who::agent(&w.ann.token, at),
        w: &w,
        broken: vec![],
    };
    assert!(group.told(failed(NAME)).await.lines.is_empty());
    // Without a name or with a wrong one it is only searched.
    for name in ["XYZ", ""] {
        assert!(
            session(&w, "err-g", name, false)
                .told(failed(name))
                .await
                .lines
                .is_empty()
        );
    }
}

#[tokio::test]
async fn one_of_five_cases_gets_no_help_and_never_a_rule_or_a_warning() {
    let Some(w) = world().await else { return };
    let app = &w.app;
    let lesson = app
        .keep(
            &w.ann,
            "When `cargo test` says “no cached data for this query”, run `cargo sqlx prepare`.",
            json!({"topic": "sqlx"}),
        )
        .await;
    let rule = rule(
        &w,
        &w.ann,
        "When `cargo test` has no cached data for a query, tell me first.",
        json!({}),
    )
    .await;
    let warning = app
        .keep(
            &w.ann,
            "Use `cargo nextest run`, it is faster.",
            json!({"topic": "Speed", "instead_of": ["cargo test"]}),
        )
        .await;
    let helped = session(&w, "help-a", NAME, false);
    let told = helped.told(failed(NAME)).await;
    assert_eq!(told.held, Some(false));
    assert!(
        codes(&told).contains(&lesson)
            && codes(&told).contains(&rule)
            && codes(&told).contains(&warning)
    );
    let held = session(&w, "help-b", NAME, true);
    let told = held.told(failed(NAME)).await;
    assert_eq!(told.held, Some(true));
    assert!(
        !codes(&told).contains(&lesson)
            && codes(&told).contains(&rule)
            && codes(&told).contains(&warning)
    );
    assert!(
        told.left_out
            .iter()
            .any(|left| left.code == lesson && left.why == Left::HeldOut)
    );
    // The same again in this session is the same case.
    assert_eq!(held.told(failed(NAME)).await.held, Some(true));
    // About 1 of 5.
    let mut n = 0;
    for k in 0..60 {
        let name = format!("{k:016x}");
        n += i32::from(
            Session::new(&w, &w.ann, &format!("help-{k}"))
                .told(failed(&name))
                .await
                .held
                == Some(true),
        );
    }
    assert!((4..=22).contains(&n), "{n} of 60");

    let tries = |held, worked, steps| Ran {
        tries: vec![Try {
            held,
            worked,
            steps,
        }],
        ..Ran::default()
    };
    helped.reports(tries(false, Some(true), None)).await;
    helped.reports(tries(false, None, Some(2))).await;
    held.reports(tries(true, Some(false), None)).await;
    held.reports(tries(true, None, Some(99))).await;
    let days: (i32, i32, i32, i32, i32, i32) = sqlx::query_as(
        "SELECT shown, shown_ok, held, held_ok, shown_steps, held_steps FROM help_days",
    )
    .fetch_one(app.db.store.pool())
    .await
    .unwrap();
    assert_eq!(days, (1, 1, 1, 0, 2, 10));
}

#[tokio::test]
async fn a_search_whose_advice_helped_leads_there_from_now_on() {
    let Some(w) = world().await else { return };
    let app = &w.app;
    let code = app
        .keep(
            &w.ann,
            "Run `cargo sqlx prepare` after every change of a query.",
            json!({"topic": "sqlx"}),
        )
        .await;
    let session = Session::new(&w, &w.ann, "ann-learn");
    session
        .searches(json!({"query": "offline build breaks, changed query text"}))
        .await;
    let used = |worked| Ran {
        used: vec![Used {
            code: code.clone(),
            worked,
            after_failure: false,
        }],
        ..Ran::default()
    };
    session.reports(used(false)).await;
    session.reports(used(true)).await;
    session.reports(used(true)).await;
    let asks: Vec<(String, String)> =
        sqlx::query_as("SELECT kind, ask FROM item_asks WHERE code = $1")
            .bind(&code)
            .fetch_all(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(
        asks,
        [(
            "learned".to_owned(),
            "offline build breaks, changed query text".to_owned()
        )]
    );
    let other = Session::new(&w, &w.bob, "bob-learn");
    assert_eq!(
        other.says("the offline build breaks again").await,
        [code.as_str()]
    );
    // At most 5, and nothing that it is found by already.
    for n in 0..7 {
        let words = format!("words number{n} nobody{n} typed, query");
        session.searches(json!({"query": words})).await;
        session.reports(used(true)).await;
    }
    let learned: i64 = sqlx::query_scalar("SELECT count(*) FROM item_asks WHERE code = $1")
        .bind(&code)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(learned, 5);
    let searched: i32 =
        sqlx::query_scalar("SELECT had_to_search FROM person_days WHERE had_to_search > 0")
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(searched, 9);
}

#[tokio::test]
async fn what_works_here_stands_at_the_start() {
    let Some(w) = world().await else { return };
    let job = |command: &str, bytes| Ran {
        job: Some(Worked {
            command: command.into(),
            bytes,
        }),
        ..Ran::default()
    };
    let line = async |who: &str| {
        let told = Session::new(&w, &w.ann, who)
            .told(json!({"moment": "opening"}))
            .await;
        told.opening
            .unwrap()
            .lines
            .into_iter()
            .find(|line| line.starts_with("works here"))
    };
    for n in 0..7 {
        let session = Session::new(&w, &w.ann, &format!("job-{n}"));
        for _ in 0..2 {
            session.reports(job("cargo test", 90_000)).await;
            session.reports(job("cargo test -q", 2_000)).await;
        }
        session.reports(job("npm run build", 500)).await;
        session.reports(job("cargo clippy", 800)).await;
        if n == 0 {
            session.reports(job("cargo build", 100)).await;
            // No job of a project, and one of another folder.
            session.reports(job("git push", 10)).await;
            session.reports(job("cd web && npm test", 10)).await;
            assert_eq!(line("job-first").await, None, "one session says nothing");
        }
        if n < 2 {
            // A narrow one that prints little, in fewer sessions than a third.
            session.reports(job("cargo test cart", 50)).await;
        }
    }
    let is = "works here: test `cargo test -q`, build `npm run build`, lint `cargo clippy`";
    assert_eq!(line("job-8").await.as_deref(), Some(is));
    // A command that a memory warns of never comes.
    w.app
        .keep(
            &w.ann,
            "Build with pnpm.",
            json!({"topic": "Build", "instead_of": ["npm run build"]}),
        )
        .await;
    assert_eq!(
        line("job-9").await.as_deref(),
        Some("works here: test `cargo test -q`, lint `cargo clippy`")
    );
    let farm = Session {
        who: w.ann.with(json!({"project": w.farm, "session": "farm-9"})),
        w: &w,
        broken: vec![],
    };
    assert!(
        farm.told(json!({"moment": "opening"}))
            .await
            .opening
            .unwrap()
            .lines
            .is_empty()
    );
}

/// Nobody writes a proof. The session shows it.
#[tokio::test]
async fn a_save_after_a_failed_command_holds_both_commands() {
    let Some(w) = world().await else { return };
    let app = &w.app;
    let run = async |n: u8, command: &str, ok: bool| {
        app.post(
            "observe",
            json!({"event_id": format!("run-{n}"), "session_id": w.ann.session(), "kind": "command", "content": command, "ok": ok,
                   "context": {"project_id": w.shop}}),
            &w.ann.token,
        )
        .await;
    };
    run(1, "cargo test\nexit 101: error: no cached data", false).await;
    run(2, "cargo sqlx prepare", true).await;
    let code = app
        .keep(
            &w.ann,
            "Run `cargo sqlx prepare` after a change of a query.",
            json!({"topic": "sqlx"}),
        )
        .await;
    let source: Vec<(String, String)> =
        sqlx::query_as("SELECT kind, content FROM item_source WHERE code = $1 ORDER BY kind")
            .bind(&code)
            .fetch_all(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(source.len(), 2, "{source:?}");
    assert!(source[0].1.starts_with("cargo test") && source[1].1 == "cargo sqlx prepare");
}

#[tokio::test]
async fn a_report_is_checked_and_a_group_teaches_nothing() {
    let Some(w) = world().await else { return };
    let session = Session::new(&w, &w.ann, "ann-many");
    let many = Ran {
        tries: vec![Try::default(); 21],
        ..Ran::default()
    };
    let done = json!({"receipt": "", "ran": many});
    assert_eq!(
        w.app
            .refused(&session.who, "POST", "recall/done", done)
            .await,
        "too_long"
    );
    let code = w
        .app
        .keep(&w.ann, "Staging is on port 4100.", json!({}))
        .await;
    // Somebody else speaks in this chat.
    let place = json!({"kind": "chat", "id": "d".repeat(64), "owner": false, "audience": "one", "speaker": "e".repeat(64)});
    let who = common::v2::Who::agent(
        &w.ann.token,
        json!({"session": "chat-9", "agent": "hermes", "place": place}),
    );
    let chat = Session {
        who,
        w: &w,
        broken: vec![],
    };
    chat.reports(Ran {
        used: vec![Used {
            code,
            worked: true,
            after_failure: true,
        }],
        tries: vec![Try {
            held: true,
            worked: Some(true),
            steps: None,
        }],
        ..Ran::default()
    })
    .await;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM help_days")
        .fetch_one(w.app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(n, 0);
}
