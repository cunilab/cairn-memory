//! Agent instructions over HTTP: the global texts, a project's override, who may change them, the
//! 600-byte cap, the audit trail, and the texts that ride with the session brief.

mod common;
use common::App;
use serde_json::{Value, json};

fn text(reply: &Value, field: &str) -> (String, String) {
    (
        reply[field]["text"].as_str().unwrap().to_owned(),
        reply[field]["source"].as_str().unwrap().to_owned(),
    )
}

#[tokio::test]
async fn web_chat_instruction_is_validated_and_delivered_only_to_chat() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let member = app.member(&admin, "member").await;
    let device = app.device(&member, "hermes").await;
    let default = cairn_core::instructions::DEFAULT_CHAT_INSTRUCTION;
    let key = "chat_instruction";
    let route = "agent-instructions";
    let start = app.get(route, &admin).await;
    assert_eq!(text(&start, key), (default.into(), "default".into()));
    assert!(default.len() <= start["max_bytes"].as_u64().unwrap() as usize);
    let edited = "Ask before sharing private details.";
    let change = json!({(key): format!("  {edited}  ")});
    for (token, expected) in [(&member, 403), (&device, 401)] {
        assert_eq!(
            app.send("POST", route, change.clone(), Some(token)).await.0,
            expected
        );
    }
    for invalid in ["é".repeat(301), "invalid\0text".into()] {
        assert_eq!(
            app.send("POST", route, json!({(key): invalid}), Some(&admin))
                .await
                .0,
            400
        );
    }
    let set = app.post(route, change, &admin).await;
    assert_eq!(text(&set, key), (edited.into(), "global".into()));
    let brief = app.post("session/brief", json!({
        "session_id": format!("hchat_{}", "a".repeat(32)),
        "context": {"chat": {"platform": "slack", "kind": "group", "chat_id_hash": "b".repeat(64)}}
    }), &device).await;
    assert_eq!(brief["instructions"], json!({(key): edited}));
    let cli = app
        .post(
            "session/brief",
            json!({"session_id": "plain-session"}),
            &device,
        )
        .await;
    assert!(cli["instructions"][key].is_null());
    let cleared = app.post(route, json!({(key): ""}), &admin).await;
    assert_eq!(text(&cleared, key), (default.into(), "default".into()));
    app.db.finish().await;
}

