use super::*;

#[test]
fn the_same_command_or_a_wider_one_ends_an_error() {
    for (failed, now) in [
        ("cargo test", "cargo test"),
        ("cargo test cart", "cargo test"),
        ("cargo test 2>&1", "cargo test > out.txt"),
        ("make", "make"),
        ("npm run build -- --watch", "npm run build"),
    ] {
        assert!(same_run(failed, now), "{failed} | {now}");
    }
    for (failed, now) in [
        ("cargo test", "cargo test cart"),
        ("cargo test", "cargo"),
        ("cargo test", "cargo build"),
        ("npm run build", "npm"),
    ] {
        assert!(!same_run(failed, now), "{failed} | {now}");
    }
}

#[test]
fn an_error_belongs_to_one_command_or_to_none() {
    let error = "error[E0308]: mismatched types";
    assert_eq!(whose("cargo test", error).as_deref(), Some("cargo test"));
    assert_eq!(
        whose("cd web && npm test 2>&1 | tail -5", error).as_deref(),
        Some("npm test 2>&1")
    );
    assert_eq!(whose("cargo fmt && make test", error), None);
    assert_eq!(
        whose(
            "make build && psql -f a.sql",
            "psql: error: connection refused"
        )
        .as_deref(),
        Some("psql -f a.sql")
    );
    assert_eq!(whose("cd web && ls", error), None);
}

#[test]
fn a_job_is_known_by_its_words() {
    for (command, is) in [
        ("cargo test -q", Some("test")),
        ("cargo nextest run", Some("test")),
        ("npm run test:unit", Some("test")),
        ("node --test", Some("test")),
        ("python3 -m pytest tests/", Some("test")),
        ("make check", Some("test")),
        ("npm run build", Some("build")),
        ("docker build -t test .", Some("build")),
        ("cargo clippy --all-targets", Some("lint")),
        ("ruff check .", Some("lint")),
        ("ruff format .", Some("format")),
        ("cargo fmt", Some("format")),
        ("cargo check", Some("types")),
        ("npx tsc --noEmit", Some("types")),
        ("docker compose up -d", Some("start")),
        ("cargo run", Some("start")),
        ("npm run db:migrate", Some("migrate")),
        ("sqlx migrate run", Some("migrate")),
        ("rm -rf build", None),
        ("git commit -m test", None),
        ("cairn search test", None),
        ("npm install", None),
        ("python3 test.py", None),
    ] {
        assert_eq!(job(command), is, "{command}");
    }
}

#[test]
fn a_command_of_another_folder_is_no_command_of_the_project() {
    assert_eq!(
        job_line("cargo test -q 2>&1 | tail -5").as_deref(),
        Some("cargo test -q 2>&1 | tail -5")
    );
    for line in [
        "cd web && npm test",
        "npm test && git push",
        "ls",
        "npm test | node report.js",
    ] {
        assert_eq!(job_line(line), None, "{line}");
    }
}

#[test]
fn what_changes_something() {
    for command in [
        "cargo sqlx prepare",
        "npm install",
        "cargo fmt",
        "rm -rf target",
        "sed -i s/a/b/ x",
        "git checkout main",
        "npm run db:migrate",
    ] {
        assert!(changes(command), "{command}");
    }
    for command in [
        "cargo test",
        "npm run build",
        "git status",
        "ls",
        "cat x",
        "sed -n 1p x",
        "cargo clippy",
    ] {
        assert!(!changes(command), "{command}");
    }
}

#[test]
fn an_advice_is_a_command_or_an_option_that_was_not_tried() {
    assert_eq!(
        advice(
            "Run `cargo sqlx prepare` after every query change, then `cargo test`.",
            "cargo test"
        ),
        ["cargo sqlx prepare"]
    );
    assert_eq!(
        advice("Use pnpm with --frozen-lockfile.", "pnpm install"),
        ["--frozen-lockfile"]
    );
    assert_eq!(
        advice("The limit stands in `limits.toml`, key `max_mb`.", "make"),
        Vec::<String>::new()
    );
    assert_eq!(
        advice("Well-known ports - see the docs.", "make"),
        Vec::<String>::new()
    );
    assert!(holds(
        "cd a && cargo sqlx prepare --workspace",
        "cargo sqlx prepare"
    ));
    assert!(holds(
        "pnpm install --frozen-lockfile=true",
        "--frozen-lockfile"
    ));
    assert!(!holds("cargo sqlx migrate", "cargo sqlx prepare"));
}

fn before(what: &str, kind: &str, times: i64) -> Before {
    Before {
        what: what.into(),
        kind: kind.into(),
        times,
        sessions: 5,
        last: "2026-12-03".into(),
    }
}

#[test]
fn what_ended_an_error_is_said_in_45_tokens() {
    assert_eq!(seen_before(&[]), None);
    let line = seen_before(&[
        before("cargo sqlx prepare", "command", 2),
        before("migrations/0012.sql", "file", 1),
        before("", "again", 1),
    ])
    .unwrap();
    assert_eq!(
        line,
        "seen in 5 sessions here, last on 2026-12-03\nit worked again after: `cargo sqlx prepare` (2), a change in migrations/0012.sql (1)"
    );
    let line = seen_before(&[before("", "again", 4), before("npm ci", "command", 1)]).unwrap();
    assert!(line.ends_with("it worked again without any change (4 of 5). Run it once more first"));
    // A second one that doesn't fit stays away, and so does a command that nobody could read at a glance.
    let long = seen_before(&[
        before(&"a".repeat(60), "file", 2),
        before(&"b".repeat(60), "command", 2),
    ])
    .unwrap();
    assert!(long.len() <= 170 && !long.contains('b'.to_string().repeat(9).as_str()));
    assert_eq!(seen_before(&[before(&"c".repeat(200), "command", 2)]), None);
}
