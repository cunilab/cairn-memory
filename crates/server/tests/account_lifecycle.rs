mod common;

use common::{App, PASSWORD};
use serde_json::{Value, json};

async fn login(app: &App, password: &str) -> (u16, Value) {
    app.send(
        "POST",
        "auth/login",
        json!({"email": "owner@example.test", "password": password}),
        None,
    )
    .await
}

#[tokio::test]
async fn close_and_reopen_keep_project_and_personal_data_in_scope() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let owner = app.member(&admin, "owner").await;
    let admin_id = app.get("auth/me", &admin).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let person = app.get("auth/me", &owner).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let device = app.device(&owner, "laptop").await;
    let admin_device = app.device(&admin, "admin laptop").await;
    let removed = app
        .post("devices/register", json!({"name": "old laptop"}), &owner)
        .await;
    let removed_token = removed["token"].as_str().unwrap();
    app.post(
        "devices/revoke",
        json!({"deviceId": removed["device"]["device_id"]}),
        &owner,
    )
    .await;
    let project = app.project(&device, "github.com/example/fixtures").await;
    app.post(
        "projects/init",
        json!({"project_id": project, "repository": "github.com/example/fixtures"}),
        &admin_device,
    )
    .await;
    let shared = app.save(&device, json!({
        "kind": "decision", "scope": "project", "title": "Keep the fixtures small",
        "summary": "Use small synthetic fixtures for tests.", "reason": "Keep test setup quick.",
        "context": {"project_id": project}
    })).await;
    let private = app
        .save(
            &device,
            json!({
                "kind": "fact", "scope": "personal", "title": "Owner only fixture",
                "summary": "This is private test data.", "reason": "Exercise personal scope."
            }),
        )
        .await;
    let private_path = format!("memories/{private}");
    let close = format!("auth/accounts/{person}/close");
    let open = format!("auth/accounts/{person}/open");

    for (path, body) in [(&close, Value::Null), (&open, json!({}))] {
        for (token, status) in [(&owner, 403), (&admin_device, 401)] {
            assert_eq!(
                app.send("POST", path, body.clone(), Some(token)).await.0,
                status
            );
        }
    }
    assert_eq!(
        app.send(
            "POST",
            &format!("auth/accounts/{admin_id}/close"),
            Value::Null,
            Some(&admin)
        )
        .await
        .0,
        403
    );
    sqlx::query("INSERT INTO accounts (person_id, email, password_hash, status) VALUES ('system', 'system@cairn.invalid', '!', 'disabled')")
        .execute(app.db.store.pool()).await.unwrap();
    for (action, body) in [
        ("close", Value::Null),
        ("open", json!({})),
        ("password", json!({"password": PASSWORD})),
    ] {
        let hidden = app
            .send(
                "POST",
                &format!("auth/accounts/system/{action}"),
                body.clone(),
                Some(&admin),
            )
            .await;
        let missing = app
            .send(
                "POST",
                &format!("auth/accounts/missing/{action}"),
                body,
                Some(&admin),
            )
            .await;
        assert_eq!(hidden, missing);
        assert_eq!(hidden.0, 404);
    }

    let wrong_login = login(&app, "incorrect password").await;
    let older_web = login(&app, PASSWORD).await.1["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let observed = json!({
        "session_id": "before-close", "event_id": "before-close-prompt", "kind": "prompt",
        "content": "Decision: use tiny fixture files\nReason: keep tests fast",
        "context": {"project_id": project}
    });
    app.post("observe", observed, &device).await;
    let queued = app
        .post(
            "session/end",
            json!({"session_id": "before-close"}),
            &device,
        )
        .await;
    assert_eq!(queued["status"], "queued");

    for _ in 0..2 {
        let closed = app.post(&close, Value::Null, &admin).await;
        assert_eq!(closed["status"], "disabled");
    }
    let accounts = app.get("auth/accounts", &admin).await;
    let accounts = accounts.as_array().unwrap();
    assert_eq!(accounts.len(), 2);
    assert!(
        accounts
            .iter()
            .any(|row| row["person_id"] == person && row["status"] == "disabled")
    );
    assert_eq!(login(&app, PASSWORD).await, wrong_login);
    for web in [&owner, &older_web] {
        let (status, body) = app.send("GET", "devices", Value::Null, Some(web)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (401, Some("session_required"))
        );
    }
    for (method, path) in [
        ("GET", "auth/me"),
        ("POST", "search"),
        ("POST", "observe"),
        ("POST", "hook-writer/discover"),
        ("POST", "hook-events"),
    ] {
        let (status, body) = app.send(method, path, json!({}), Some(&device)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (401, Some("account_closed")),
            "{path}"
        );
    }
    let revoked = app
        .send("GET", "auth/me", Value::Null, Some(removed_token))
        .await;
    let unknown = app
        .send(
            "GET",
            "auth/me",
            Value::Null,
            Some("cairn-device-unknown-test-device"),
        )
        .await;
    assert_eq!(revoked, unknown);
    assert_eq!(revoked.1["code"], "unauthorized");

    let duplicate = json!({"email": "OWNER@example.test", "password": PASSWORD});
    let (status, body) = app
        .send("POST", "auth/register", duplicate, Some(&admin))
        .await;
    assert_eq!(status, 409);
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("already exists and is closed")
    );
    assert!(
        app.db
            .store
            .register("owner@example.test", PASSWORD)
            .await
            .unwrap_err()
            .to_string()
            .contains("already registered")
    );
    assert_eq!(
        app.get(&format!("memories/{shared}"), &admin).await["id"],
        shared
    );
    assert_eq!(
        app.send("GET", &private_path, Value::Null, Some(&admin))
            .await
            .0,
        404
    );
    assert_eq!(
        app.send(
            "POST",
            &format!("projects/{project}/rename"),
            json!({"name": "Rename"}),
            Some(&admin)
        )
        .await
        .0,
        403
    );
    app.post(
        &format!("projects/{project}/about"),
        json!({"about": "A shared project."}),
        &admin,
    )
    .await;
    app.settle().await;
    let distill_status: String =
        sqlx::query_scalar("SELECT status FROM jobs WHERE kind = 'distill' AND job_key = $1")
            .bind(cairn_core::process::jobs::distill_key(
                &person,
                "before-close",
            ))
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(distill_status, "done");

    let reopened = app.post(&open, json!({}), &admin).await;
    assert_eq!(reopened["status"], "active");
    assert_eq!(app.get("auth/me", &device).await["person_id"], person);
    assert_eq!(
        app.send("GET", "auth/me", Value::Null, Some(removed_token))
            .await,
        revoked
    );
    assert_eq!(
        app.send("GET", "devices", Value::Null, Some(&owner))
            .await
            .0,
        401
    );
    let new_session = login(&app, PASSWORD).await;
    assert_eq!(new_session.0, 200);
    assert_eq!(
        app.get(&private_path, new_session.1["token"].as_str().unwrap())
            .await["id"],
        private
    );

    app.post(&close, Value::Null, &admin).await;
    let password_path = format!("auth/accounts/{person}/password");
    let new_password = "a changed fixture password";
    app.post(&password_path, json!({"password": new_password}), &admin)
        .await;
    assert_eq!(login(&app, new_password).await, wrong_login);
    app.post(&open, json!({"disconnect_devices": true}), &admin)
        .await;
    app.post(&open, json!({"disconnect_devices": true}), &admin)
        .await;
    assert_eq!(login(&app, new_password).await.0, 200);
    assert_eq!(
        app.send("GET", "auth/me", Value::Null, Some(&device)).await,
        revoked
    );

    let audit = app
        .get("auth/audit?type=account_closed,account_reopened", &admin)
        .await;
    let events = audit.as_array().unwrap();
    assert_eq!(events.len(), 4);
    for event in events {
        assert_eq!(event["subject_id"], person);
        assert!(event["created_at"].as_i64().is_some_and(|time| time > 0));
    }
    let actors: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT person_id FROM audit_events WHERE action IN ('account_closed', 'account_reopened')",
    ).fetch_all(app.db.store.pool()).await.unwrap();
    assert_eq!(actors, vec![admin_id]);
    let reopened: Vec<_> = events
        .iter()
        .filter(|event| event["action"] == "account_reopened")
        .collect();
    assert!(
        reopened.iter().any(|event| event["metadata"]
            == json!({"disconnect_devices": true, "disconnected_devices": 1}))
    );
    assert!(reopened.iter().any(|event| event["metadata"]
        == json!({"disconnect_devices": false, "disconnected_devices": 0})));
    app.finish().await;
}