#[tokio::test]
async fn global_texts_default_set_cap_clear_and_audit() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let member = app.member(&admin, "member").await;
    let device = app.device(&member, "laptop").await;

    // Anyone signed in reads them; nothing is set, so the built-in text applies.
    for token in [&member, &device] {
        let start = app.get("agent-instructions", token).await;
        assert_eq!(text(&start, "session_instruction").1, "default");
        assert_eq!(
            text(&start, "session_instruction").0,
            cairn_core::instructions::DEFAULT_SESSION_INSTRUCTION
        );
        assert_eq!(start["session_instruction"]["own"], Value::Null);
        assert_eq!(start["max_bytes"], 600);
        assert!(text(&start, "stop_nudge").0.contains("{files}"));
    }

    // Only an admin web session writes: a member gets 403, a device token the sign-in code.
    let change = json!({"session_instruction": "Use Cairn first."});
    let (status, _) = app
        .send("POST", "agent-instructions", change.clone(), Some(&member))
        .await;
    assert_eq!(status, 403);
    let (status, body) = app
        .send("POST", "agent-instructions", change.clone(), Some(&device))
        .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (401, Some("session_required"))
    );

    // 600 bytes pass, 601 are refused with a clear message and nothing is stored.
    let (status, body) = app
        .send(
            "POST",
            "agent-instructions",
            json!({"stop_nudge": "x".repeat(601)}),
            Some(&admin),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("stop_nudge is 601 bytes; the limit is 600"),
        "{body}"
    );
    let now = app
        .post(
            "agent-instructions",
            json!({"stop_nudge": "y".repeat(600)}),
            &admin,
        )
        .await;
    assert_eq!(text(&now, "stop_nudge").1, "global");

    // Set, read by a member, change again, then clear: back to the built-in text.
    let set = app.post("agent-instructions", change, &admin).await;
    assert_eq!(
        text(&set, "session_instruction"),
        ("Use Cairn first.".into(), "global".into())
    );
    let seen = app.get("agent-instructions", &member).await;
    assert_eq!(text(&seen, "session_instruction").0, "Use Cairn first.");
    app.post(
        "agent-instructions",
        json!({"session_instruction": "Search before you edit."}),
        &admin,
    )
    .await;
    let cleared = app
        .post(
            "agent-instructions",
            json!({"session_instruction": "  ", "stop_nudge": ""}),
            &admin,
        )
        .await;
    assert_eq!(text(&cleared, "session_instruction").1, "default");
    assert_eq!(text(&cleared, "stop_nudge").1, "default");
    assert_eq!(cleared["session_instruction"]["own"], Value::Null);

    // Every change left an audit event with the old and the new text; an unchanged save left none.
    app.post(
        "agent-instructions",
        json!({"session_instruction": ""}),
        &admin,
    )
    .await;
    let audit = app.get("auth/audit?limit=50", &admin).await;
    let changes: Vec<&Value> = audit
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| {
            e["action"] == "agent_instructions_changed"
                && e["metadata"]["field"] == "session_instruction"
        })
        .collect();
    assert_eq!(changes.len(), 3, "{audit}");
    // Events of one second have no fixed order, so compare as a set.
    let mut pairs: Vec<(String, String)> = changes
        .iter()
        .map(|e| {
            assert_eq!(e["metadata"]["scope"], "global");
            (
                e["metadata"]["old"].as_str().unwrap().to_owned(),
                e["metadata"]["new"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    pairs.sort();
    let expected = [
        ("", "Use Cairn first."),
        ("Search before you edit.", ""),
        ("Use Cairn first.", "Search before you edit."),
    ];
    assert_eq!(pairs, expected.map(|(a, b)| (a.to_owned(), b.to_owned())));
    app.finish().await;
}

#[tokio::test]
async fn a_project_override_wins_and_clearing_falls_back_to_the_global_text() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let owner = app.member(&admin, "owner").await;
    let other = app.member(&admin, "other").await;
    let stranger = app.member(&admin, "stranger").await;
    let owner_device = app.device(&owner, "owner-laptop").await;
    let other_device = app.device(&other, "other-laptop").await;
    let stranger_device = app.device(&stranger, "stranger-laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "github.com/acme/widgets", "name": "Widgets"}),
            &owner_device,
        )
        .await;
    let id = project["project_id"].as_str().unwrap().to_owned();
    app.post(
        "projects/init",
        json!({"project_id": id, "repository": "x", "name": "Widgets"}),
        &other_device,
    )
    .await;
    let path = format!("projects/{id}/agent-instructions");
    let brief = |token: String| {
        let (app, id) = (&app, id.clone());
        async move {
            app.post(
                "session/brief",
                json!({"session_id": "s1", "context": {"project_id": id, "repository": "x"}}),
                &token,
            )
            .await
        }
    };

    app.post(
        "agent-instructions",
        json!({"session_instruction": "Global line."}),
        &admin,
    )
    .await;
    // No override yet: the project shows the global text, with the built-in one for the other field.
    let start = app.get(&path, &owner).await;
    assert_eq!(
        text(&start, "session_instruction"),
        ("Global line.".into(), "global".into())
    );
    assert_eq!(text(&start, "stop_nudge").1, "default");
    assert_eq!(start["session_instruction"]["own"], Value::Null);

    // Members read, only the owner (or an admin) writes; a stranger does not even see the project.
    assert_eq!(
        app.send("GET", &path, json!(null), Some(&other)).await.0,
        200
    );
    let (status, body) = app
        .send(
            "POST",
            &path,
            json!({"session_instruction": "Hijack."}),
            Some(&other),
        )
        .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(
        app.send("GET", &path, json!(null), Some(&stranger)).await.0,
        404
    );
    assert_eq!(
        app.send("POST", &path, json!({"stop_nudge": "x"}), Some(&stranger))
            .await
            .0,
        403,
        "a stranger is refused like any non-owner"
    );
    assert_eq!(
        app.send(
            "POST",
            &path,
            json!({"stop_nudge": "x"}),
            Some(&owner_device)
        )
        .await
        .0,
        401
    );
    let (status, body) = app
        .send(
            "POST",
            &path,
            json!({"stop_nudge": "z".repeat(601)}),
            Some(&owner),
        )
        .await;
    assert_eq!(status, 400, "{body}");

    // The override wins, field by field, and rides with the brief for a member only.
    let set = app
        .post(
            &path,
            json!({"session_instruction": "Widgets: search Cairn."}),
            &owner,
        )
        .await;
    assert_eq!(
        text(&set, "session_instruction"),
        ("Widgets: search Cairn.".into(), "project".into())
    );
    assert_eq!(set["session_instruction"]["inherited"], "Global line.");
    assert_eq!(text(&set, "stop_nudge").1, "default");
    let member_brief = brief(other_device.clone()).await;
    assert_eq!(
        member_brief["instructions"]["session_instruction"],
        "Widgets: search Cairn."
    );
    assert!(
        member_brief["instructions"]["stop_nudge"]
            .as_str()
            .unwrap()
            .contains("{files}")
    );
    let outsider = brief(stranger_device).await;
    assert_eq!(
        outsider["instructions"]["session_instruction"], "Global line.",
        "an override is for members"
    );

    // Clearing the override falls back to the global text, then to the default.
    let cleared = app
        .post(&path, json!({"session_instruction": ""}), &owner)
        .await;
    assert_eq!(
        text(&cleared, "session_instruction"),
        ("Global line.".into(), "global".into())
    );
    assert_eq!(
        brief(owner_device.clone()).await["instructions"]["session_instruction"],
        "Global line."
    );
    app.post(
        "agent-instructions",
        json!({"session_instruction": ""}),
        &admin,
    )
    .await;
    let again = app.get(&path, &owner).await;
    assert_eq!(text(&again, "session_instruction").1, "default");

    // An admin who is not a member can change it; the change is in the audit of whoever made it.
    let by_admin = app
        .post(
            &path,
            json!({"stop_nudge": "Admin says: save. {files}"}),
            &admin,
        )
        .await;
    assert_eq!(
        text(&by_admin, "stop_nudge"),
        ("Admin says: save. {files}".into(), "project".into())
    );
    let audit = app.get("auth/audit?limit=50", &owner).await;
    let mine: Vec<&Value> = audit
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["action"] == "agent_instructions_changed")
        .collect();
    assert_eq!(mine.len(), 2, "set and clear by the owner: {audit}");
    for event in &mine {
        assert_eq!(event["subject_id"], id.as_str());
        assert_eq!(event["metadata"]["scope"], "project");
        assert_eq!(event["metadata"]["field"], "session_instruction");
    }
    let mut pairs: Vec<(Value, Value)> = mine
        .iter()
        .map(|e| (e["metadata"]["old"].clone(), e["metadata"]["new"].clone()))
        .collect();
    pairs.sort_by_key(|(old, _)| old.as_str().unwrap().len());
    assert_eq!(
        pairs,
        [
            (json!(""), json!("Widgets: search Cairn.")),
            (json!("Widgets: search Cairn."), json!(""))
        ]
    );
    app.finish().await;
}

/// `off` is a stored stop text, not a clear. A project sentence beats a global `off`.
#[tokio::test]
async fn off_disables_the_ask() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let owner = app.member(&admin, "owner").await;
    let device = app.device(&owner, "laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "github.com/acme/widgets", "name": "Widgets"}),
            &device,
        )
        .await;
    let id = project["project_id"].as_str().unwrap();
    let path = format!("projects/{id}/agent-instructions");
    let brief = |session: &str| {
        app.post(
            "session/brief",
            json!({"session_id": session, "context": {"project_id": id, "repository": "github.com/acme/widgets"}}),
            &device,
        )
    };

    let set = app.post(&path, json!({"stop_nudge": "off"}), &owner).await;
    assert_eq!(text(&set, "stop_nudge"), ("off".into(), "project".into()));
    assert_eq!(brief("s-off").await["instructions"]["stop_nudge"], "off");

    app.post("agent-instructions", json!({"stop_nudge": "off"}), &admin)
        .await;
    let project_text = "Project text wins. {files}";
    let won = app
        .post(&path, json!({"stop_nudge": project_text}), &owner)
        .await;
    assert_eq!(
        text(&won, "stop_nudge"),
        (project_text.into(), "project".into())
    );
    assert_eq!(
        brief("s-project").await["instructions"]["stop_nudge"],
        project_text
    );
    app.finish().await;
}

