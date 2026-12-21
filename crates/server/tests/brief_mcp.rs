//! A session id can reach both the MCP server (a brief at `initialize`) and a hook. The ledger
//! tells their briefs apart, so a retried first hook brief never repeats what MCP delivered.

mod common;
use common::App;
use serde_json::{Value, json};

const MCP: &str = "cairn/0.1.21 (mcp)";
const HOOK: &str = "cairn/0.1.21 (claude; hook)";

async fn rule(app: &App, device: &str, title: &str) -> String {
    let id = app
        .save(
            device,
            json!({"kind": "rule", "scope": "personal", "title": title,
                "summary": format!("{title} applies to every session."),
                "reason": "Brief delivery fixture."}),
        )
        .await;
    sqlx::query("UPDATE memories SET rank = 'normal' WHERE memory_id = $1")
        .bind(&id)
        .execute(app.db.store.pool())
        .await
        .unwrap();
    id
}

async fn brief(app: &App, device: &str, agent: &str, extra: Value) -> String {
    let mut body = json!({"session_id": "both", "extended_brief": true, "rules_space": true});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let (status, reply) = app
        .send_with(
            "POST",
            "session/brief",
            body,
            Some(device),
            &[("user-agent", agent)],
        )
        .await;
    assert_eq!(status, 200, "{reply}");
    reply["brief"].as_str().unwrap().to_owned()
}

async fn source(app: &App, id: &str) -> String {
    sqlx::query_scalar(
        "SELECT source FROM session_shown WHERE session_id = 'both' AND memory_id = $1",
    )
    .bind(id)
    .fetch_one(app.db.store.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn a_hook_brief_after_the_mcp_brief_repeats_nothing() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let first = rule(&app, &device, "Alpha policy").await;
    let mcp = brief(&app, &device, MCP, json!({})).await;
    assert!(mcp.contains(&first));
    assert_eq!(source(&app, &first).await, "brief_mcp");
    let second = rule(&app, &device, "Bravo policy").await;
    let hook = brief(&app, &device, HOOK, json!({})).await;
    assert!(!hook.contains(&first), "MCP already delivered it: {hook}");
    assert!(hook.contains(&second), "{hook}");
    assert_eq!(source(&app, &second).await, "brief");
    app.finish().await;
}

#[tokio::test]
async fn a_retried_hook_brief_leaves_out_what_mcp_delivered() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let delivered = rule(&app, &device, "Alpha policy").await;
    brief(&app, &device, MCP, json!({})).await;
    // The first hook brief never reached the server; a card saved since is new to the session.
    let later = rule(&app, &device, "Bravo policy").await;
    let retry = brief(&app, &device, HOOK, json!({"compact": true, "retry": true})).await;
    assert!(!retry.contains(&delivered), "MCP card repeated: {retry}");
    assert!(retry.contains(&later), "{retry}");
    app.finish().await;
}

#[tokio::test]
async fn a_retried_hook_brief_brings_back_what_an_earlier_hook_brief_reserved() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let by_mcp = rule(&app, &device, "Alpha policy").await;
    brief(&app, &device, MCP, json!({})).await;
    let by_hook = rule(&app, &device, "Bravo policy").await;
    // Committed on the server, never printed by the hook.
    let lost = brief(&app, &device, HOOK, json!({})).await;
    assert!(lost.contains(&by_hook));
    let retry = brief(&app, &device, HOOK, json!({"compact": true, "retry": true})).await;
    assert!(
        retry.contains(&by_hook),
        "the hook's card comes back: {retry}"
    );
    assert!(!retry.contains(&by_mcp), "{retry}");
    app.finish().await;
}

#[tokio::test]
async fn a_compaction_restore_still_repeats_every_card() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let by_mcp = rule(&app, &device, "Alpha policy").await;
    brief(&app, &device, MCP, json!({})).await;
    let by_hook = rule(&app, &device, "Bravo policy").await;
    brief(&app, &device, HOOK, json!({})).await;
    // Same request as the retry minus `retry`: the model lost its context, so both come back.
    let restored = brief(&app, &device, HOOK, json!({"compact": true})).await;
    assert!(
        restored.contains(&by_mcp) && restored.contains(&by_hook),
        "{restored}"
    );
    // `retry` from the MCP client is not honoured: the client kind decides, not the flag.
    let forged = brief(&app, &device, MCP, json!({"compact": true, "retry": true})).await;
    assert!(forged.contains(&by_mcp), "{forged}");
    app.finish().await;
}
