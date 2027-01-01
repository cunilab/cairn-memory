//! Who is in a project: whoever works there with an account, until an owner takes them out.

mod common;

use common::v2::{Who, world};
use serde_json::{Value, json};

const ANSWER: &str = "Run make db-up before npm test.";

/// Another browser of somebody who has an account.
async fn login(app: &common::App, name: &str) -> String {
    let body = json!({"email": format!("{name}@example.test"), "password": common::PASSWORD});
    app.ok("POST", "auth/login", body, None).await["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn the_first_request_from_a_project_is_enough_and_the_file_alone_opens_nothing() {
    let Some(w) = world().await else { return };
    let app = &w.app;
    let code = app.keep(&w.ann, ANSWER, json!({})).await;
    let lee_web = app.member(&w.ann_app.token, "lee").await;
    let token = app.device(&lee_web, "lee-desktop").await;
    let at = |session: &str, project: Option<&str>| {
        let mut at = json!({"session": session, "agent": "codex"});
        if let Some(project) = project {
            at["project"] = json!(project);
        }
        Who::agent(&token, at)
    };
    let search = json!({"query": "npm test", "projects": ["all"]});
    let found = async |who: &Who| -> usize {
        let found = app.v2(who, "POST", "memories/search", search.clone()).await;
        found["items"].as_array().map_or(0, Vec::len)
    };
    // An account alone opens no project, and its ID alone opens no server.
    assert_eq!(found(&at("s1", None)).await, 0);
    assert_eq!(
        app.v2_send(
            &at("s1", None),
            "GET",
            &format!("memories/{code}"),
            Value::Null
        )
        .await
        .0,
        404
    );
    let stranger = Who::agent("cdt_nobody", json!({"session": "x", "project": w.shop}));
    assert_eq!(
        app.v2_send(&stranger, "POST", "memories/search", search.clone())
            .await
            .0,
        401
    );

    // Lee works in the folder. The first request lets him in, and each later one changes nothing.
    let lee = at("s2", Some(&w.shop));
    assert_eq!(found(&lee).await, 1);
    assert_eq!(
        found(&at("s3", None)).await,
        1,
        "his project, from everywhere"
    );
    let members = app
        .get(&format!("projects/{}/members", w.shop), &w.ann_app.token)
        .await;
    assert_eq!(members.as_array().unwrap().len(), 3);
    let joined: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE action = 'project_auto_joined' AND metadata->>'device' IS NOT NULL AND subject_id = $1")
        .bind(&w.shop)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(joined, 2, "Bob and Lee");

    // A project that the server doesn't know is no error, and a save says what to do.
    let unknown = at("s4", Some("proj_from_another_server"));
    assert_eq!(found(&unknown).await, 1);
    assert_eq!(
        app.refused(
            &unknown,
            "POST",
            "memories",
            json!({"answer": "Use tabs here.", "topic": "Style"})
        )
        .await,
        "not_found"
    );
    let mine = app
        .keep(&unknown, "Use tabs here.", json!({"space": "me"}))
        .await;
    assert_eq!(app.state(&unknown, &mine).await, "current");
    w.app.finish().await;
}

#[tokio::test]
async fn who_is_taken_out_stays_out_until_an_owner_adds_them_back() {
    let Some(w) = world().await else { return };
    let app = &w.app;
    let by_bob = app.keep(&w.bob, ANSWER, json!({})).await;
    let own = app
        .keep(
            &w.bob,
            "Bob likes short answers.",
            json!({"space": "me", "rule": false}),
        )
        .await;
    let bob_id: String = sqlx::query_scalar("SELECT saved_by FROM items WHERE code = $1")
        .bind(&by_bob)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    let bob_web = Who::app(&login(app, "bob").await);
    let path = |what: &str| format!("projects/{}/{what}", w.shop);
    let person = json!({"person_id": bob_id});
    // Only an owner, in the app, and never the owner.
    for who in [&bob_web, &w.bob, &w.ann] {
        let (status, _) = app
            .v2_send(who, "POST", &path("remove"), person.clone())
            .await;
        assert!(matches!(status, 401 | 403), "{status}");
    }
    let ann_id: String = sqlx::query_scalar("SELECT owner_id FROM projects WHERE project_id = $1")
        .bind(&w.shop)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(
        app.v2_send(
            &w.ann_app,
            "POST",
            &path("remove"),
            json!({"person_id": ann_id})
        )
        .await
        .0,
        403
    );

    app.v2(&w.ann_app, "POST", &path("remove"), person.clone())
        .await;
    let open = format!("memories/{by_bob}");
    // With his next request, also though he wrote it, and working there doesn't help.
    assert_eq!(app.v2_send(&w.bob, "GET", &open, Value::Null).await.0, 404);
    app.says(&w.bob, "Let me in again.").await;
    assert_eq!(app.v2_send(&w.bob, "GET", &open, Value::Null).await.0, 404);
    assert_eq!(
        app.refused(
            &w.bob,
            "POST",
            "memories",
            json!({"answer": "I am back.", "topic": "Team"})
        )
        .await,
        "not_found"
    );
    let (status, _) = app
        .send(
            "POST",
            "projects/init",
            json!({"project_id": w.shop, "repository": "git.example.test/shop"}),
            Some(&w.bob.token),
        )
        .await;
    assert_eq!(status, 403);
    assert_eq!(app.state(&w.bob, &own).await, "current", "his own stay his");
    // What he saved stays in the project, and the owner sees that he was there.
    assert_eq!(app.state(&w.ann, &by_bob).await, "current");
    let removed = app
        .v2(&w.ann_app, "GET", &path("removed"), Value::Null)
        .await;
    assert_eq!(removed[0]["person_id"], json!(bob_id));
    assert_eq!(removed.as_array().unwrap().len(), 1);
    assert_eq!(
        app.v2_send(&w.ann_app, "POST", &path("remove"), person.clone())
            .await
            .0,
        404
    );

    assert!(
        app.v2_send(&bob_web, "POST", &path("add-back"), person.clone())
            .await
            .0
            >= 400
    );
    app.v2(&w.ann_app, "POST", &path("add-back"), person.clone())
        .await;
    assert_eq!(app.state(&w.bob, &by_bob).await, "current");
    assert_eq!(
        app.v2(&w.ann_app, "GET", &path("removed"), Value::Null)
            .await,
        json!([])
    );
    // And out again: the same row, with a new date.
    app.v2(&w.ann_app, "POST", &path("remove"), person).await;
    assert_eq!(app.v2_send(&w.bob, "GET", &open, Value::Null).await.0, 404);
    w.app.finish().await;
}

#[tokio::test]
async fn a_closed_account_stops_at_once_and_the_administrator_does_what_its_owner_could() {
    let Some(w) = world().await else { return };
    let app = &w.app;
    // Bob owns Blog, and Lee works there.
    let bob_web = login(app, "bob").await;
    let blog = app
        .post(
            "projects/init",
            json!({"repository": "git.example.test/blog", "name": "Blog"}),
            &w.bob.token,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let lee_web = app.member(&w.ann_app.token, "lee").await;
    let lee = Who::agent(
        &app.device(&lee_web, "lee-desktop").await,
        json!({"session": "l1", "agent": "codex", "project": blog}),
    );
    let in_blog = w.bob.with(json!({"project": blog, "session": "b9"}));
    let shared = app
        .keep(&in_blog, "The blog is built with make.", json!({}))
        .await;
    let own = app
        .keep(&in_blog, "Bob writes at night.", json!({"space": "me"}))
        .await;
    assert_eq!(app.state(&lee, &shared).await, "current");
    let ids: Vec<(String, String)> =
        sqlx::query_as("SELECT split_part(email, '@', 1), person_id FROM accounts")
            .fetch_all(app.db.store.pool())
            .await
            .unwrap();
    let id = |name: &str| ids.iter().find(|(it, _)| it == name).unwrap().1.clone();

    let close = format!("accounts/{}/close", id("bob"));
    assert!(
        app.v2_send(&Who::app(&lee_web), "POST", &close, json!({}))
            .await
            .0
            >= 400
    );
    app.v2(&w.ann_app, "POST", &close, json!({})).await;
    assert_eq!(
        app.v2_send(&in_blog, "GET", &format!("memories/{shared}"), Value::Null)
            .await
            .0,
        401
    );
    assert_eq!(
        app.v2_send(&Who::app(&bob_web), "GET", "work", Value::Null)
            .await
            .0,
        401
    );
    // The shared one stays. His own is closed, also for the administrator.
    assert_eq!(app.state(&lee, &shared).await, "current");
    for who in [&lee, &w.ann, &w.ann_app] {
        assert_eq!(
            app.v2_send(who, "GET", &format!("memories/{own}"), Value::Null)
                .await
                .0,
            404
        );
    }
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM items i JOIN accounts a ON a.person_id = i.saved_by WHERE i.code = $1 AND a.closed_at IS NOT NULL")
        .bind(&own)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(kept, 1, "nothing deletes it");
    // Ann was never in Blog. As the administrator she takes Lee out, and adds him back.
    let lee_id = json!({"person_id": id("lee")});
    app.v2(
        &w.ann_app,
        "POST",
        &format!("projects/{blog}/remove"),
        lee_id.clone(),
    )
    .await;
    assert_eq!(
        app.v2_send(&lee, "GET", &format!("memories/{shared}"), Value::Null)
            .await
            .0,
        404
    );
    app.v2(
        &w.ann_app,
        "POST",
        &format!("projects/{blog}/add-back"),
        lee_id,
    )
    .await;
    assert_eq!(app.state(&lee, &shared).await, "current");
    w.app.finish().await;
}
