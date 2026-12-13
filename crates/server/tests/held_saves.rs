mod common;
use common::App;
use serde_json::{Value, json};

fn rule(title: &str) -> Value {
    json!({"kind": "rule", "title": title, "summary": format!("{title} is the rule here."), "reason": "the test needs a reason"})
}

#[tokio::test]
async fn explicit_worker_saves_wait_for_a_normal_save_or_console_acceptance() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("held-saves").await;
    let device = app.device(&owner, "worker-device").await;
    let project = app
        .project(&device, "https://example.test/e2e/held-saves")
        .await;
    let context = json!({"project_id": project, "branch": "main"});
    let mut worker_context = context.clone();
    worker_context["origin"] = json!("automation");
    app.post(
        "observe",
        json!({"event_id":"worker-prompt","session_id":"worker","kind":"prompt",
               "content":"Check the invoice pool","context":worker_context}),
        &device,
    )
    .await;
    app.post("session/end", json!({"session_id":"worker"}), &device)
        .await;
    app.post(
        "session/brief",
        json!({"session_id":"worker","context":context}),
        &device,
    )
    .await;
    app.post(
        "observe",
        json!({"event_id":"worker-resume","session_id":"worker","kind":"prompt",
               "content":"Check the receipt totals","context":{"project_id":project,"origin":"interactive"}}),
        &device,
    ).await;
    let mut ordinary = rule("Review the normal receipt cycle");
    ordinary["session_id"] = json!("interactive");
    ordinary["context"] = worker_context;
    assert_eq!(
        app.post("remember", ordinary, &device).await["status"],
        "active"
    );
    let mut note = rule("Check invoice pools before posting");
    note["context"] = context.clone();
    note["session_id"] = json!("worker");
    let held = app.post("remember", note.clone(), &device).await;
    assert_eq!(held["status"], "held", "{held}");
    assert!(
        held["hints"]
            .to_string()
            .contains("automated worker session"),
        "{held}"
    );
    let repeated = app.post("remember", note.clone(), &device).await;
    assert_eq!(repeated["status"], "held");
    assert_eq!(repeated["id"], held["id"]);

    note["session_id"] = json!("interactive");
    let live = app.post("remember", note, &device).await;
    assert_eq!(live["status"], "active");
    assert_eq!(live["id"], held["id"]);

    let target = app
        .save(&device, rule("Wait for the old payment receipt"))
        .await;
    let mut correction = rule("Check the settlement reference first");
    correction["supersedes"] = json!(target);
    let response = app
        .post(
            "remember",
            json!({
                "session_id": "worker", "context": context,
                "items": [correction, rule("Pin the receipt retry marker")],
            }),
            &device,
        )
        .await;
    let results = response["results"].as_array().unwrap();
    assert!(
        results.iter().all(|row| row["status"] == "held"),
        "{response}"
    );
    let id = results[0]["id"].as_str().unwrap();
    assert_eq!(
        app.get(&format!("memories/{target}"), &owner).await["status"],
        "active"
    );
    let endpoint = format!("memories/{id}/accept");
    assert_eq!(
        app.send("POST", &endpoint, json!({}), Some(&device))
            .await
            .0,
        401
    );
    app.post(&endpoint, json!({}), &owner).await;
    assert_eq!(
        app.get(&format!("memories/{target}"), &owner).await["status"],
        "superseded"
    );
    assert_eq!(
        app.get(&format!("memories/{id}"), &owner).await["status"],
        "active"
    );
    let mut same_text = rule("Round the credit before posting");
    same_text["detail"] = json!("Keep this example for later.");
    let same_target = app.save(&device, same_text.clone()).await;
    let mut reason_only = same_text.clone();
    reason_only["reason"] = json!("Settlement reports use rounded credits.");
    reason_only["supersedes"] = json!(same_target);
    reason_only["session_id"] = json!("worker");
    reason_only.as_object_mut().unwrap().remove("detail");
    let same_held = app.post("remember", reason_only.clone(), &device).await;
    assert_eq!(same_held["status"], "held");
    assert_ne!(same_held["id"], same_target);
    assert_eq!(
        app.post("remember", same_text, &device).await["id"],
        same_target
    );
    reason_only["session_id"] = json!("interactive");
    let same_released = app.post("remember", reason_only, &device).await;
    assert_eq!(same_released["status"], "active");
    assert_eq!(same_released["id"], same_held["id"]);
    assert_eq!(
        app.get(&format!("memories/{same_target}"), &owner).await["status"],
        "superseded"
    );

    let obsolete = app
        .save(&device, rule("Record the obsolete tender number"))
        .await;
    let mut stale_proposal = rule("Use the signed tender receipt number");
    stale_proposal["supersedes"] = json!(obsolete);
    stale_proposal["session_id"] = json!("worker");
    let stale = app.post("remember", stale_proposal.clone(), &device).await;
    assert_eq!(stale["status"], "held");
    let mut updated = rule("Use the final merchant transaction number");
    updated["supersedes"] = json!(obsolete);
    assert_eq!(
        app.post("remember", updated, &device).await["status"],
        "active"
    );
    let stale_id = stale["id"].as_str().unwrap();
    assert_eq!(
        app.send(
            "POST",
            &format!("memories/{stale_id}/accept"),
            json!({}),
            Some(&owner)
        )
        .await
        .0,
        409
    );
    stale_proposal.as_object_mut().unwrap().remove("session_id");
    assert_eq!(
        app.send("POST", "remember", stale_proposal, Some(&device))
            .await
            .0,
        409
    );
    assert_eq!(
        app.get(&format!("memories/{stale_id}"), &owner).await["status"],
        "held"
    );
    app.finish().await;
}