#[tokio::test]
async fn disconnecting_devices_works_on_an_account_that_is_already_open() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let owner = app.member(&admin, "owner").await;
    let person = app.get("auth/me", &owner).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let device = app.device(&owner, "laptop").await;
    let open = format!("auth/accounts/{person}/open");
    let audit = "auth/audit?type=account_reopened,account_devices_disconnected";

    // Without the box, opening an open account changes and records nothing.
    app.post(&open, json!({}), &admin).await;
    assert_eq!(app.get("auth/me", &device).await["person_id"], person);
    assert_eq!(app.get(audit, &admin).await, json!([]));

    // With it, as from a dialog opened before the account was reopened.
    let reply = app
        .post(&open, json!({"disconnect_devices": true}), &admin)
        .await;
    assert_eq!(reply["status"], "active");
    let (status, body) = app.send("GET", "auth/me", Value::Null, Some(&device)).await;
    assert_eq!((status, body["code"].as_str()), (401, Some("unauthorized")));
    // The person stays signed in: only the devices were to go.
    assert_eq!(app.get("auth/me", &owner).await["person_id"], person);
    let events = app.get(audit, &admin).await;
    assert_eq!(events.as_array().unwrap().len(), 1);
    assert_eq!(events[0]["action"], "account_devices_disconnected");
    assert_eq!(events[0]["subject_id"], person);
    assert_eq!(
        events[0]["metadata"],
        json!({"disconnect_devices": true, "disconnected_devices": 1})
    );
    app.finish().await;
}

