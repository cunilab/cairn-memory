//! The recall routes pass the current hook's agent and command fact through.

mod common;
use common::App;
use serde_json::{Value, json};

async fn post_as(
    app: &App,
    path: &str,
    body: Value,
    token: &str,
    user_agent: Option<&str>,
) -> (u16, Value) {
    let headers: Vec<(&str, &str)> = user_agent
        .map(|agent| vec![("user-agent", agent)])
        .unwrap_or_default();
    app.send_with("POST", path, body, Some(token), &headers)
        .await
}

fn hook(agent: &str) -> String {
    format!("cairn/0.1.17 ({agent}; hook)")
}

#[tokio::test]
async fn automatic_recall_uses_hook_agent_and_command_fact() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("applies-http").await;
    let device = app.device(&admin, "laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "local:applies-http", "name": "E2E applies"}),
            &device,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let body = |title: &str, kind: &str, applies_when: Value, extra: Value| {
        let mut body = json!({
            "kind": kind,
            "scope": "project",
            "title": title,
            "summary": format!("{title} is recorded for this project."),
            "reason": "The selector is part of the recall contract.",
            "applies_when": applies_when,
            "context": {"project_id": project}
        });
        if kind == "gotcha" {
            body["fields"] = json!({"symptom": "the build stops", "cause": "a stale lock", "fix": "clear the lock"});
        }
        if kind == "fact" {
            body["fields"] = json!({"source": "the topic fixture"});
        }
        if let Some(context) = extra.as_object() {
            for (key, value) in context {
                body["context"][key] = value.clone();
            }
        }
        body
    };
    let rule = app
        .save(
            &device,
            body(
                "Keep grok quartz isolation",
                "rule",
                json!({"agents": ["grok"]}),
                json!({}),
            ),
        )
        .await;
    let gotcha = app
        .save(
            &device,
            body(
                "Retry the cargo quartz build",
                "gotcha",
                json!({"commands": ["cargo test"]}),
                json!({"commands": ["cargo test"]}),
            ),
        )
        .await;
    let note = app
        .save(
            &device,
            body(
                "Read the apply quartz file",
                "fact",
                json!({"paths": ["src/a.rs"], "agents": ["grok"]}),
                json!({"files": ["src/a.rs"]}),
            ),
        )
        .await;

    let prompt = |session: &str| {
        json!({
            "session_id": session,
            "prompt": "Please keep grok quartz isolation",
            "context": {"project_id": project}
        })
    };
    let grok = hook("grok");
    let codex = hook("codex");
    let mcp = "cairn/0.1.17 (grok; mcp)".to_owned();
    let matched = post_as(
        &app,
        "session/prompt-recall",
        prompt("http-prompt-grok"),
        &device,
        Some(&grok),
    )
    .await;
    assert_eq!(matched.0, 200, "{:?}", matched.1);
    assert!(
        matched.1["text"].as_str().unwrap().contains("grok quartz"),
        "{:?}",
        matched.1
    );
    for (session, agent) in [
        ("http-prompt-codex", Some(codex.as_str())),
        ("http-prompt-mcp", Some(mcp.as_str())),
        ("http-prompt-none", None),
    ] {
        let reply = post_as(
            &app,
            "session/prompt-recall",
            prompt(session),
            &device,
            agent,
        )
        .await;
        assert_eq!(reply.0, 200, "{agent:?} {:?}", reply.1);
        assert!(
            reply.1["text"].as_str().unwrap().is_empty(),
            "{agent:?} {:?}",
            reply.1
        );
    }

    let command = json!({
        "session_id": "http-command",
        "project_id": project,
        "command": "cargo test",
        "command_fact": "cargo   test -p a"
    });
    let warned = post_as(
        &app,
        "session/command-recall",
        command,
        &device,
        Some(&grok),
    )
    .await;
    assert_eq!(warned.0, 200, "{:?}", warned.1);
    assert!(
        warned.1["text"].as_str().unwrap().contains("cargo quartz"),
        "{:?}",
        warned.1
    );
    let without_fact = post_as(
        &app,
        "session/command-recall",
        json!({
            "session_id": "http-command-plain",
            "project_id": project,
            "command": "cargo test"
        }),
        &device,
        Some(&grok),
    )
    .await;
    assert_eq!(without_fact.0, 200, "{:?}", without_fact.1);
    assert!(without_fact.1["text"].as_str().unwrap().is_empty());
    let too_long = post_as(
        &app,
        "session/command-recall",
        json!({
            "session_id": "http-command-long",
            "project_id": project,
            "command": "cargo test",
            "command_fact": "c".repeat(801)
        }),
        &device,
        Some(&grok),
    )
    .await;
    assert_eq!(too_long.0, 400, "{:?}", too_long.1);

    let topic = |session: &str| json!({"path": "src/a.rs", "session_id": session, "context": {"project_id": project}});
    let notes = post_as(
        &app,
        "session/topic",
        topic("http-topic-grok"),
        &device,
        Some(&grok),
    )
    .await;
    assert_eq!(notes.0, 200, "{:?}", notes.1);
    let ids = notes.1["notes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|note| note["id"].as_str())
        .collect::<Vec<_>>();
    assert!(ids.contains(&note.as_str()), "{:?}", notes.1);
    let other_agent = post_as(
        &app,
        "session/topic",
        topic("http-topic-codex"),
        &device,
        Some(&codex),
    )
    .await;
    assert_eq!(other_agent.0, 200, "{:?}", other_agent.1);
    assert!(
        other_agent.1["notes"].as_array().unwrap().is_empty(),
        "{:?}",
        other_agent.1
    );
    let _ = (rule, gotcha);
    app.finish().await;
}
