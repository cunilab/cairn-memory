//! Checkout, outbox and hook journeys. Each test is one case from
//! `refrences-project/cairn-plans/v0117-usecases.md`.

mod common;

use axum::extract::Request;
use axum::middleware::Next;
use axum::response::IntoResponse;
use cairn_client::Config;
use cairn_server::{AppState, router};
use cairn_store::Store;
use cairn_store::testing::TestDb;
use common::{Agent, PASSWORD, checkout, command, device_token, web, with_stdin};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Output;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

fn require_db() {
    assert_eq!(
        std::env::var("CAIRN_TEST_REQUIRE_DB").ok().as_deref(),
        Some("1"),
        "CAIRN_TEST_REQUIRE_DB=1 is required for journey tests"
    );
    assert!(
        std::env::var("CAIRN_TEST_DATABASE_URL").is_ok(),
        "CAIRN_TEST_DATABASE_URL is required for journey tests"
    );
}

#[derive(Clone)]
struct Gate(Arc<AtomicBool>);

async fn gate_observe(
    axum::extract::State(gate): axum::extract::State<Gate>,
    request: Request,
    next: Next,
) -> axum::response::Response {
    if !gate.0.load(Ordering::SeqCst) && request.uri().path().ends_with("/observe") {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    next.run(request).await
}

/// The real server, with `/observe` refused until `open` is set. Dropping it stops the server.
struct Live {
    url: String,
    store: Store,
    open: Arc<AtomicBool>,
    handle: tokio::runtime::Handle,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Live {
    fn start() -> Option<Self> {
        let open = Arc::new(AtomicBool::new(false));
        let flag = open.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let thread = thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(async {
                let Some(db) = TestDb::new().await else {
                    sender.send(None).unwrap();
                    return;
                };
                let app = router(AppState::new(db.store.clone(), None)).layer(
                    axum::middleware::from_fn_with_state(Gate(flag), gate_observe),
                );
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let up = (
                    listener.local_addr().unwrap(),
                    db.store.clone(),
                    tokio::runtime::Handle::current(),
                );
                sender.send(Some(up)).unwrap();
                axum::serve(listener, app)
                    .with_graceful_shutdown(async {
                        let _ = stopped.await;
                    })
                    .await
                    .unwrap();
                db.finish().await;
            });
        });
        match receiver.recv().unwrap() {
            Some((addr, store, handle)) => Some(Self {
                url: format!("http://{addr}"),
                store,
                open,
                handle,
                stop: Some(stop),
                thread: Some(thread),
            }),
            None => {
                thread.join().unwrap();
                None
            }
        }
    }

    fn observations(&self) -> Vec<(String, Option<String>)> {
        self.handle.block_on(async {
            sqlx::query_as(
                "SELECT o.event_id, s.device_id FROM observations o
                 JOIN sessions s ON s.person_id = o.person_id AND s.session_id = o.session_id",
            )
            .fetch_all(self.store.pool())
            .await
            .unwrap()
        })
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn edit(home: &Path, repo: &Path, session: &str, tool_id: &str) -> Output {
    let payload = json!({
        "session_id": session,
        "cwd": repo,
        "tool_name": "Edit",
        "tool_input": {"file_path": "src/lease.rs", "old_string": "a", "new_string": tool_id},
        "tool_response": {"success": true},
        "tool_use_id": tool_id
    });
    let mut cmd = command(home);
    cmd.current_dir(repo)
        .args(["hook", "PostToolUse", "--agent", "claude", "--config"])
        .arg(home.join("cairn/config.json"));
    with_stdin(&mut cmd, &payload.to_string())
}

fn outbox_ids(home: &Path) -> Vec<String> {
    let path = home.join("cairn/outbox.json");
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    value["events"]
        .as_array()
        .map(|events| {
            events
                .iter()
                .filter_map(|event| event["event_id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn project_id(repo: &Path) -> String {
    let file = std::fs::read_to_string(repo.join(".cairn/project.json")).unwrap();
    serde_json::from_str::<Value>(&file).unwrap()["project_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn init_project(home: &Path, repo: &Path, args: &[&str]) {
    let output = command(home).current_dir(repo).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// D10-DEVICE-1. A's queued project captures stay A's. B does not replay them, and a denied token does not land as B.
#[test]
fn d10_device_1_queued_captures_never_replay_as_the_other_home() {
    require_db();
    let Some(live) = Live::start() else { return };
    let anonymous = web(&live.url, "none");
    let boot = anonymous
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": "device-owner@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let owner = web(&live.url, boot["token"].as_str().unwrap());
    let registered = owner
        .post("/cairn-memory/devices/register", &json!({"name": "home-a"}))
        .unwrap();
    let token_a = registered["token"].as_str().unwrap().to_owned();
    let device_a = registered["device"]["device_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let token_b = device_token(&owner, "home-b");
    let devices = owner.get("/cairn-memory/devices").unwrap();
    let device_b = devices
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "home-b")
        .unwrap()["device_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let home_a = Agent::setup("d10-device-a", &live.url, &token_a);
    let repo_a = checkout("d10-device-a-repo");
    init_project(&home_a.home, &repo_a, &["init", "E2E Journey"]);
    let project = project_id(&repo_a);
    std::fs::create_dir_all(repo_a.join("src")).unwrap();
    std::fs::write(repo_a.join("src/lease.rs"), "a\n").unwrap();

    let queued = edit(
        &home_a.home,
        &repo_a,
        "d10-device-day10",
        "edit-during-outage",
    );
    assert_eq!(queued.status.code(), Some(0), "{queued:?}");
    let queued_ids = outbox_ids(&home_a.home);
    assert_eq!(
        queued_ids.len(),
        1,
        "stderr {}",
        String::from_utf8_lossy(&queued.stderr)
    );
    let queued_text = std::fs::read_to_string(home_a.home.join("cairn/outbox.json")).unwrap();
    assert!(
        queued_text.contains(&project),
        "the queued capture is not the project: {queued_text}"
    );
    assert!(
        live.observations().is_empty(),
        "the outage delivered a capture"
    );

    let home_b = Agent::setup("d10-device-b", &live.url, &token_b);
    let repo_b = checkout("d10-device-b-repo");
    std::fs::create_dir_all(repo_b.join(".cairn")).unwrap();
    std::fs::copy(
        repo_a.join(".cairn/project.json"),
        repo_b.join(".cairn/project.json"),
    )
    .unwrap();
    init_project(&home_b.home, &repo_b, &["init"]);

    let rotated = owner
        .post(
            "/cairn-memory/devices/rotate",
            &json!({"device_id": device_a}),
        )
        .unwrap();
    let token_a_now = rotated["token"].as_str().unwrap().to_owned();
    assert_ne!(token_a_now, token_a);

    live.open.store(true, Ordering::SeqCst);
    let from_b = edit(
        &home_b.home,
        &repo_b,
        "d10-device-day10-b",
        "edit-from-home-b",
    );
    assert_eq!(from_b.status.code(), Some(0), "{from_b:?}");
    assert!(
        outbox_ids(&home_b.home).is_empty(),
        "B still has a queue: {}",
        String::from_utf8_lossy(&from_b.stderr)
    );
    for id in &queued_ids {
        assert!(!outbox_ids(&home_b.home).contains(id));
    }

    let denied = edit(
        &home_a.home,
        &repo_a,
        "d10-device-day10",
        "edit-with-old-token",
    );
    assert_eq!(denied.status.code(), Some(0), "{denied:?}");
    assert_eq!(
        outbox_ids(&home_a.home),
        queued_ids,
        "the denied replay dropped A's queue"
    );

    Config::new(&live.url, &token_a_now)
        .unwrap()
        .save(&home_a.home.join("cairn/config.json"))
        .unwrap();
    let resumed = edit(
        &home_a.home,
        &repo_a,
        "d10-device-day10-a2",
        "edit-after-rotate",
    );
    assert_eq!(resumed.status.code(), Some(0), "{resumed:?}");
    let still_queued =
        std::fs::read_to_string(home_a.home.join("cairn/outbox.json")).unwrap_or_default();
    assert!(
        still_queued.contains(&queued_ids[0]),
        "rotation replayed the old device file: {still_queued}"
    );

    let rows = live.observations();
    for id in &queued_ids {
        assert!(!rows.iter().any(|(event, _)| event == id), "{rows:?}");
    }
    let owners: Vec<&str> = rows
        .iter()
        .filter_map(|(_, device)| device.as_deref())
        .collect();
    assert!(owners.contains(&device_b.as_str()), "{rows:?}");
    assert!(owners.contains(&device_a.as_str()), "{rows:?}");
    assert!(
        owners
            .iter()
            .all(|device| *device == device_a || *device == device_b)
    );
}

/// D9-CHAT-2. After gateway setup, a fresh hook process briefs the joined chat without the identity pin.
/// The hook's chat brief drops the checkout project, so the project rule is absent.
#[test]
#[ignore = "BUG: D9-CHAT-2 restarted Hermes brief omits the project rule because chat context drops project_id"]
fn d9_chat_2_restarted_gateway_brief_omits_the_identity_pin() {
    require_db();
    let Some(server) = common::Server::start() else {
        return;
    };
    let anonymous = web(&server.url, "none");
    let boot = anonymous
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": "chat-owner@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let session = web(&server.url, boot["token"].as_str().unwrap());
    let token = device_token(&session, "gateway");
    let client = cairn_client::Client::new(Config::new(&server.url, &token).unwrap());
    let project = client
        .post(
            "/cairn-memory/projects/init",
            &json!({"repository": "local:e2e-journey", "name": "E2E Journey"}),
        )
        .unwrap()["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let _rule_id = client
        .post(
            "/cairn-memory/remember",
            &json!({
                "kind": "rule",
                "scope": "project",
                "title": "Kestrel project schedule",
                "summary": "Refresh the Kestrel schedule on the first day of the month.",
                "reason": "Shared reports read the monthly schedule.",
                "context": {"project_id": project}
            }),
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let pin = client
        .post(
            "/cairn-memory/remember",
            &json!({
                "kind": "fact",
                "scope": "personal",
                "title": "Private identity pin",
                "summary": "This pin is available only to the account owner.",
                "reason": "The account owner keeps this pin on their own identity.",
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
    let home = common::temp_dir("d9-chat-2");
    let profile = home.join("hermes-profile");
    let setup = || {
        let mut cmd = command(&home);
        cmd.env("HERMES_HOME", &profile).args([
            "setup",
            &server.url,
            "--agent",
            "hermes",
            "--gateway",
        ]);
        let output = with_stdin(&mut cmd, &token);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    setup();
    setup();
    let repo = checkout("d9-chat-2-repo");
    std::fs::create_dir_all(repo.join(".cairn")).unwrap();
    // The joined checkout carries the project that already holds the rule.
    std::fs::write(
        repo.join(".cairn/project.json"),
        json!({"project_id": project, "name": "E2E Journey"}).to_string(),
    )
    .unwrap();
    assert_eq!(project_id(&repo), project);

    let chat = json!({
        "platform": "matrix",
        "kind": "group",
        "chat_id_hash": "a".repeat(64)
    });
    let payload = json!({
        "session_id": format!("hchat_{}", "b".repeat(32)),
        "cwd": repo,
        "project_id": project,
        "chat_context": chat,
        "user_message": "hello"
    });
    let mut hook = command(&home);
    hook.current_dir(&repo)
        .args(["hook", "UserPromptSubmit", "--agent", "hermes", "--config"])
        .arg(home.join("cairn/config.json"));
    let output = with_stdin(&mut hook, &payload.to_string());
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("Kestrel project schedule"),
        "project rule missing from the restarted gateway brief: {text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !text.contains("Private identity pin"),
        "identity pin leaked into the chat brief: {text}"
    );
}
