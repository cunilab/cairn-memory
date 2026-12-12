//! Agent creates of kind `preference` are refused. A strict import still restores one.

mod common;

use common::App;
use serde_json::json;

const MESSAGE: &str = "Use kind=rule and scope=personal. Put an example in detail.";

fn preference(reason: &str, example: Option<&str>) -> serde_json::Value {
    let mut body = json!({
        "kind": "preference",
        "scope": "personal",
        "title": "Short review notes",
        "summary": "The user prefers short review notes with specific examples.",
        "reason": reason
    });
    if let Some(example) = example {
        body["fields"] = json!({"example": example});
    }
    body
}

fn rule() -> serde_json::Value {
    json!({
        "kind": "rule",
        "scope": "personal",
        "title": "Keep the queue visible",
        "summary": "Show the queue when reviewing worker health.",
        "reason": "Operators spot blocked work in that view."
    })
}

#[tokio::test]
async fn preference_create_rejected_single_and_batch() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("preference-owner").await;
    let device = app.device(&owner, "preference-agent").await;
    let count = || async { app.get("memories", &owner).await.as_array().unwrap().len() };

    for body in [
        preference("Examples make findings easier to act on.", None),
        preference("", None),
        preference("", Some("Ask before replacing a provider in the review.")),
    ] {
        let (status, reply) = app.send("POST", "remember", body, Some(&device)).await;
        assert_eq!(status, 400, "{reply}");
        assert_eq!(reply["error"], MESSAGE);
        assert_eq!(reply["code"], "validation");
    }
    assert_eq!(count().await, 0);

    let batch = app
        .post(
            "remember",
            json!({"items": [
                preference("", Some("A concrete case does not hide the refusal.")),
                rule()
            ]}),
            &device,
        )
        .await;
    let results = batch["results"].as_array().unwrap();
    assert_eq!(results[0]["status"], "error");
    assert!(
        results[0]["error"].as_str().unwrap().contains(MESSAGE),
        "{batch}"
    );
    assert!(results[0].get("id").is_none() || results[0]["id"].is_null());
    assert_eq!(results[1]["status"], "saved");
    assert!(results[1]["id"].as_str().is_some());
    assert_eq!(count().await, 1);
    let stored = app.get("memories", &owner).await;
    assert_eq!(stored[0]["kind"], "rule");
    app.finish().await;
}

