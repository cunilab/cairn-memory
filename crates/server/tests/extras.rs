//! HTTP checks for session provenance and pin reorder conflicts.

mod common;
use common::App;
use serde_json::json;

#[tokio::test]
async fn project_session_linked_outputs_match_visible_detail_rows() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("linked-owner").await;
    let teammate = app.member(&owner, "linked-teammate").await;
    let outsider = app.member(&owner, "linked-outsider").await;
    let writer = app.device(&owner, "owner laptop").await;
    let other = app.device(&teammate, "teammate laptop").await;
    let repository = "example.test/e2e/linked-outputs";
    let project = app
        .post(
            "projects/init",
            json!({"repository": repository, "name": "E2E Linked outputs"}),
            &writer,
        )
        .await;
    let pid = project["project_id"].as_str().unwrap();
    app.post(
        "projects/init",
        json!({"project_id": pid, "repository": repository}),
        &other,
    )
    .await;
    let context = json!({"project_id": pid, "repository": repository, "branch": "main"});
    for (device, session_id, event_id) in [
        (&writer, "shared-id", "owner-one"),
        (&writer, "overlap", "owner-two"),
        (&other, "shared-id", "teammate-one"),
    ] {
        app.post(
            "observe",
            json!({
                "event_id": event_id, "session_id": session_id, "kind": "prompt",
                "content": "Fixture prompt creates a session.", "context": context
            }),
            device,
        )
        .await;
    }
    let save = |title: &str, session: &str, scope: &str| {
        let mut body = json!({
            "kind": "fact", "title": title, "summary": "This record checks session attribution.",
            "reason": "The fixture has known visibility and provenance.",
            "scope": scope, "context": context
        });
        if !session.is_empty() {
            body["session_id"] = json!(session);
        }
        body
    };
    let shared = save("Shared linked record", "shared-id", "project");
    let shared_id = app.save(&writer, shared.clone()).await;
    let mut repeated = shared;
    repeated["session_id"] = json!("overlap");
    let repeat = app.post("remember", repeated, &writer).await;
    assert_eq!(repeat["id"], shared_id);
    assert_eq!(repeat["deduplicated"], true);
    let personal = app
        .save(
            &writer,
            save("Private linked record", "shared-id", "personal"),
        )
        .await;
    let other_id = app
        .save(
            &other,
            save("Teammate linked record", "shared-id", "project"),
        )
        .await;
    let overlap = app
        .save(
            &writer,
            save("Second session linked record", "overlap", "project"),
        )
        .await;
    let forgotten = app
        .save(
            &writer,
            save("Forgotten linked record", "shared-id", "project"),
        )
        .await;
    let missing = app
        .save(
            &writer,
            save("Save with missing session", "missing", "project"),
        )
        .await;
    let unlinked = app
        .save(&writer, save("Save with no session", "", "project"))
        .await;
    app.post(
        "get",
        json!({"ids": [unlinked], "session_id": "overlap"}),
        &writer,
    )
    .await;
    sqlx::query("INSERT INTO links (source_id, target_id, relation, origin) VALUES ($1, $2, 'fixes', 'agent')")
        .bind(&unlinked).bind(&shared_id).execute(app.db.store.pool()).await.unwrap();
    // These rows stand in for lifecycle changes and a distilled handoff in the same session.
    let handoff = app
        .save(
            &writer,
            save("Distilled handoff fixture", "shared-id", "project"),
        )
        .await;
    for (id, status) in [
        (&shared_id, "superseded"),
        (&overlap, "held"),
        (&forgotten, "forgotten"),
    ] {
        sqlx::query("UPDATE memories SET status = $2 WHERE memory_id = $1")
            .bind(id)
            .bind(status)
            .execute(app.db.store.pool())
            .await
            .unwrap();
    }
    sqlx::query("UPDATE memories SET kind = 'handoff', origin = 'system' WHERE memory_id = $1")
        .bind(&handoff)
        .execute(app.db.store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE memory_sessions SET role = 'distilled' WHERE memory_id = $1")
        .bind(&handoff)
        .execute(app.db.store.pool())
        .await
        .unwrap();

    let sessions = format!("projects/{pid}/sessions");
    let owner_id = app.get("auth/me", &owner).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let teammate_id = app.get("auth/me", &teammate).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    for archived in [false, true] {
        if archived {
            app.post(&format!("projects/{pid}/archive"), json!(null), &owner)
                .await;
        }
        for viewer in [&owner, &teammate] {
            let listed = app.get(&sessions, viewer).await;
            let rows = listed.as_array().unwrap();
            assert_eq!(rows.len(), 3);
            for (person, session, expected) in [
                (
                    &owner_id,
                    "shared-id",
                    std::iter::once(&shared_id)
                        .chain((viewer == &owner).then_some(&personal))
                        .chain((!archived).then_some(&handoff))
                        .collect::<Vec<_>>(),
                ),
                (&teammate_id, "shared-id", vec![&other_id]),
                (&owner_id, "overlap", vec![&overlap]),
            ] {
                let row = rows
                    .iter()
                    .find(|r| r["person_id"] == *person && r["session_id"] == session)
                    .unwrap();
                let detail = app
                    .get(
                        &format!("memories/session?person_id={person}&session_id={session}"),
                        viewer,
                    )
                    .await;
                let outputs = detail["outputs"].as_array().unwrap();
                assert_eq!(outputs.len(), expected.len(), "{detail}");
                assert!(
                    expected
                        .iter()
                        .all(|id| outputs.iter().any(|output| output["id"] == **id))
                );
                assert_eq!(row["linked_outputs"], outputs.len(), "{row}");
                assert_eq!(
                    detail["session"]["linked_outputs"],
                    outputs.len(),
                    "{detail}"
                );
                if session == "shared-id" && person == &owner_id && !archived {
                    assert_eq!(detail["fixes"][0]["id"], unlinked);
                }
                for absent in [&missing, &unlinked, &forgotten] {
                    assert!(outputs.iter().all(|output| output["id"] != *absent));
                }
            }
        }
    }
    assert_eq!(
        app.send("GET", &sessions, json!(null), Some(&outsider))
            .await
            .0,
        404
    );
    app.finish().await;
}