fn update_line(client: &str, server: &str) -> String {
    format!("Cairn {client} is older than the server {server}. Ask the user to run cairn update.")
}

async fn brief_as(app: &App, device: &str, body: Value, user_agent: Option<&str>) -> Value {
    let headers: Vec<(&str, &str)> = user_agent
        .map(|agent| vec![("user-agent", agent)])
        .unwrap_or_default();
    let (status, reply) = app
        .send_with("POST", "session/brief", body, Some(device), &headers)
        .await;
    assert_eq!(status, 200, "{reply}");
    reply
}

#[tokio::test]
async fn an_older_hook_is_told_to_ask_for_cairn_update() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let server = cairn_server::VERSION;
    let base = cairn_core::instructions::DEFAULT_SESSION_INSTRUCTION;
    let body = json!({"session_id": "upd"});
    let line = update_line("0.0.1", server);

    let old = brief_as(
        &app,
        &device,
        body.clone(),
        Some("cairn/0.0.1 (claude; hook)"),
    )
    .await;
    assert_eq!(
        old["instructions"]["session_instruction"].as_str().unwrap(),
        format!("{base} {line}")
    );

    let same_ua = format!("cairn/{server} (claude; hook)");
    let same = brief_as(&app, &device, body.clone(), Some(&same_ua)).await;
    assert_eq!(old["brief"], same["brief"]);
    assert_eq!(
        old["instructions"]["stop_nudge"],
        same["instructions"]["stop_nudge"]
    );
    assert_eq!(same["instructions"]["session_instruction"], base);

    let unchanged = [
        "cairn/999.0.0 (claude; hook)".to_owned(),
        "cairn/0.0.1 (claude; mcp)".to_owned(),
        "cairn/0.0.1 (claude; cli)".to_owned(),
        "cairn/0.0.1 (hermes; hook)".to_owned(),
        "curl/8.0".to_owned(),
        "cairn/not.a.version (claude; hook)".to_owned(),
    ];
    for ua in &unchanged {
        let reply = brief_as(&app, &device, body.clone(), Some(ua)).await;
        assert_eq!(reply["instructions"]["session_instruction"], base, "{ua}");
    }
    let missing = brief_as(&app, &device, body.clone(), None).await;
    assert_eq!(missing["instructions"]["session_instruction"], base);

    let suffix = "0.0.1-dev";
    let suffix_ua = format!("cairn/{suffix} (claude; hook)");
    let suffixed = brief_as(&app, &device, body.clone(), Some(&suffix_ua)).await;
    assert!(
        cairn_core::account::version_older(suffix, server),
        "0.0.1-dev must follow version_older against {server}"
    );
    assert_eq!(
        suffixed["instructions"]["session_instruction"]
            .as_str()
            .unwrap(),
        format!("{base} {}", update_line(suffix, server))
    );

    let chat = brief_as(
        &app,
        &device,
        json!({
            "session_id": format!("hchat_{}", "c".repeat(32)),
            "context": {"chat": {"platform": "slack", "kind": "group", "chat_id_hash": "d".repeat(64)}}
        }),
        Some("cairn/0.0.1 (claude; hook)"),
    )
    .await;
    assert!(chat["instructions"]["session_instruction"].is_null());
    assert_eq!(
        chat["instructions"]["chat_instruction"],
        cairn_core::instructions::DEFAULT_CHAT_INSTRUCTION
    );

    let overhead = 1 + line.len();
    let ascii = "a".repeat(600 - overhead + 1);
    assert!(ascii.len() <= 600 && ascii.len() + overhead > 600);
    app.post(
        "agent-instructions",
        json!({"session_instruction": ascii}),
        &admin,
    )
    .await;
    let long = brief_as(
        &app,
        &device,
        body.clone(),
        Some("cairn/0.0.1 (claude; hook)"),
    )
    .await;
    assert_eq!(long["instructions"]["session_instruction"], ascii);

    let marks = (600 - overhead) / 2 + 1;
    let multi = "é".repeat(marks);
    assert!(multi.len() <= 600);
    assert!(multi.len() + overhead > 600);
    assert!(multi.chars().count() + overhead <= 600);
    app.post(
        "agent-instructions",
        json!({"session_instruction": multi}),
        &admin,
    )
    .await;
    let wide = brief_as(&app, &device, body, Some("cairn/0.0.1 (claude; hook)")).await;
    assert_eq!(wide["instructions"]["session_instruction"], multi);
    app.finish().await;
}

