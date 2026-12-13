//! Batch E. Correction openings in the initial task and later prompts.

use super::common::{Agent, PASSWORD, checkout, device_token, web};
use super::{hook_at, require_db};
use serde_json::{Value, json};

fn reason(output: &std::process::Output) -> String {
    let text = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|value| value["reason"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn journey(label: &str) -> (super::common::Server, Agent, std::path::PathBuf) {
    let server = super::common::Server::start().expect("database");
    let boot = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": format!("{label}@example.test"), "password": PASSWORD}),
        )
        .unwrap();
    let token = device_token(&web(&server.url, boot["token"].as_str().unwrap()), "laptop");
    let home = Agent::setup(label, &server.url, &token);
    let repo = checkout(&format!("{label}-repo"));
    let init = super::command(&home.home)
        .current_dir(&repo)
        .args(["init", "E2E Journey"])
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    (server, home, repo)
}

/// D19-EDIT-1. A leading bullet is allowed after the initial task.
#[test]
fn d19_edit_1_bullet_counts_after_the_initial_task() {
    require_db();
    let line = "- Never change the fixture";
    let (_server, home, repo) = journey("d19-edit-1");
    hook_at(
        &home.home,
        &repo,
        "claude",
        "UserPromptSubmit",
        "d19-edit-1",
        json!({"prompt": line}),
    );
    let stop = hook_at(&home.home, &repo, "claude", "Stop", "d19-edit-1", json!({}));
    assert!(reason(&stop).is_empty(), "the initial task is skipped");
    hook_at(
        &home.home,
        &repo,
        "claude",
        "UserPromptSubmit",
        "d19-edit-1",
        json!({"prompt": "- Never change the snapshot"}),
    );
    let stop = hook_at(&home.home, &repo, "claude", "Stop", "d19-edit-1", json!({}));
    let quoted = reason(&stop);
    assert!(
        quoted.contains("(\"Never change the snapshot\")"),
        "{quoted}"
    );
}

/// D19-EDIT-8. An Indonesian correction can be the first correction of the turn.
#[test]
fn d19_edit_8_indonesian_prefix_counts() {
    require_db();
    let (_server, home, repo) = journey("d19-edit-8");
    hook_at(
        &home.home,
        &repo,
        "claude",
        "UserPromptSubmit",
        "d19-edit-8",
        json!({"prompt": "Prepare the fixture notes"}),
    );
    hook_at(
        &home.home,
        &repo,
        "claude",
        "UserPromptSubmit",
        "d19-edit-8",
        json!({"prompt": "Jangan ubah migrasi\ndont hapus bukti"}),
    );
    let stop = hook_at(&home.home, &repo, "claude", "Stop", "d19-edit-8", json!({}));
    let quoted = reason(&stop);
    assert!(quoted.contains("Jangan ubah migrasi"), "{quoted}");
    assert!(!quoted.contains("dont hapus bukti"), "{quoted}");
}
