//! What the server repairs by itself, and what the page Fixes shows of it.

mod common;

use cairn_server::worker::hourly_jobs;
use cairn_store::StoreError;
use common::v2::{Who, World, world};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

async fn run(w: &World, sql: &str) {
    sqlx::raw_sql(sql)
        .execute(w.app.db.store.pool())
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
}

/// The page, as `fault place worked: what`, the newest first.
async fn page(w: &World) -> Vec<String> {
    let page = w.app.v2(&w.ann_app, "GET", "repairs", Value::Null).await;
    page.as_array()
        .unwrap()
        .iter()
        .map(|it| {
            format!(
                "{} {} {}: {}",
                it["fault"].as_str().unwrap(),
                it["place"].as_str().unwrap(),
                it["worked"],
                it["did"].as_str().unwrap()
            )
        })
        .collect()
}

async fn finds(w: &World, who: &Who) -> Vec<String> {
    let found = w
        .app
        .v2(
            who,
            "POST",
            "memories/search",
            json!({"query": "staging port"}),
        )
        .await;
    let items = found["items"].as_array();
    items
        .into_iter()
        .flatten()
        .map(|it| it["code"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn empty_and_double_projects_leave_the_lists_and_come_back() {
    let Some(w) = world().await else { return };
    let store = &w.app.db.store;
    let code = w
        .app
        .keep(&w.ann, "Staging runs on port 4100.", json!({}))
        .await;
    run(
        &w,
        &format!(
            "INSERT INTO projects (project_id, owner_id, repository, name, created_at)
             SELECT id, owner_id, repository, CASE id WHEN 'proj_other' THEN 'Another name' ELSE upper(name) END, now() - interval '9 days'
               FROM projects, unnest('{{proj_double,proj_others,proj_other}}'::text[]) id WHERE project_id = '{shop}';
             INSERT INTO projects (project_id, owner_id, repository, name, created_at)
             SELECT id, owner_id, 'git.example.test/' || id, id, now() - interval '40 days'
               FROM projects, unnest('{{proj_quiet,proj_busy}}'::text[]) id WHERE project_id = '{shop}';
             INSERT INTO project_members (project_id, person_id)
             SELECT p.project_id, p.owner_id FROM projects p WHERE p.project_id LIKE 'proj\\_double' OR p.project_id IN ('proj_others', 'proj_other', 'proj_quiet', 'proj_busy');
             INSERT INTO accounts (person_id, email, password_hash) VALUES ('zoe', 'zoe@example.test', 'x');
             INSERT INTO project_members (project_id, person_id) VALUES ('proj_others', 'zoe');
             INSERT INTO sessions (person_id, session_id, project_id, started_at, ended_at)
             SELECT owner_id, 'long', 'proj_busy', now() - interval '35 days', now() - interval '2 days' FROM projects WHERE project_id = '{shop}'",
            shop = w.shop
        ),
    )
    .await;
    store.repair_projects().await.unwrap();
    let shown = page(&w).await;
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(
        shown.contains(&"double_project server true: SHOP: an empty double. Agents there now use the one with the memories".to_owned())
            && shown.contains(&"empty_project server true: proj_quiet: no memory, and no session for 30 days. Off the lists until the next session".to_owned()),
        "{shown:?}"
    );
    let state = async |sql: &str| -> String {
        sqlx::query_scalar(sql)
            .fetch_one(store.pool())
            .await
            .unwrap()
    };
    // Zoe would get into Shop by it, and another name is another project.
    let led = "SELECT string_agg(project_id, ' ') FROM projects WHERE same_as IS NOT NULL";
    assert_eq!(state(led).await, "proj_double");

    // An agent there gets the memories of Shop, and saves into it.
    let there = w.ann.with(json!({"project": "proj_double"}));
    assert_eq!(finds(&w, &there).await, std::slice::from_ref(&code));
    let second = w
        .app
        .keep(&there, "Staging port 4200 is the old one.", json!({}))
        .await;
    assert!(finds(&w, &w.bob).await.contains(&second));
    let space = format!("SELECT space_id FROM items WHERE code = '{second}'");
    assert_eq!(state(&space).await, format!("in_{}", w.shop));
    assert!(
        finds(&w, &w.ann.with(json!({"project": "proj_others"})))
            .await
            .is_empty()
    );

    // The next session brings the quiet one back.
    let quiet =
        "SELECT (rests_since IS NOT NULL)::text FROM projects WHERE project_id = 'proj_quiet'";
    assert_eq!(state(quiet).await, "true");
    finds(&w, &w.bob.with(json!({"project": "proj_quiet"}))).await;
    assert_eq!(state(quiet).await, "true", "Bob isn't in it");
    finds(&w, &w.ann.with(json!({"project": "proj_quiet"}))).await;
    assert_eq!(state(quiet).await, "false");

    // Nothing is left to do, but for the project that is still quiet. And a memory that got into the double
    // after all makes it a project of its own again.
    run(
        &w,
        "UPDATE projects SET created_at = now() WHERE project_id = 'proj_quiet'",
    )
    .await;
    store.repair_projects().await.unwrap();
    assert_eq!(page(&w).await.len(), 2);
    run(&w, &format!("UPDATE items SET space_id = space_id WHERE false; INSERT INTO items (code, space_id, answer, state, saved_by, answer_hash)
        SELECT 'l4te', 'in_proj_double', 'Late', 'current', owner_id, 'h' FROM projects WHERE project_id = '{}'", w.shop)).await;
    store.repair_projects().await.unwrap();
    let led = "SELECT coalesce(string_agg(project_id, ' '), 'none') FROM projects WHERE same_as IS NOT NULL";
    assert_eq!(state(led).await, "none");
    w.app.finish().await;
}

#[tokio::test]
async fn a_stopped_job_runs_again_and_is_written_down() {
    let Some(w) = world().await else { return };
    let store = &w.app.db.store;
    let tries = AtomicU32::new(0);
    let stops = |times: u32| {
        let now = tries.fetch_add(1, Ordering::Relaxed);
        async move {
            match now < times {
                true => Err(StoreError::Validation("no connection".into())),
                false => Ok(()),
            }
        }
    };
    hourly_jobs(store, || stops(0), Duration::from_millis(1)).await;
    assert!(page(&w).await.is_empty(), "nothing was wrong");
    tries.store(0, Ordering::Relaxed);
    hourly_jobs(store, || stops(2), Duration::from_millis(1)).await;
    assert_eq!(
        page(&w).await,
        ["job server true: The hourly jobs stopped. Run again, and they ended"]
    );
    tries.store(0, Ordering::Relaxed);
    hourly_jobs(store, || stops(99), Duration::from_millis(1)).await;
    assert_eq!(tries.load(Ordering::Relaxed), 6);
    let newest = page(&w).await.remove(0);
    assert!(
        newest.starts_with("job server false: The hourly jobs stopped 6 times"),
        "{newest}"
    );
    w.app.finish().await;
}

#[tokio::test]
async fn a_computer_says_what_it_repaired() {
    let Some(w) = world().await else { return };
    let did = |fault: &str| json!({"repairs": [{"fault": fault, "did": "Codex: hooks were missing. Written again", "worked": true}]});
    w.app.v2(&w.bob, "POST", "repairs", did("agent")).await;
    let token = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
    let leak = json!({"repairs": [{"fault": "outbox", "did": format!("sent with {token}"), "worked": false}]});
    w.app.v2(&w.bob, "POST", "repairs", leak).await;
    let shown = page(&w).await;
    assert!(
        shown.contains(&"agent desk true: Codex: hooks were missing. Written again".to_owned()),
        "{shown:?}"
    );
    assert!(
        shown.len() == 2 && !shown.concat().contains(token),
        "{shown:?}"
    );
    // Only what a computer repairs, only from a computer, and only the administrator sees it.
    let (bob_page, _) = w.app.v2_send(&w.bob, "GET", "repairs", Value::Null).await;
    assert!(matches!(bob_page, 401 | 403));
    for (who, body) in [
        (&w.bob, did("backup")),
        (&w.bob, did("anything")),
        (&w.ann_app, did("agent")),
    ] {
        let (status, _) = w.app.v2_send(who, "POST", "repairs", body).await;
        assert!((400..500).contains(&status));
    }
    assert_eq!(page(&w).await.len(), 2);
    w.app.finish().await;
}