#[tokio::test]
async fn concurrent_close_serializes_with_login_setup_and_reopen() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let owner = app.member(&admin, "owner").await;
    let person = app.get("auth/me", &owner).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let close = format!("auth/accounts/{person}/close");
    let open = format!("auth/accounts/{person}/open");
    let (closing, duplicate, signing_in, setting_up) = tokio::join!(
        app.post(&close, Value::Null, &admin),
        app.post(&close, Value::Null, &admin),
        login(&app, PASSWORD),
        app.send(
            "POST",
            "devices/register",
            json!({"name": "racing laptop"}),
            Some(&owner)
        ),
    );
    assert_eq!(closing["status"], "disabled");
    assert_eq!(duplicate["status"], "disabled");
    assert!(matches!(signing_in.0, 200 | 401));
    assert!(matches!(setting_up.0, 200 | 401));
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM web_sessions WHERE person_id = $1 AND revoked_at IS NULL",
    )
    .bind(&person)
    .fetch_one(app.db.store.pool())
    .await
    .unwrap();
    assert_eq!(live, 0, "even a login that finished first was signed out");
    let first_closes = app.get("auth/audit?type=account_closed", &admin).await;
    assert_eq!(first_closes.as_array().unwrap().len(), 1);

    let (closing, opening) = tokio::join!(
        app.post(&close, Value::Null, &admin),
        app.post(&open, json!({"disconnect_devices": true}), &admin),
    );
    assert_eq!(closing["status"], "disabled");
    assert_eq!(opening["status"], "active");
    let rows = app.get("auth/accounts", &admin).await;
    let final_account = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["person_id"] == person)
        .unwrap();
    let expected_closes = if final_account["status"] == "active" {
        1
    } else {
        2
    };
    let closes = app.get("auth/audit?type=account_closed", &admin).await;
    assert_eq!(closes.as_array().unwrap().len(), expected_closes);
    if let Some(token) = setting_up.1["token"].as_str() {
        assert_eq!(
            app.send("GET", "auth/me", Value::Null, Some(token)).await.1["code"],
            "unauthorized"
        );
    }
    if let Some(token) = signing_in.1["token"].as_str() {
        assert_eq!(
            app.send("GET", "devices", Value::Null, Some(token)).await.1["code"],
            "session_required"
        );
    }
    app.post(&open, json!({}), &admin).await;
    assert!(matches!(
        app.db
            .store
            .register_device(&person, None, "stale session", Some(&owner))
            .await,
        Err(cairn_store::StoreError::SessionRequired)
    ));
    app.finish().await;
}

