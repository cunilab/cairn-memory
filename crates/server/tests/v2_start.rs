//! The start of a server: its link, slow sign-ins, the test of the install line and the backups of Settings.

mod common;

use axum::body::{Body, to_bytes};
use axum::http::Request;
use cairn_store::v2::Link;
use common::v2::Who;
use common::{App, PASSWORD};
use serde_json::{Value, json};
use std::path::PathBuf;
use tower::ServiceExt;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("cairn-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        Self(folder)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn post(app: &App, path: &str, body: Value) -> (u16, Value) {
    app.send("POST", path, body, None).await
}

#[tokio::test]
async fn a_stranger_never_makes_the_first_account() {
    let folder = Folder::new("start");
    let Some(app) = App::new_unstarted(&folder.0).await else {
        return;
    };
    let account = json!({"email": "sam@example.test", "password": PASSWORD});
    let (status, _) = post(&app, "auth/bootstrap", account.clone()).await;
    assert_eq!(status, 403);
    let begin =
        |secret: &str| json!({"secret": secret, "email": "sam@example.test", "password": PASSWORD});
    assert_eq!(post(&app, "v2/start", begin("start-guess")).await.0, 404);

    let link = app
        .db
        .store
        .start_link(Link::FirstAccount)
        .await
        .unwrap()
        .unwrap();
    let page = async || post(&app, "v2/start/page", json!({"secret": link})).await;
    assert_eq!(
        page().await,
        (
            200,
            json!({"new_password": false, "used": false, "computer": null})
        )
    );
    let (status, session) = post(&app, "v2/start", begin(&link)).await;
    assert_eq!(
        (status, &session["account"]["is_admin"]),
        (200, &json!(true))
    );
    assert_eq!(post(&app, "v2/start", begin(&link)).await.0, 404);

    // The install line goes on, and its page shows how.
    let key = app
        .db
        .store
        .key_of_this_computer("server")
        .await
        .unwrap()
        .unwrap();
    let agent = Who::agent(&key, json!({"agent": "claude-code", "session": "s"}));
    assert_eq!(
        app.v2(&agent, "POST", "try", json!({})).await,
        json!({"works": true})
    );
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM items")
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(kept, 0, "the test leaves nothing behind");
    let computer = json!({"connected": ["Claude Code"], "works": true, "problem": null});
    let told = json!({"secret": link, "told": computer});
    assert_eq!(post(&app, "v2/start/told", told).await.0, 200);
    assert_eq!(
        page().await,
        (
            200,
            json!({"new_password": false, "used": true, "computer": computer})
        )
    );
    app.finish().await;
}

#[tokio::test]
async fn wrong_passwords_slow_down_and_lock_nobody_out() {
    let folder = Folder::new("slow");
    let Some(app) = App::new_unstarted(&folder.0).await else {
        return;
    };
    let link = app
        .db
        .store
        .start_link(Link::FirstAccount)
        .await
        .unwrap()
        .unwrap();
    let account = json!({"secret": link, "email": "sam@example.test", "password": PASSWORD});
    assert_eq!(post(&app, "v2/start", account).await.0, 200);
    let sign_in = |email: &str, password: &str| json!({"email": email, "password": password});
    let started = std::time::Instant::now();
    for email in ["sam@example.test", "Sam@Example.test "] {
        assert_eq!(
            post(&app, "auth/login", sign_in(email, "wrong password"))
                .await
                .0,
            401
        );
    }
    assert!(started.elapsed().as_millis() >= 1000);
    // The right one still opens, a little later.
    let right = sign_in("sam@example.test", PASSWORD);
    assert_eq!(post(&app, "auth/login", right.clone()).await.0, 200);
    let started = std::time::Instant::now();
    assert_eq!(post(&app, "auth/login", right).await.0, 200);
    assert!(started.elapsed().as_millis() < 1000);
    app.finish().await;
}