#[tokio::test]
async fn legacy_preference_and_personal_rule_keep_separate_ids() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("legacy-owner").await;
    let device = app.device(&owner, "legacy-agent").await;
    let example = "Ask Sol before rewriting the save path.";
    let imported = app
        .post(
            "memories/import",
            json!({
                "version": 1,
                "memories": [{
                    "kind": "preference",
                    "scope": "personal",
                    "title": "Sol worker",
                    "summary": "Use the Sol worker when the task needs a careful read.",
                    "reason": "The person asked for Sol on hard work.",
                    "detail": "A worked example stays in the archive.",
                    "fields": {"example": example}
                }]
            }),
            &owner,
        )
        .await;
    assert_eq!(imported["new"], 1, "{imported}");
    assert_eq!(imported["invalid"], json!([]), "{imported}");

    let rows = app.get("memories", &owner).await;
    let preference_id = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["title"] == "Sol worker")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let hash = |id: &str| {
        let pool = app.db.store.pool().clone();
        let id = id.to_owned();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT identity_hash FROM memories WHERE memory_id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let preference_hash = hash(&preference_id).await;
    let got = app
        .post(
            "get",
            json!({"ids": [&preference_id], "detail": true}),
            &device,
        )
        .await;
    assert_eq!(got["memories"][0]["kind"], "preference");
    assert_eq!(got["memories"][0]["fields"]["example"], example);
    assert_eq!(
        got["memories"][0]["detail"],
        "A worked example stays in the archive."
    );

    let search = app
        .post(
            "search",
            json!({"query": "Sol worker", "kind": "preference"}),
            &device,
        )
        .await;
    assert_eq!(search["results"][0]["id"], preference_id, "{search}");
    let brief = app
        .post(
            "session/brief",
            json!({"session_id": "legacy-brief", "context": {}}),
            &device,
        )
        .await;
    assert!(
        brief["brief"].as_str().unwrap().contains(&preference_id),
        "{brief}"
    );
    let shown = |session: &str| {
        let pool = app.db.store.pool().clone();
        let session = session.to_owned();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT memory_id FROM session_shown WHERE session_id = $1 AND source = 'prompt' ORDER BY memory_id",
            )
            .bind(session)
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    let recall = app
        .post(
            "session/prompt-recall",
            json!({
                "session_id": "legacy-recall",
                "prompt": "Please run this with sol"
            }),
            &device,
        )
        .await;
    let recall_text = recall["text"].as_str().unwrap();
    assert!(
        recall_text.contains(&format!("(id {preference_id})")),
        "{recall}"
    );
    assert_eq!(shown("legacy-recall").await, vec![preference_id.clone()]);

    let rule = json!({
        "kind": "rule",
        "scope": "personal",
        "title": "Sol worker",
        "summary": "Use the Sol worker when the task needs a careful read.",
        "reason": "The person asked for Sol on hard work.",
        "detail": example
    });
    let first = app.post("remember", rule.clone(), &device).await;
    let rule_id = first["id"].as_str().unwrap().to_owned();
    assert_ne!(rule_id, preference_id);
    let again = app.post("remember", rule, &device).await;
    assert_eq!(again["id"], rule_id);

    assert_eq!(hash(&preference_id).await, preference_hash);
    let still = app
        .post(
            "get",
            json!({"ids": [&preference_id], "detail": true}),
            &device,
        )
        .await;
    assert_eq!(still["memories"][0]["fields"]["example"], example);
    assert_eq!(still["memories"][0]["kind"], "preference");
    let named_again = app
        .post(
            "session/prompt-recall",
            json!({
                "session_id": "legacy-recall-again",
                "prompt": "Please run this with sol"
            }),
            &device,
        )
        .await;
    let named_again_text = named_again["text"].as_str().unwrap();
    assert!(
        named_again_text.contains(&format!("(id {preference_id})")),
        "{named_again}"
    );
    assert!(
        shown("legacy-recall-again").await.contains(&preference_id),
        "legacy preference {preference_id} was not named-recalled: {named_again}"
    );
    let ruled = app
        .post("get", json!({"ids": [&rule_id], "detail": true}), &device)
        .await;
    assert_eq!(ruled["memories"][0]["detail"], example);
    assert!(ruled["memories"][0]["fields"].get("example").is_none());

    let bad = json!({
        "kind": "rule",
        "scope": "personal",
        "title": "Sol worker example field",
        "summary": "Use the Sol worker when the task needs a careful read.",
        "reason": "The person asked for Sol on hard work.",
        "fields": {"example": example}
    });
    let (status, reply) = app.send("POST", "remember", bad, Some(&device)).await;
    assert_eq!(status, 400, "{reply}");
    assert_eq!(
        reply["error"],
        "fields for rule: \"example\" is not a rule field. Rule fields: exceptions (text). Put anything else in detail."
    );
    assert_eq!(hash(&preference_id).await, preference_hash);
    app.finish().await;
}

#[tokio::test]
async fn personal_rule_gets_the_named_prompt_match() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("personal-rule-owner").await;
    let device = app.device(&owner, "personal-rule-agent").await;
    let rule_id = app
        .post(
            "remember",
            json!({
                "kind": "rule",
                "scope": "personal",
                "title": "Sol means Codex on high effort",
                "summary": "Launch the worker on high effort when asked to work with Sol.",
                "reason": "The coordinator names the worker using this shorthand."
            }),
            &device,
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let recall = app
        .post(
            "session/prompt-recall",
            json!({
                "session_id": "personal-rule-named",
                "prompt": "Can we proceed with sol?"
            }),
            &device,
        )
        .await;
    let text = recall["text"].as_str().unwrap();
    assert!(
        text.contains("Sol means Codex on high effort")
            && text.contains(&format!("(id {rule_id})")),
        "{recall}"
    );
    app.finish().await;
}

#[tokio::test]
async fn project_rule_gets_no_named_boost() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("project-rule-owner").await;
    let device = app.device(&owner, "project-rule-agent").await;
    let project_id = app.project(&device, "local:project-rule-sol").await;
    app.post(
        "remember",
        json!({
            "kind": "rule",
            "scope": "project",
            "title": "Sol means Codex on high effort",
            "summary": "Launch the worker on high effort when asked to work with Sol.",
            "reason": "The coordinator names the worker using this shorthand.",
            "context": {"project_id": project_id}
        }),
        &device,
    )
    .await;
    let prompt = |session: &str, text: &str| {
        json!({
            "session_id": session,
            "prompt": text,
            "context": {"project_id": project_id.clone()}
        })
    };
    let missed = app
        .post(
            "session/prompt-recall",
            prompt("project-rule-miss", "Can we proceed with sol?"),
            &device,
        )
        .await;
    assert!(
        !missed["text"]
            .as_str()
            .unwrap()
            .contains("Sol means Codex on high effort"),
        "{missed}"
    );
    let hit = app
        .post(
            "session/prompt-recall",
            prompt("project-rule-hit", "Sol means Codex on high effort"),
            &device,
        )
        .await;
    assert!(
        hit["text"]
            .as_str()
            .unwrap()
            .contains("Sol means Codex on high effort"),
        "{hit}"
    );
    app.finish().await;
}
