mod common;
use common::App;
use serde_json::{Value, json};

fn assert_held_receipt(receipt: &Value) {
    const PREFIX: &str =
        "Stored for review. Cairn will leave it out of search and automatic recall until accepted.";
    let first = receipt["hints"][0].as_str().unwrap_or_default();
    assert!(first.starts_with(PREFIX), "{receipt}");
    assert!(
        first.contains("automated") && first.contains("console"),
        "{receipt}"
    );
    assert!(first.contains("same reason, detail and links"), "{receipt}");
}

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
    assert_held_receipt(&held);
    let repeated = app.post("remember", note.clone(), &device).await;
    assert_held_receipt(&repeated);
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
    for result in results {
        assert_held_receipt(result);
    }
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
    let detail = json!("Keep this example for later.");
    let mut same_text = rule("Round the credit before posting");
    same_text["detail"] = detail.clone();
    let same_target = app.save(&device, same_text.clone()).await;
    let mut reason_only = same_text.clone();
    reason_only["reason"] = json!("Settlement reports use rounded credits.");
    reason_only["supersedes"] = json!(same_target);
    reason_only["session_id"] = json!("worker");
    reason_only.as_object_mut().unwrap().remove("detail");
    let same_held = app.post("remember", reason_only.clone(), &device).await;
    assert_eq!(same_held["status"], "held");
    assert_held_receipt(&same_held);
    assert_ne!(same_held["id"], same_target);
    assert_eq!(
        app.post("remember", same_text, &device).await["id"],
        same_target
    );
    reason_only["session_id"] = json!("interactive");
    reason_only["detail"] = detail;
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

#[tokio::test]
async fn a_normal_save_leaves_a_different_worker_correction_held() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("held-corrections").await;
    let device = app.device(&owner, "worker-device").await;
    app.post(
        "observe",
        json!({"event_id":"prompt","session_id":"worker","kind":"prompt",
               "content":"Check the invoice pool","context":{"origin":"automation"}}),
        &device,
    )
    .await;
    for (index, (changed, replacement)) in [
        ("supersedes", Value::Null),
        ("supersedes", json!("different")),
        ("contradicts", Value::Null),
        ("detail", Value::Null),
        ("detail", json!("Use a different example.")),
        ("reason", json!("Normal reasoning for the correction.")),
    ]
    .into_iter()
    .enumerate()
    {
        let title = format!("Receipt correction {index} {changed}");
        let target = app.save(&device, rule(&format!("{title} original"))).await;
        let other = app.save(&device, rule(&format!("{title} other"))).await;
        let mut proposal = rule(&title);
        proposal["detail"] = json!("The worker's example remains on its own note.");
        proposal["supersedes"] = json!(target);
        proposal["contradicts"] = json!(other);
        let held = app
            .post(
                "remember",
                json!({"session_id":"worker","items":[proposal]}),
                &device,
            )
            .await;
        let held_id = held["results"][0]["id"].as_str().expect("a held id");
        assert_eq!(held["results"][0]["status"], "held");

        let mut ordinary = proposal;
        if replacement.is_null() {
            ordinary.as_object_mut().unwrap().remove(changed);
        } else if changed == "supersedes" {
            ordinary[changed] = json!(other);
            ordinary.as_object_mut().unwrap().remove("contradicts");
        } else {
            ordinary[changed] = replacement;
        }
        let supersedes_original = ordinary["supersedes"] == target;
        let result = app.post("remember", ordinary, &device).await;
        assert_eq!(result["status"], "active", "{title}: {result}");
        assert_ne!(result["id"], held_id, "{title}: {result}");
        assert_eq!(
            app.get(&format!("memories/{held_id}"), &owner).await["status"],
            "held",
            "{title}"
        );
        assert_eq!(
            app.get(&format!("memories/{target}"), &owner).await["status"],
            if supersedes_original {
                "superseded"
            } else {
                "active"
            },
            "{title}"
        );
    }
    app.finish().await;
}