#[tokio::test]
async fn older_mcp_and_hermes_get_update_reminders_on_their_startup_surfaces() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let server = cairn_server::VERSION;
    let base = cairn_core::instructions::DEFAULT_SESSION_INSTRUCTION;
    let line = update_line("0.1.19", server);

    for version in ["0.1.19", server] {
        let old = version != server;
        let mcp_ua = format!("cairn/{version} (mcp)");
        let mcp = brief_as(
            &app,
            &device,
            json!({"session_id": "mcp-only", "extended_brief": true}),
            Some(&mcp_ua),
        )
        .await;
        assert_eq!(
            mcp["brief"].as_str().unwrap().matches(&line).count(),
            usize::from(old)
        );
        assert_eq!(mcp["instructions"]["session_instruction"], base);

        let hermes_ua = format!("cairn/{version} (hermes; hook)");
        let expected = |text: &str| {
            if old {
                format!("{text} {line}")
            } else {
                text.to_owned()
            }
        };
        let (status, provider) = app
            .send_with(
                "GET",
                "agent-instructions",
                Value::Null,
                Some(&device),
                &[("user-agent", &hermes_ua)],
            )
            .await;
        assert_eq!(status, 200, "{provider}");
        assert_eq!(provider["session_instruction"]["text"], expected(base));
        assert_eq!(
            provider["chat_instruction"]["text"],
            cairn_core::instructions::DEFAULT_CHAT_INSTRUCTION
        );
        let chat = brief_as(
            &app,
            &device,
            json!({
                "session_id": format!("hchat_{}", "c".repeat(32)),
                "context": {"chat": {"platform": "slack", "kind": "group", "chat_id_hash": "d".repeat(64)}}
            }),
            Some(&hermes_ua),
        )
        .await;
        assert_eq!(
            chat["brief"].as_str().unwrap().matches(&line).count(),
            usize::from(old)
        );

        let project_provider = brief_as(&app, &device, json!({}), Some(&hermes_ua)).await;
        assert_eq!(
            project_provider["instructions"]["session_instruction"],
            expected(base)
        );
        let prompt = brief_as(
            &app,
            &device,
            json!({"session_id": "provider"}),
            Some(&hermes_ua),
        )
        .await;
        assert_eq!(prompt["instructions"]["session_instruction"], base);
    }
    app.finish().await;
}
