//! Agent creates of kind `note` are refused. A strict import still restores one.

mod common;

use common::App;
use serde_json::json;

const MESSAGE: &str = "Choose a specific kind, for example fact, and provide a reason.";

fn note(reason: Option<&str>) -> serde_json::Value {
    let mut body = json!({
        "kind": "note",
        "scope": "personal",
        "title": "Scratch from a review",
        "summary": "Notes from a migration review stay unstructured."
    });
    if let Some(reason) = reason {
        body["reason"] = json!(reason);
    }
    body
}

fn fact() -> serde_json::Value {
    json!({
        "kind": "fact",
        "scope": "personal",
        "title": "Review window",
        "summary": "Releases happen every Friday before the deployment window.",
        "reason": "The Friday window gives the team one review pass."
    })
}

#[tokio::test]
async fn note_rejected_regardless_of_reason_and_in_batch() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("note-owner").await;
    let device = app.device(&owner, "note-agent").await;
    let count = || async { app.get("memories", &owner).await.as_array().unwrap().len() };

    for body in [
        note(None),
        note(Some("")),
        note(Some(
            "The review captured a migration detail worth keeping.",
        )),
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
                note(Some("A concrete reason does not hide the refusal.")),
                fact()
            ]}),
            &device,
        )
        .await;
    let results = batch["results"].as_array().unwrap();
    assert_eq!(results[0]["status"], "error");
    assert_eq!(
        results[0]["error"],
        format!("items[0]: validation error: {MESSAGE}")
    );
    assert!(results[0].get("id").is_none() || results[0]["id"].is_null());
    assert_eq!(results[1]["status"], "saved");
    assert!(results[1]["id"].as_str().is_some());
    assert_eq!(count().await, 1);
    let stored = app.get("memories", &owner).await;
    assert_eq!(stored[0]["kind"], "fact");
    assert!(
        stored
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["kind"] != "note")
    );
    app.finish().await;
}

#[tokio::test]
async fn legacy_note_reasonless_rewrite() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("legacy-note-owner").await;
    let device = app.device(&owner, "legacy-note-agent").await;
    let detail = "The long note text stays on the record.";
    let imported = app
        .post(
            "memories/import",
            json!({
                "version": 1,
                "memories": [{
                    "kind": "note",
                    "scope": "personal",
                    "title": "Migration review note",
                    "summary": "The migration review left unstructured context.",
                    "reason": "The archive kept the original review note.",
                    "detail": detail
                }]
            }),
            &owner,
        )
        .await;
    assert_eq!(imported["new"], 1, "{imported}");
    assert_eq!(imported["invalid"], json!([]), "{imported}");

    let rows = app.get("memories", &owner).await;
    let note_id = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["title"] == "Migration review note")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let search = app
        .post(
            "search",
            json!({"query": "migration review", "kind": "note"}),
            &device,
        )
        .await;
    assert_eq!(search["results"][0]["id"], note_id, "{search}");
    assert_eq!(search["results"][0]["kind"], "note");

    let got = app
        .post("get", json!({"ids": [&note_id], "detail": true}), &device)
        .await;
    assert_eq!(got["memories"][0]["kind"], "note");
    assert_eq!(got["memories"][0]["detail"], detail);
    assert_eq!(
        got["memories"][0]["reason"],
        "The archive kept the original review note."
    );

    let filtered = app.get("console/memories?kind=note", &owner).await;
    let filtered_ids: Vec<_> = filtered["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    assert!(filtered_ids.contains(&note_id.as_str()), "{filtered}");

    let rewritten = app
        .post(
            &format!("admin/memories/{note_id}/rewrite"),
            json!({
                "title": "Migration review note edited",
                "summary": "The migration review left unstructured context.",
                "reason": ""
            }),
            &owner,
        )
        .await;
    let new_id = rewritten["memory_id"].as_str().unwrap();
    assert_ne!(new_id, note_id);
    let after = app
        .post("get", json!({"ids": [new_id], "detail": true}), &device)
        .await;
    assert_eq!(after["memories"][0]["kind"], "note");
    assert_eq!(after["memories"][0]["detail"], detail);
    assert!(after["memories"][0]["reason"].is_null(), "{after}");
    let stored_reason: String =
        sqlx::query_scalar("SELECT reason FROM memories WHERE memory_id = $1")
            .bind(new_id)
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(stored_reason, "");
    app.finish().await;
}
