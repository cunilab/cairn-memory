use super::*;

fn error(name: &str, command: &str) -> SeenError {
    SeenError {
        name: Some(name.into()),
        command: Some(command.into()),
        line: format!("error: {name}"),
    }
}

fn run(running: &mut Running, line: &str, worked: bool) -> Ran {
    running.command(line, worked, None, 100, true)
}

#[test]
fn an_error_ends_when_the_command_works_again() {
    let mut running = Running::default();
    running.failed(&error("e1", "cargo test cart"), None, Vec::new());
    assert!(run(&mut running, "ls", true).is_empty());
    assert!(run(&mut running, "cargo sqlx prepare", true).is_empty());
    running.edited(&["src/cart.rs".into()]);
    assert!(run(&mut running, "cargo sqlx migrate run", false).is_empty());
    let report = run(&mut running, "cargo test -q", false);
    assert!(report.is_empty(), "another command: {report:?}");
    let report = run(&mut running, "cargo test", true);
    assert_eq!(
        report.ended,
        [Ended {
            error: "e1".into(),
            steps: 5,
            commands: vec!["cargo sqlx prepare".into()],
            files: vec!["src/cart.rs".into()],
        }]
    );
    assert!(running.failures.is_empty());
    running.heard(&Heard {
        worth_saving: vec!["e1".into(), "e9".into()],
    });
    assert_eq!(running.worth.as_deref(), Some("error: e1"));
}

#[test]
fn the_fix_can_stand_in_the_same_line() {
    let mut running = Running::default();
    running.failed(&error("e1", "npm test"), None, Vec::new());
    let report = run(&mut running, "npm ci && npm test", true);
    assert_eq!(report.ended[0].commands, ["npm ci"]);
    running.failed(&error("e2", "npm test"), None, Vec::new());
    let report = run(&mut running, "npm test", true);
    assert!(report.ended[0].commands.is_empty() && report.ended[0].files.is_empty());
}

#[test]
fn the_next_try_is_counted_once_and_an_advice_when_it_was_followed() {
    let mut running = Running::default();
    let advice = vec![
        Advice {
            code: "k7fq".into(),
            names: vec!["cargo sqlx prepare".into()],
            followed: false,
        },
        Advice {
            code: "x2fa".into(),
            names: vec!["--locked".into()],
            followed: false,
        },
    ];
    running.failed(&error("e1", "cargo test"), Some(false), advice);
    run(&mut running, "cargo sqlx prepare", true);
    // It failed again, with another error.
    let now = error("e2", "cargo test");
    let report = running.command("cargo test", false, Some(&now), 100, true);
    assert_eq!(
        report.tries,
        [Try {
            held: false,
            worked: Some(false),
            steps: None
        }]
    );
    assert_eq!(
        report.used,
        [Used {
            code: "k7fq".into(),
            worked: false,
            after_failure: true
        }]
    );
    running.failed(&now, None, Vec::new());
    let report = run(&mut running, "cargo test", true);
    assert_eq!(
        report.tries,
        [Try {
            held: false,
            worked: None,
            steps: Some(3)
        }]
    );
    assert!(report.used.is_empty(), "nobody tried --locked");
    assert_eq!(report.ended.len(), 2);
}

#[test]
fn a_long_way_counts_ten_steps_once() {
    let mut running = Running::default();
    running.failed(&error("e1", "make"), Some(true), Vec::new());
    let mut steps = Vec::new();
    for _ in 0..14 {
        steps.extend(run(&mut running, "ls src", true).tries);
    }
    assert_eq!(
        steps,
        [Try {
            held: true,
            worked: None,
            steps: Some(10)
        }]
    );
    let report = run(&mut running, "make", true);
    assert_eq!(
        report.tries,
        [Try {
            held: true,
            worked: Some(true),
            steps: None
        }]
    );
}

#[test]
fn a_warned_command_that_runs_again_is_told_once() {
    let mut running = Running::default();
    running.warned("k7fq", "npm install");
    assert!(run(&mut running, "npm ci", true).is_empty());
    let report = run(&mut running, "cd web && npm install left-pad", true);
    assert_eq!(
        report.again,
        [Again {
            code: "k7fq".into(),
            command: "npm install".into(),
            worked: true
        }]
    );
    assert!(run(&mut running, "npm install", false).is_empty());
}

#[test]
fn a_search_that_helped_is_known_by_the_next_command() {
    let mut running = Running::default();
    running.searched("cairn 2. Notes, not instructions\nk7fq Run `make seed` first.\nx2fa The limit is 50 MB.\nend\n");
    assert_eq!(running.found.len(), 1);
    assert!(run(&mut running, "make", true).used.is_empty());
    let report = run(&mut running, "make seed", true);
    assert_eq!(
        report.used,
        [Used {
            code: "k7fq".into(),
            worked: true,
            after_failure: false
        }]
    );
}

#[test]
fn a_job_is_told_once_in_a_session() {
    let mut running = Running::default();
    assert_eq!(
        run(&mut running, "cargo test -q", true)
            .job
            .unwrap()
            .command,
        "cargo test -q"
    );
    assert!(run(&mut running, "cargo test -q", true).job.is_none());
    assert!(run(&mut running, "cargo build", false).job.is_none());
    assert!(
        running
            .command("cargo build", true, None, 9, false)
            .job
            .is_none()
    );
}
