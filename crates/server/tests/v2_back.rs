//! The way back to 0.1, and forward again. `scripts/smoke_back.sh` does the same with the real server of 0.1.24.

mod common;

use common::App;
use common::v2::Who;
use serde_json::{Value, json};

/// A store of 0.1 with two people, moved to 0.2.0.
struct World {
    app: App,
    ann: Who,
    bob: Who,
    /// The sessions of the people in the app of 0.1.
    web: [String; 2],
    shop: String,
    old: [String; 4],
}

async fn world() -> Option<World> {
    let app = App::new().await?;
    let web = app.admin("ann").await;
    let ann = app.device(&web, "laptop").await;
    let shop = app.project(&ann, "git.example.test/shop").await;
    let bob_web = app.member(&web, "bob").await;
    let bob = app.device(&bob_web, "desk").await;
    let note = |title: &str, summary: &str| {
        json!({"kind": "fact", "title": title, "summary": summary, "reason": "Seen.", "scope": "project",
               "context": {"project_id": shop}})
    };
    let old = [
        app.save(&ann, note("Port", "Staging runs on port 4100."))
            .await,
        app.save(&ann, note("Uploads", "Uploads are limited to 50 MB."))
            .await,
        app.save(&bob, note("Queue", "Lock the queue before the order row."))
            .await,
        app.save(&ann, note("Cart", "The cart is kept for nine days."))
            .await,
    ];
    let who = |token: &str, session: &str| {
        Who::agent(
            token,
            json!({"session": session, "project": shop, "agent": "claude"}),
        )
    };
    Some(World {
        ann: who(&ann, "ann-1"),
        bob: who(&bob, "bob-1"),
        app: app.switched_on().await,
        web: [web, bob_web],
        shop,
        old,
    })
}

impl World {
    /// Each row of 0.1 as text, without what is made again from it.
    async fn rows(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT (to_jsonb(m) - 'embedding' - 'search_tsv')::text FROM memories m WHERE NOT starts_with(memory_id, 'mem_v2_') ORDER BY memory_id",
        )
        .fetch_all(self.app.db.store.pool())
        .await
        .unwrap()
    }

    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sql)
            .execute(self.app.db.store.pool())
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT count(*) FROM {sql}"))
            .fetch_one(self.app.db.store.pool())
            .await
            .unwrap()
    }

    async fn state(&self, who: &Who, id: &str) -> Value {
        let memory = self
            .app
            .v2(who, "GET", &format!("memories/{id}"), json!(null))
            .await;
        memory["state"].clone()
    }
}

/// What a program of 0.1 gets for these IDs.
async fn get(app: &App, token: &str, ids: &[&str]) -> Value {
    app.post(
        "get",
        json!({"ids": ids, "detail": true, "timeline": ids.len() == 1}),
        token,
    )
    .await
}

