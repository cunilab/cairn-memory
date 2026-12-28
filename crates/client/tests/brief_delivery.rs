//! A session brief the server answered but the session never saw (the host killed the hook, or the
//! hook's budget cut the request after the server committed) must not leave the next brief empty.
//! The real hook binary against the real store: a fake server keeps no "shown" ledger.

mod common;

use common::*;
use serde_json::{Value, json};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

struct World {
    server: Server,
    agent: Agent,
    repo: std::path::PathBuf,
    stall: Stall,
}

fn hook_command(world: &World, event: &str) -> Command {
    let mut cmd = command(&world.agent.home);
    cmd.current_dir(&world.repo)
        .args(["hook", event, "--agent", "claude", "--config"])
        .arg(world.agent.home.join("cairn/config.json"));
    cmd
}

fn payload(world: &World, session: &str, extra: Value) -> Value {
    let mut payload = json!({"session_id": session, "cwd": world.repo});
    payload
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().cloned().unwrap_or_default());
    payload
}

fn hook(world: &World, event: &str, session: &str, extra: Value) -> Output {
    let payload = payload(world, session, extra);
    with_stdin(&mut hook_command(world, event), &payload.to_string())
}

/// A hook whose host limit is `limit_ms`, so the budget cuts a slow request early.
fn hook_within(world: &World, session: &str, extra: Value, limit_ms: &str) -> Output {
    let payload = payload(world, session, extra);
    let mut cmd = hook_command(world, "UserPromptSubmit");
    cmd.env("CAIRN_TEST_RECALL_TIMEOUT_MS", limit_ms);
    with_stdin(&mut cmd, &payload.to_string())
}

fn injected(output: &Output) -> String {
    serde_json::from_str::<Value>(&String::from_utf8_lossy(&output.stdout))
        .ok()
        .and_then(|value| {
            value["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

/// A project with a pinned fact, a rule and a handoff from an earlier session of the same checkout.
/// The handoff is there to show that a session start leaves it out.
fn world(name: &str) -> World {
    let stall = Stall::default();
    let server = Server::start_with(stall.clone()).expect("database");
    let anonymous = web(&server.url, "none");
    let boot = anonymous
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": format!("{name}@example.test"), "password": PASSWORD}),
        )
        .unwrap();
    let session = web(&server.url, boot["token"].as_str().unwrap());
    let person = session.get("/cairn-memory/auth/me").unwrap()["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let token = device_token(&session, "laptop");
    let agent = Agent::setup(name, &server.url, &token);
    common::drain_outbox(&agent.home);
    let repo = checkout(&format!("{name}-repo"));
    let init = agent.run_in(&repo, &["init", "Brief Delivery"]);
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let project = json!({"project_id": serde_json::from_str::<Value>(
        &std::fs::read_to_string(repo.join(".cairn/project.json")).unwrap()
    ).unwrap()["project_id"]});
    let client = web(&server.url, &token);
    client
        .post(
            "/cairn-memory/remember",
            &json!({
                "kind": "rule",
                "scope": "project",
                "title": "Quartz release rule",
                "summary": "Tag the quartz release only after the harbor tests pass.",
                "reason": "A tag cannot be moved once it is published.",
                "context": project
            }),
        )
        .unwrap();
    let pin = client
        .post(
            "/cairn-memory/remember",
            &json!({
                "kind": "fact",
                "scope": "personal",
                "title": "Amber pinned fact",
                "summary": "The amber build box is the only one that signs releases.",
                "reason": "The owner keeps this on their own identity.",
                "fields": {"source": "the owner"}
            }),
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    session
        .post(
            &format!("/cairn-memory/memories/{pin}/pin"),
            &json!({"pinned": true}),
        )
        .unwrap();
    let world = World {
        server,
        agent,
        repo,
        stall,
    };
    // The handoff of an earlier session in this checkout.
    hook(
        &world,
        "UserPromptSubmit",
        "earlier",
        json!({"prompt": "Prepare the cobalt harbor notes"}),
    );
    hook(
        &world,
        "PostToolUse",
        "earlier",
        json!({
            "tool_name": "Edit",
            "tool_input": {"file_path": "src/harbor.rs", "old_string": "a", "new_string": "b"},
            "tool_response": {"success": true},
            "tool_use_id": "earlier-edit"
        }),
    );
    hook(
        &world,
        "Stop",
        "earlier",
        json!({"stop_hook_active": true, "last_assistant_message": "Done.\nNext: publish the cobalt harbor notes"}),
    );
    hook(&world, "SessionEnd", "earlier", json!({}));
    world.server.distill(&person, "earlier");
    world
}

fn shown(world: &World, session: &str) -> i64 {
    world.server.block_on(async {
        sqlx::query_scalar(
            "SELECT count(*) FROM session_shown WHERE session_id = $1 AND source = 'brief'",
        )
        .bind(session)
        .fetch_one(world.server.store.pool())
        .await
        .unwrap()
    })
}

fn stall(world: &World, suffix: &str, hold: Option<Duration>) {
    *world.stall.lock().unwrap() = hold.map(|hold| (suffix.to_owned(), hold));
}

fn assert_full_brief(brief: &str) {
    for needle in ["Amber pinned fact", "Quartz release rule"] {
        assert!(brief.contains(needle), "{needle} is missing: {brief}");
    }
    assert!(
        !brief.contains("publish the cobalt harbor notes"),
        "a session start lists no handoff: {brief}"
    );
}

fn first_prompt() -> Value {
    json!({"prompt": "Please explain the harbor queue"})
}

#[test]
fn a_brief_cut_by_the_budget_after_the_server_answered_does_not_empty_the_next_brief() {
    let world = world("brief-cut");
    stall(&world, "/session/brief", Some(Duration::from_secs(4)));
    // The hook keeps 1.05 s of the host limit for a cold launch and its exit; 2.5 s leaves it a request.
    let first = hook_within(&world, "s1", first_prompt(), "2500");
    assert!(first.status.success());
    assert!(
        shown(&world, "s1") > 0,
        "the server committed the brief before the client gave up"
    );
    assert!(
        !injected(&first).contains("Amber pinned fact"),
        "the session must not have seen the brief: {}",
        injected(&first)
    );
    stall(&world, "/session/brief", None);
    let _ = std::fs::remove_file(world.agent.home.join("cairn/server-down.json"));
    let next = hook(&world, "UserPromptSubmit", "s1", first_prompt());
    assert_full_brief(&injected(&next));
}

#[test]
fn a_killed_prompt_hook_does_not_empty_the_next_brief() {
    let world = world("brief-killed");
    stall(
        &world,
        "/session/prompt-recall",
        Some(Duration::from_secs(30)),
    );
    let payload = payload(&world, "s1", first_prompt());
    let mut cmd = hook_command(&world, "UserPromptSubmit");
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        &mut child.stdin.take().unwrap(),
        format!("{payload}\n").as_bytes(),
    )
    .unwrap();
    let started = Instant::now();
    while shown(&world, "s1") == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the brief never reached the server"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // The server has answered and committed the brief: the host kills the hook now.
    std::thread::sleep(Duration::from_millis(300));
    child.kill().unwrap();
    child.wait().unwrap();
    stall(&world, "/session/prompt-recall", None);
    let _ = std::fs::remove_file(world.agent.home.join("cairn/server-down.json"));
    let next = hook(&world, "UserPromptSubmit", "s1", first_prompt());
    assert_full_brief(&injected(&next));
}
