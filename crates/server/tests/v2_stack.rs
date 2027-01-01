//! What a project uses, as `cairn` reads it from the lock files.

mod common;

use common::v2::{Who, World, world};
use serde_json::{Value, json};

async fn list(w: &World, project: &str) -> String {
    sqlx::query_scalar(
        "SELECT coalesce(string_agg(concat_ws(' ', subject, version, shelf), ', ' ORDER BY subject), '')
           FROM project_stack JOIN subjects USING (subject) WHERE project_id = $1",
    )
    .bind(project)
    .fetch_one(w.app.db.store.pool())
    .await
    .unwrap()
}

async fn send(w: &World, who: &Who, project: &str, uses: Value) -> (u16, Value) {
    let path = format!("projects/{project}/stack");
    w.app
        .v2_send(who, "POST", &path, json!({"uses": uses}))
        .await
}

#[tokio::test]
async fn the_list_is_what_the_lock_files_say_now() {
    let Some(w) = world().await else { return };
    let app = &w.app;
    // Nobody knew the package when the first lesson about it came.
    app.keep(&w.ann, "sqlx checks its queries.", json!({"about": "sqlx"}))
        .await;
    let first = json!([
        {"name": "sqlx", "version": "0.8.6", "shelf": "package"},
        {"name": "serde", "version": "1.0.228", "shelf": "package"},
        {"name": "own/@acme/pay", "version": "1.4.0", "shelf": "thing"},
        {"name": "rust", "shelf": "language"},
    ]);
    let (status, answer) = send(&w, &w.ann, &w.shop, first).await;
    assert_eq!((status, &answer["names"]), (200, &json!(4)), "{answer}");
    assert_eq!(
        list(&w, &w.shop).await,
        "own/@acme/pay 1.4.0 thing, rust language, serde 1.0.228 package, sqlx 0.8.6 package"
    );
    // A new version, and one that is gone.
    let second = json!([
        {"name": "sqlx", "version": "0.9.0", "shelf": "package"},
        {"name": "own/@acme/pay", "version": "1.4.0", "shelf": "thing"},
    ]);
    // On a branch it may never come.
    let branch = w.bob.with(json!({"branch": "try-9", "main": "main"}));
    assert_eq!(send(&w, &branch, &w.shop, second.clone()).await.0, 200);
    assert!(list(&w, &w.shop).await.contains("sqlx 0.8.6"));
    let main = w.bob.with(json!({"branch": "main", "main": "main"}));
    assert_eq!(send(&w, &main, &w.shop, second.clone()).await.0, 200);
    assert_eq!(
        list(&w, &w.shop).await,
        "own/@acme/pay 1.4.0 thing, sqlx 0.9.0 package"
    );
    // For a project without a list, a branch is better than nothing.
    let farm = w
        .ann
        .with(json!({"project": w.farm, "branch": "try-9", "main": "main"}));
    assert_eq!(send(&w, &farm, &w.farm, second).await.0, 200);
    assert!(list(&w, &w.farm).await.contains("sqlx 0.9.0"));

    // What no lock file says, and who can't say it.
    for wrong in [
        json!([{"name": "Ann Lee", "shelf": "person"}]),
        json!([{"name": "testing", "shelf": "practice"}]),
        json!([{"name": "@acme/pay", "shelf": "thing"}]),
        json!([{"name": "own/pay", "shelf": "package"}]),
    ] {
        assert_eq!(
            send(&w, &main, &w.shop, wrong.clone()).await.0,
            400,
            "{wrong}"
        );
    }
    assert_eq!(send(&w, &w.ann_app, &w.shop, json!([])).await.0, 403);
    let script = main.with(json!({"origin": "automation"}));
    assert_eq!(send(&w, &script, &w.shop, json!([])).await.0, 404);
    assert!(list(&w, &w.shop).await.contains("sqlx 0.9.0"));
}

#[tokio::test]
async fn a_package_of_the_project_isn_t_the_public_one() {
    let Some(w) = world().await else { return };
    let app = &w.app;
    let uses = json!([
        {"name": "own/@acme/pay", "version": "1.4.0", "shelf": "thing"},
        {"name": "own/kelp", "shelf": "thing"},
        {"name": "sqlx", "version": "0.8.6", "shelf": "package"},
    ]);
    assert_eq!(send(&w, &w.ann, &w.shop, uses).await.0, 200);
    let about = async |code: &str| -> (String, bool) {
        sqlx::query_as("SELECT about, general FROM items WHERE code = $1")
            .bind(code)
            .fetch_one(app.db.store.pool())
            .await
            .unwrap()
    };
    let lesson = |about: &str| json!({"about": about, "general": true});
    let mine = app
        .keep(&w.ann, "Start it with `--safe`.", lesson("kelp"))
        .await;
    assert_eq!(about(&mine).await.0, "own/kelp");
    // Its text names a private package, so it stays in the project.
    let named = app
        .keep(&w.ann, "Needs acme credentials first.", lesson("sqlx"))
        .await;
    assert_eq!(about(&named).await, ("sqlx".into(), false));
    let free = app
        .keep(
            &w.ann,
            "Run `cargo sqlx prepare` after a query changed.",
            lesson("sqlx"),
        )
        .await;
    assert_eq!(about(&free).await, ("sqlx".into(), true));
    // Agents write a name in several ways.
    let one = app
        .keep(
            &w.ann,
            "Listens on 5433 here.",
            json!({"about": "postgres"}),
        )
        .await;
    assert_eq!(about(&one).await.0, "postgresql");
}