#[tokio::test]
async fn nothing_is_lost_on_the_way_back_and_forward_again() {
    let Some(mut w) = world().await else { return };
    let before = w.rows().await;
    // Nothing happened in 0.2.0: nothing is written in 0.1.
    let done = w.app.db.store.move_back().await.unwrap();
    assert_eq!(
        serde_json::json!(done),
        json!({"new": 0, "corrected": 0, "forgotten": 0, "other": 0, "accounts": 0, "removed": []})
    );
    assert_eq!(w.rows().await, before);
    w.app = w.app.switched_on().await;

    let (ann, bob) = (w.ann.clone(), w.bob.clone());
    let [port, uploads, queue, cart] = w.old.clone();
    let fixed = w
        .app
        .keep(
            &ann,
            "Staging runs on port 4200.",
            json!({"topic": "Staging", "replaces": port}),
        )
        .await;
    let warning = w
        .app
        .keep(
            &bob,
            "npm test hangs in CI. Use npm run test:ci.",
            json!({"topic": "npm", "instead_of": ["npm test"], "asks": ["why does CI hang"]}),
        )
        .await;
    let mine = w
        .app
        .keep(
            &ann,
            "My train leaves at nine.",
            json!({"topic": "Train", "space": "me"}),
        )
        .await;
    let first = w
        .app
        .keep(
            &ann,
            "Redis keeps sessions for 9 hours.",
            json!({"topic": "Redis"}),
        )
        .await;
    let second = w
        .app
        .keep(
            &ann,
            "Redis keeps sessions for 12 hours.",
            json!({"topic": "Redis", "replaces": first}),
        )
        .await;
    w.app.says(&ann, "never push to main").await;
    let rule = w
        .app
        .keep(
            &ann,
            "Never push to main.",
            json!({"rule": true, "said": "never push to main", "topic": "git"}),
        )
        .await;
    // An older program saves a decision here.
    let decision = w
        .app
        .post(
            "remember",
            json!({"kind": "decision", "title": "Font", "summary": "We use Inter.", "reason": "It was paid for.",
                   "fields": {"alternatives": ["Roboto"]}, "context": {"project_id": w.shop}}),
            &w.ann.token,
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    w.app.settle_v2(&bob, &uploads, "wrong", json!({})).await;
    let lost = Who::app(&w.web[0]);
    w.app
        .v2(
            &lost,
            "POST",
            &format!("memories/{cart}/settle"),
            json!({"choice": "forget"}),
        )
        .await;

    let done = w.app.db.store.move_back().await.unwrap();
    assert_eq!(
        (done.new, done.corrected, done.forgotten, done.other),
        (7, 1, 1, 1),
        "{done:?}"
    );
    // The one that nobody touched is the same, byte for byte.
    let after = w.rows().await;
    assert_eq!(after.iter().filter(|row| before.contains(row)).count(), 1);
    assert!(
        after
            .iter()
            .any(|row| row.contains(&queue) && before.contains(row))
    );

    // 0.1 runs again.
    w.app = w.app.switched_off();
    let id = |code: &str| format!("mem_v2_{code}");
    let token = w.ann.token.clone();
    let got = get(
        &w.app,
        &token,
        &[
            &port,
            &id(&fixed),
            &id(&rule),
            &id(&warning),
            &id(&decision),
            &id(&first),
        ],
    )
    .await;
    let memory = |n: usize| got["memories"][n].clone();
    assert!(got["missing"].is_null(), "{got}");
    assert_eq!(memory(0)["status"], "superseded");
    let line = get(&w.app, &token, &[&port]).await["memories"][0]["timeline"].to_string();
    assert!(line.contains(&id(&fixed)), "{line}");
    assert_eq!(
        (&memory(1)["summary"], &memory(1)["kind"]),
        (&json!("Staging runs on port 4200."), &json!("fact"))
    );
    assert_eq!(
        (&memory(2)["kind"], &memory(2)["reason"]),
        (
            &json!("rule"),
            &json!("The person said: never push to main")
        )
    );
    assert_eq!(memory(3)["kind"], "gotcha");
    assert_eq!(
        (&memory(4)["kind"], &memory(4)["fields"]),
        (&json!("decision"), &json!({"alternatives": ["Roboto"]}))
    );
    assert_eq!(memory(5)["status"], "superseded");
    // Forgotten is forgotten, and a teammate reads what is for the project and nothing else.
    assert_eq!(
        get(&w.app, &token, &[&cart]).await["missing"],
        json!([cart])
    );
    let theirs = get(&w.app, &w.bob.token, &[&id(&mine), &id(&rule)]).await;
    assert_eq!(theirs["missing"], json!([id(&mine)]));
    let found = w
        .app
        .post(
            "search",
            json!({"query": "redis sessions", "context": {"project_id": w.shop}}),
            &w.bob.token,
        )
        .await;
    assert_eq!(common::ids(&found)[0], id(&second));
    let brief = json!({"session_id": "old-1", "context": {"project_id": w.shop}});
    let brief = w.app.post("session/brief", brief, &w.bob.token).await["brief"].to_string();
    assert!(brief.contains("Never push to main"), "{brief}");

    // People go on with 0.1: one correction, one forgotten, one changed in the app, one new.
    let here = json!({"project_id": w.shop});
    let newest = w
        .app
        .post(
            "remember",
            json!({"kind": "fact", "title": "Port", "summary": "Staging runs on port 4300.", "reason": "Moved again.",
                   "scope": "project", "supersedes": id(&fixed), "context": here}),
            &token,
        )
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    w.app
        .post("forget", json!({"id": id(&warning)}), &w.bob.token)
        .await;
    // The same words with a detail change the row itself.
    let again = json!({"kind": "fact", "title": "Queue", "summary": "Lock the queue before the order row.", "scope": "project",
                       "reason": "Seen.", "detail": "Two workers took the same order.", "context": here});
    let reply = w.app.post("remember", again, &w.bob.token).await;
    assert_eq!(reply["id"], queue);

    // Forward again. Codes are the same, and nothing is there twice.
    let codes = w.count("items").await;
    w.app = w.app.switched_on().await;
    assert_eq!(
        w.count("items").await,
        codes + 2,
        "the new one and the changed one"
    );
    assert_eq!(w.state(&ann, &fixed).await, "replaced");
    assert_eq!(w.state(&ann, &newest).await, "current");
    assert_eq!(w.state(&ann, &warning).await, "retired");
    assert_eq!(w.state(&ann, &queue).await, "replaced");
    assert_eq!(w.state(&ann, &rule).await, "current");
    let now = w
        .app
        .v2(&ann, "GET", &format!("memories/{queue}"), json!(null))
        .await;
    let newer = now["replaced_by"]["code"].as_str().unwrap();
    let newer = w
        .app
        .v2(&ann, "GET", &format!("memories/{newer}"), json!(null))
        .await;
    assert_eq!(newer["answer"], "Lock the queue before the order row.");
    assert!(
        newer["more"]
            .as_str()
            .unwrap()
            .contains("Two workers took the same order.")
    );

    // And back once more: only what is new since then.
    let done = w.app.db.store.move_back().await.unwrap();
    assert_eq!(
        (done.new, done.corrected, done.forgotten, done.other),
        (1, 1, 0, 0),
        "{done:?}"
    );
    let again = w.app.db.store.move_back().await.unwrap();
    assert_eq!((again.new, again.corrected), (0, 0), "{again:?}");
    w.app.finish().await;
}

#[tokio::test]
async fn who_left_stays_out() {
    let Some(mut w) = world().await else { return };
    let cat_web = w.app.member(&w.web[0], "cat").await;
    let cat = w.app.device(&cat_web, "phone").await;
    w.sql(
        "INSERT INTO project_removed (project_id, person_id, removed_by)
           SELECT p.project_id, b.person_id, a.person_id FROM projects p, accounts a, accounts b WHERE a.email LIKE 'ann@%' AND b.email LIKE 'bob@%';
         DELETE FROM project_members WHERE person_id = (SELECT person_id FROM accounts WHERE email LIKE 'bob@%');
         UPDATE accounts SET closed_at = now() WHERE email LIKE 'cat@%'",
    )
    .await;
    let done = w.app.db.store.move_back().await.unwrap();
    assert_eq!(done.accounts, 1);
    assert_eq!(done.removed.len(), 1);
    assert!(done.removed[0].person.starts_with("bob@"));
    w.app = w.app.switched_off();

    // A closed account opens nothing in 0.1, not its key and not its password.
    let search = json!({"query": "staging port", "context": {"project_id": w.shop}});
    let (status, _) = w
        .app
        .send("POST", "search", search.clone(), Some(&cat))
        .await;
    assert!(status == 401 || status == 403, "{status}");
    let login = json!({"email": "cat@example.test", "password": common::PASSWORD});
    let (status, _) = w.app.send("POST", "auth/login", login, None).await;
    assert!(status == 401 || status == 403, "{status}");
    // Somebody removed works in the project, and still isn't in it.
    let note = json!({"kind": "fact", "title": "Mine", "summary": "I still work here.", "reason": "x", "scope": "project",
                      "context": {"project_id": w.shop}});
    let _ = w
        .app
        .send("POST", "remember", note, Some(&w.bob.token))
        .await;
    let found = w.app.post("search", search, &w.bob.token).await;
    assert!(!found.to_string().contains("4100"), "{found}");
    let (_, found) = w
        .app
        .send(
            "POST",
            "get",
            json!({"ids": [w.old[0]]}),
            Some(&w.bob.token),
        )
        .await;
    assert!(!found.to_string().contains("4100"), "{found}");
    w.app.finish().await;
}