#[tokio::test]
async fn transfer_waits_for_account_status_and_refuses_a_closed_member() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let owner = app.member(&admin, "owner").await;
    let admin_device = app.device(&admin, "admin laptop").await;
    let member_device = app.device(&owner, "member laptop").await;
    let person = app.get("auth/me", &owner).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let project = app
        .project(&admin_device, "github.com/example/fixtures")
        .await;
    app.post(
        "projects/init",
        json!({"project_id": project, "repository": "github.com/example/fixtures"}),
        &member_device,
    )
    .await;
    let route = format!("projects/{project}/ownership");
    let body = json!({"personId": person});
    // A project whose owner is not the admin, with the same person as a member.
    let third = app.member(&admin, "third").await;
    let third_device = app.device(&third, "third laptop").await;
    let theirs = app.project(&third_device, "github.com/example/other").await;
    app.post(
        "projects/init",
        json!({"project_id": theirs, "repository": "github.com/example/other"}),
        &member_device,
    )
    .await;

    let (status, error) = {
        // Hold the same row lock and status update as close, so transfer waits for the
        // new account status before choosing the new owner.
        let mut closing = app.db.store.pool().begin().await.unwrap();
        sqlx::query("UPDATE accounts SET status = 'disabled' WHERE person_id = $1")
            .bind(&person)
            .execute(&mut *closing)
            .await
            .unwrap();
        let transfer = app.send("POST", &route, body.clone(), Some(&admin));
        tokio::pin!(transfer);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(250), &mut transfer)
                .await
                .is_err()
        );
        closing.commit().await.unwrap();
        transfer.await
    };
    assert_eq!(status, 409);
    assert_eq!(
        error["error"],
        "cannot transfer a project to a closed account"
    );
    let owner_after: String =
        sqlx::query_scalar("SELECT owner_id FROM projects WHERE project_id = $1")
            .bind(&project)
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    assert_ne!(owner_after, person);
    // That owner is not told that the account is closed.
    let (status, error) = app
        .send(
            "POST",
            &format!("projects/{theirs}/ownership"),
            body.clone(),
            Some(&third),
        )
        .await;
    assert_eq!(
        (status, error["error"].as_str()),
        (409, Some("this member cannot own a project now"))
    );

    app.post(&format!("auth/accounts/{person}/open"), json!({}), &admin)
        .await;
    assert_eq!(
        app.send("GET", "devices", Value::Null, Some(&owner))
            .await
            .0,
        401
    );
    assert_eq!(app.send("POST", &route, body, Some(&admin)).await.0, 204);
    let new_owner: String =
        sqlx::query_scalar("SELECT owner_id FROM projects WHERE project_id = $1")
            .bind(&project)
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(new_owner, person);
    app.finish().await;
}
