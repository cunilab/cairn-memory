//! Cairn's own tokens in captured work, through the real hook: what the server stores.

mod common;

use common::{Agent, PASSWORD, Server, checkout, command, device_token, web, with_stdin};
use serde_json::{Value, json};

#[test]
fn a_captured_prompt_command_and_error_hide_cairns_tokens() {
    let Some(server) = Server::start() else {
        return;
    };
    let boot = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": "redact@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let owner = web(&server.url, boot["token"].as_str().unwrap());
    let agent = Agent::setup("redact", &server.url, &device_token(&owner, "laptop"));
    let repo = checkout("redact-repo");
    // Made up, in the shape of a real token.
    let secret = "0123456789abcdef".repeat(4);
    let (device, web_token) = (
        format!("cairn-device-{secret}"),
        format!("cairn-web-{secret}"),
    );
    let hook = |event: &str, mut payload: Value| {
        payload["session_id"] = json!("redact-session");
        payload["cwd"] = json!(repo);
        let mut cmd = command(&agent.home);
        cmd.current_dir(&repo)
            .args(["hook", event, "--agent", "claude", "--config"])
            .arg(agent.home.join("cairn/config.json"));
        let output = with_stdin(&mut cmd, &payload.to_string());
        assert!(output.status.success(), "{output:?}");
    };
    hook(
        "UserPromptSubmit",
        json!({"prompt": format!("Use {device} for the new laptop and then run the setup tests")}),
    );
    hook(
        "PostToolUse",
        json!({
            "tool_name": "Bash",
            "tool_use_id": "piped",
            "tool_input": {"command": format!("echo {device} | cairn setup https://cairn.example.test")},
            "tool_response": {"stdout": "", "stderr": ""}
        }),
    );
    // A failed command keeps the first line of its output.
    hook(
        "PostToolUse",
        json!({
            "tool_name": "Bash",
            "tool_use_id": "failed",
            "tool_input": {"command": "cairn doctor"},
            "tool_response": {"exit_code": 1, "stderr": format!("refused \"{web_token}\" and {device}")}
        }),
    );
    let rows: Vec<(String, String)> = server.block_on(async {
        sqlx::query_as("SELECT content, context::text FROM observations")
            .fetch_all(server.store.pool())
            .await
            .unwrap()
    });
    let stored: String = rows
        .iter()
        .map(|(content, context)| format!("{content}\n{context}\n"))
        .collect();
    assert!(
        stored.contains("echo [REDACTED] | cairn setup"),
        "the command is stored, without the token: {stored}"
    );
    assert!(stored.contains("Use [REDACTED] for"), "{stored}");
    assert!(
        stored.contains("refused \"[REDACTED]\" and [REDACTED]"),
        "the output line is stored, without the tokens: {stored}"
    );
    assert!(!stored.contains(&secret), "{stored}");
}
