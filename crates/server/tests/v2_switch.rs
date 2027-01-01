//! `CAIRN_V2=1` is the only way to the tables of 0.2.0. These tests start the real program, as Docker
//! does.

mod common;

use cairn_server::{AppState, router};
use cairn_store::Store;
use cairn_store::testing::{TestDb, catalog};
use common::{App, ids};
use serde_json::json;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

/// A table that comes later also needs a decision: is it history? See `migrations/v2/0002_history.sql`.
const NEW_TABLES: [&str; 31] = [
    "deliveries",
    "error_ends",
    "errors",
    "file_uses",
    "files",
    "help_days",
    "item_alarms",
    "item_asks",
    "item_checks",
    "item_files",
    "item_from",
    "item_held",
    "item_log",
    "item_names",
    "item_origin",
    "item_rests",
    "item_source",
    "item_vectors",
    "items",
    "pairs",
    "person_days",
    "project_removed",
    "project_runs",
    "project_stack",
    "repairs",
    "spaces",
    "start_links",
    "subjects",
    "teams",
    "work_log",
    "works",
];

/// Starts `cairn-server` on a schema, waits until it listens and stops it. By then every migration
/// has run.
fn start(url: &str, schema: &str, v2: Option<&str>) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cairn-server"));
    command
        .args(["--bind", "127.0.0.1:0", "--schema", schema])
        .env("CAIRN_DATABASE_URL", url)
        .env_remove("CAIRN_EMBEDDING_MODEL_DIR")
        .env_remove("CAIRN_V2")
        .stdout(Stdio::piped());
    if let Some(value) = v2 {
        command.env("CAIRN_V2", value);
    }
    let mut server = command.spawn().expect("start cairn-server");
    // It may say first what it copied.
    let line = BufReader::new(server.stdout.take().unwrap())
        .lines()
        .map(|line| line.unwrap())
        .find(|line| line.contains("listening"));
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(line.is_some(), "no server");
}

/// The names of the tables in a catalog.
fn tables(catalog: &[String]) -> BTreeSet<String> {
    let columns = catalog
        .iter()
        .filter_map(|line| line.strip_prefix("column "));
    columns
        .filter_map(|column| Some(column.split_once('.')?.0.to_owned()))
        .collect()
}

/// What the files of 0.1 make when somebody runs them by hand, without any code of Cairn.
async fn made_by_hand(db: &TestDb) -> Vec<String> {
    let schema = format!("{}_hand", db.store.schema());
    let store = Store::connect(db.url(), &schema).await.unwrap();
    let run = async |sql: &str| sqlx::raw_sql(sql).execute(store.pool()).await.unwrap();
    run(&format!("CREATE SCHEMA {schema}")).await;
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|end| end == "sql"))
        .collect();
    files.sort();
    for file in files {
        run(&std::fs::read_to_string(file).unwrap()).await;
    }
    let made = catalog(&store).await;
    run(&format!("DROP SCHEMA {schema} CASCADE")).await;
    store.pool().close().await;
    made
}

#[tokio::test]
async fn without_the_switch_a_start_makes_the_database_of_0_1() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let schema = format!("{}_off", db.store.schema());
    let store = Store::connect(db.url(), &schema).await.unwrap();
    let by_hand = made_by_hand(&db).await;
    assert!(by_hand.len() > 300, "{}", by_hand.len());
    for v2 in [None, Some("0"), Some("")] {
        start(db.url(), &schema, v2);
        assert_eq!(catalog(&store).await, by_hand, "CAIRN_V2: {v2:?}");
    }
    sqlx::raw_sql(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    store.pool().close().await;
    db.finish().await;
}

#[tokio::test]
async fn the_switch_only_adds_and_0_1_works_after_it_is_off_again() {
    let Some(mut app) = App::new().await else {
        return;
    };
    let (url, schema) = (app.db.url(), app.db.store.schema());
    let admin = app.admin("ann").await;
    let device = app.device(&admin, "laptop").await;
    let note = |title: &str| {
        json!({"kind": "fact", "scope": "personal", "title": title,
               "summary": format!("{title}, measured today."), "reason": "the test needs a reason"})
    };
    let older = app
        .save(&device, note("Uploads stop at fifty megabytes"))
        .await;

    let before = catalog(&app.db.store).await;
    start(url, schema, Some("1"));
    let after = catalog(&app.db.store).await;
    let changed: Vec<_> = before.iter().filter(|line| !after.contains(line)).collect();
    assert!(
        changed.is_empty(),
        "0.1 is no longer the same: {changed:#?}"
    );
    let added = &tables(&after) - &tables(&before);
    assert_eq!(added, BTreeSet::from(NEW_TABLES.map(str::to_owned)));

    start(url, schema, Some("1"));
    assert_eq!(catalog(&app.db.store).await, after, "a second start");
    start(url, schema, None);
    assert_eq!(catalog(&app.db.store).await, after, "switched off again");
    // As after a restart: connections that prepared nothing before the change.
    app.state = AppState::new(Store::connect(url, schema).await.unwrap(), None);
    app.router = router(app.state.clone());

    let newer = app
        .save(&device, note("Uploads are resumed after a break"))
        .await;
    let found = app
        .post("search", json!({"query": "uploads"}), &device)
        .await;
    let found = ids(&found);
    assert!(
        found.contains(&older) && found.contains(&newer),
        "{found:?}"
    );
    app.finish().await;
}