/// From one server to another that is empty: everybody signs in as before, and the memories are there.
#[tokio::test]
async fn a_backup_moves_to_a_new_server() {
    let (one, two) = (Folder::new("old-server"), Folder::new("new-server"));
    let Some(old) = App::new_v2().await else {
        return;
    };
    let mut old = old;
    old.state.backups = Some(cairn_store::backup::Backups::new(
        &old.db.store,
        old.db.url(),
        one.0.clone(),
        None,
    ));
    old.router = cairn_server::router(old.state.clone());
    let web = old.admin("sam").await;
    let member = old.member(&web, "kim").await;
    let agent = Who::agent(
        &old.device(&web, "laptop").await,
        json!({"agent": "codex", "session": "s"}),
    );
    let code = old
        .keep(&agent, "The staging server restarts at 04:00.", json!({}))
        .await;

    // Only the administrator asks for one. The program that makes them looks at this mark.
    assert_eq!(
        old.send("POST", "v2/server/backup", json!({}), Some(&member))
            .await
            .0,
        403
    );
    old.post("v2/server/backup", json!({}), &web).await;
    let backups = old.state.backups.clone().unwrap();
    let name = backups
        .make(cairn_store::backup::Kind::Now)
        .await
        .unwrap()
        .name
        .unwrap();
    let page = old.get("v2/server", &web).await;
    assert_eq!(page["last_backup"]["name"], json!(name));
    assert_eq!(page["last_backup"]["memories"], json!(1));
    assert_eq!(page["backups"][0]["name"], json!(name));
    let path = format!("v2/server/backups/{name}");
    assert_eq!(
        old.send("GET", &path, Value::Null, Some(&member)).await.0,
        403
    );
    assert_eq!(
        old.send(
            "GET",
            "v2/server/backups/..%2F.env",
            Value::Null,
            Some(&web)
        )
        .await
        .0,
        404
    );
    let (status, headers, file) = old
        .send_raw("GET", &path, Value::Null, Some(&web), &[])
        .await;
    assert_eq!(
        (status, headers["content-length"].to_str().unwrap()),
        (200, &*file.len().to_string())
    );

    let Some(new) = App::new_unstarted(&two.0).await else {
        return;
    };
    // In a real server the schema has the same name. Here each test has its own, so the file is made for it.
    let (from, to) = (
        old.db.store.schema().to_owned(),
        new.db.store.schema().to_owned(),
    );
    let upload = async |secret: &str, file: Vec<u8>| {
        let request = Request::post("/cairn-memory/v2/start/backup")
            .header("cairn-start", secret)
            .body(Body::from(file))
            .unwrap();
        let reply = new.router.clone().oneshot(request).await.unwrap();
        let status = reply.status().as_u16();
        (
            status,
            to_bytes(reply.into_body(), usize::MAX).await.unwrap(),
        )
    };
    assert_eq!(upload("start-guess", file.to_vec()).await.0, 404);
    let link = new
        .db
        .store
        .start_link(Link::FirstAccount)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(upload(&link, b"no backup at all".to_vec()).await.0, 400);
    // The link still works after a wrong file.
    assert_eq!(
        post(&new, "v2/start/page", json!({"secret": link})).await.0,
        200
    );
    if from == to {
        unreachable!("each test has a schema of its own");
    }
    rename(&old, &from, &to, &new, &one.0).await;
    let (status, _) = upload(&link, std::fs::read(one.0.join("renamed.dump")).unwrap()).await;
    assert_eq!(status, 200);
    tokio::time::timeout(std::time::Duration::from_secs(1), new.state.stop.notified())
        .await
        .expect("the server starts again");
    let new = new.switched_on().await;
    let found = new
        .v2(&agent, "GET", &format!("memories/{code}"), Value::Null)
        .await;
    assert!(found.to_string().contains("04:00"), "{found}");
    let right = json!({"email": "kim@example.test", "password": PASSWORD});
    assert_eq!(post(&new, "auth/login", right).await.0, 200);
    let sql = "SELECT nspname::text FROM pg_namespace WHERE nspname LIKE $1";
    let kept: Vec<String> = sqlx::query_scalar(sql)
        .bind(format!("{to}_before_%"))
        .fetch_all(new.db.store.pool())
        .await
        .unwrap();
    for schema in kept {
        let drop = format!("DROP SCHEMA {schema} CASCADE");
        sqlx::query(&drop)
            .execute(new.db.store.pool())
            .await
            .unwrap();
    }
    new.finish().await;
    old.finish().await;
}

/// The old server's schema under the name of the new one, for the moment of its dump.
async fn rename(old: &App, from: &str, to: &str, new: &App, folder: &std::path::Path) {
    let run = async |sql: String| {
        sqlx::query(&sql)
            .execute(new.db.store.pool())
            .await
            .unwrap();
    };
    run(format!("ALTER SCHEMA {to} RENAME TO {to}_aside")).await;
    run(format!("ALTER SCHEMA {from} RENAME TO {to}")).await;
    let backups =
        cairn_store::backup::Backups::new(&new.db.store, old.db.url(), folder.into(), None);
    let made = backups.make(cairn_store::backup::Kind::Now).await;
    run(format!("ALTER SCHEMA {to} RENAME TO {from}")).await;
    run(format!("ALTER SCHEMA {to}_aside RENAME TO {to}")).await;
    let name = made.unwrap().name.unwrap();
    std::fs::rename(folder.join(name), folder.join("renamed.dump")).unwrap();
}