#[tokio::test]
async fn remember_keeps_a_session_link_and_a_stale_pin_order_conflicts() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("extra-admin").await;
    let device = app.device(&admin, "laptop").await;
    app.post(
        "observe",
        json!({
            "event_id": "e1",
            "session_id": "s1",
            "kind": "prompt",
            "content": "note",
            "context": {"branch": "main"}
        }),
        &device,
    )
    .await;
    let saved = app
        .post(
            "remember",
            json!({
                "kind": "rule",
                "title": "Linked session rule",
                "summary": "The save names the session that created it.",
                "reason": "the test needs a reason that is long enough",
                "session_id": "s1"
            }),
            &device,
        )
        .await;
    let id = saved["id"].as_str().unwrap();
    let view = app.get(&format!("memories/{id}"), &admin).await;
    assert_eq!(view["provenance"]["session_id"], "s1");
    assert_eq!(view["provenance"]["role"], "saved");
    assert_eq!(view["can_pin"], true);

    let member = app.member(&admin, "extra-member").await;
    let (status, _) = app
        .send("GET", &format!("memories/{id}"), json!(null), Some(&member))
        .await;
    assert_eq!(status, 404);

    app.post(
        &format!("memories/{id}/pin"),
        json!({"pinned": true}),
        &admin,
    )
    .await;
    let page = app
        .get("console/memories?pinned=true&pageSize=25", &admin)
        .await;
    let position = page["items"][0]["pin_position"].as_i64().unwrap();
    let (status, body) = app
        .send(
            "POST",
            "memories/pins/order",
            json!({"scope": "personal", "order": [{"id": id, "position": position + 1}]}),
            Some(&admin),
        )
        .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], "conflict");
    assert_eq!(body["order"][0]["position"], position);
    app.finish().await;
}