#[tokio::test]
async fn a_normal_batch_leaves_different_worker_duplicates_held() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("held-duplicates").await;
    let device = app.device(&owner, "worker-device").await;
    app.post(
        "observe",
        json!({"event_id":"prompt","session_id":"worker","kind":"prompt",
               "content":"Check the receipt schedule","context":{"origin":"automation"}}),
        &device,
    )
    .await;
    let target = app
        .save(&device, rule("Check the old receipt schedule"))
        .await;
    let contradiction = app
        .save(&device, rule("Check the other receipt schedule"))
        .await;
    let mut proposal = rule("Use the newer receipt schedule");
    proposal["detail"] = json!("The receipt schedule changed in July.");
    proposal["contradicts"] = json!(target);
    let response = app
        .post(
            "remember",
            json!({"session_id":"worker","items":[proposal]}),
            &device,
        )
        .await;
    let held = response["results"][0]["id"].as_str().expect("a held id");
    assert_eq!(response["results"][0]["status"], "held");

    for (changed, replacement) in [
        ("detail", Value::Null),
        ("detail", json!("The receipt schedule changed in June.")),
        (
            "reason",
            json!("Check the updated schedule from accounting."),
        ),
        ("contradicts", Value::Null),
        ("contradicts", json!(contradiction)),
    ] {
        let mut ordinary = proposal.clone();
        if replacement.is_null() {
            ordinary.as_object_mut().unwrap().remove(changed);
        } else {
            ordinary[changed] = replacement;
        }
        let response = app
            .post("remember", json!({"items":[ordinary]}), &device)
            .await;
        let result = &response["results"][0];
        assert_eq!(result["id"], held, "{changed}: {result}");
        assert_eq!(result["status"], "held", "{changed}: {result}");
        assert_held_receipt(result);
        assert!(
            result["hints"]
                .to_string()
                .contains("same reason, detail and links"),
            "{result}"
        );
        let stored = app.get(&format!("memories/{held}"), &owner).await;
        assert_eq!(stored["status"], "held");
        assert_eq!(stored["reason"], proposal["reason"]);
        assert_eq!(stored["links"], json!([]));
    }

    let response = app
        .post("remember", json!({"items":[proposal]}), &device)
        .await;
    assert_eq!(response["results"][0]["status"], "duplicate", "{response}");
    assert_eq!(response["results"][0]["id"], held);
    let stored = app.get(&format!("memories/{held}"), &owner).await;
    assert_eq!(stored["status"], "active");
    assert_eq!(stored["links"].as_array().unwrap().len(), 1);
    assert_eq!(stored["links"][0]["relation"], "contradicts");
    assert_eq!(stored["links"][0]["other"]["id"], target);
    app.finish().await;
}

#[tokio::test]
async fn the_owner_can_accept_a_worker_correction_after_voting_wrong() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("held-wrong").await;
    let device = app.device(&owner, "worker-device").await;
    let target = app.save(&device, rule("Use the old checksum format")).await;
    app.post(
        "observe",
        json!({"event_id":"prompt","session_id":"worker","kind":"prompt",
               "content":"Check the checksum format","context":{"origin":"automation"}}),
        &device,
    )
    .await;
    let mut proposal = rule("Use the new checksum format");
    proposal["supersedes"] = json!(target);
    proposal["session_id"] = json!("worker");
    let held = app.post("remember", proposal, &device).await;
    assert_eq!(held["status"], "held");
    let held_id = held["id"].as_str().unwrap();
    let vote = app
        .post("feedback", json!({"id":target,"vote":"wrong"}), &device)
        .await;
    assert_eq!(vote["status"], "active");
    assert_eq!(vote["stale_cause"], "feedback");
    app.post(&format!("memories/{held_id}/accept"), json!({}), &owner)
        .await;
    assert_eq!(
        app.get(&format!("memories/{target}"), &owner).await["status"],
        "superseded"
    );
    assert_eq!(
        app.get(&format!("memories/{held_id}"), &owner).await["status"],
        "active"
    );
    app.finish().await;
}

#[tokio::test]
async fn a_save_can_ask_to_be_held_without_a_session_row_and_never_to_be_active() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("held-request").await;
    let device = app.device(&owner, "worker-device").await;
    let project = app
        .project(&device, "https://example.test/e2e/held-request")
        .await;
    let context = json!({"project_id": project, "branch": "main"});
    // No session row at all: only the request can hold it.
    let mut asked = rule("Hold the dock inventory count");
    asked["context"] = context.clone();
    asked["session_id"] = json!("never-captured");
    asked["hold"] = json!(true);
    let held = app.post("remember", asked.clone(), &device).await;
    assert_eq!(held["status"], "held", "{held}");
    assert!(
        held["hints"]
            .to_string()
            .contains("automated worker session"),
        "{held}"
    );
    let repeated = app.post("remember", asked.clone(), &device).await;
    assert_eq!(
        (&repeated["status"], &repeated["id"]),
        (&json!("held"), &held["id"])
    );
    // Without the flag, or with it false, the same save is today's active save.
    asked.as_object_mut().unwrap().remove("hold");
    let live = app.post("remember", asked.clone(), &device).await;
    assert_eq!(live["status"], "active");
    assert_eq!(live["id"], held["id"]);
    let mut plain = rule("Count the loading dock crates");
    plain["context"] = context.clone();
    plain["hold"] = json!(false);
    assert_eq!(
        app.post("remember", plain, &device).await["status"],
        "active"
    );
    // A batch holds each item that asks, and only that item.
    let mut first = rule("Hold the batch delivery note");
    first["hold"] = json!(true);
    let response = app
        .post(
            "remember",
            json!({"context": context, "items": [first, rule("Keep the batch pallet note")]}),
            &device,
        )
        .await;
    let statuses: Vec<_> = response["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["status"].clone())
        .collect();
    assert_eq!(statuses, [json!("held"), json!("saved")], "{response}");
    // The flag cannot release a save from an automated session.
    app.post(
        "observe",
        json!({"event_id":"p","session_id":"worker","kind":"prompt",
               "content":"Check the pallet list","context":{"origin":"automation"}}),
        &device,
    )
    .await;
    let mut forced = rule("Release the worker pallet note");
    forced["session_id"] = json!("worker");
    forced["hold"] = json!(false);
    assert_eq!(
        app.post("remember", forced, &device).await["status"],
        "held"
    );
    app.finish().await;
}
