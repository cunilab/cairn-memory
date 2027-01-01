//! Programs of 0.1 on a server of 0.2.0: their routes read and write the new memories. The whole `cairn` of
//! 0.1.24 runs in `scripts/smoke_older.sh`.

mod common;

use common::App;
use common::v2::{Session, World, rule, world};
use serde_json::{Value, json};

fn note(more: Value) -> Value {
    let mut note = json!({
        "kind": "fact", "title": "Staging port", "summary": "Staging runs on port 4100.", "reason": "Seen in compose.yaml."
    });
    note.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    note
}

async fn old_rows(w: &World) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM memories")
        .fetch_one(w.app.db.store.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn what_an_older_cairn_saves_everybody_reads() {
    let Some(w) = world().await else { return };
    let (app, old, here) = (&w.app, w.ann.token.as_str(), json!({"project_id": w.shop}));
    let saved = app
        .post(
            "remember",
            note(json!({"context": here, "session_id": "old-1", "scope": "project"})),
            old,
        )
        .await;
    let code = saved["id"].as_str().unwrap();
    assert_eq!(
        (&saved["status"], &saved["deduplicated"]),
        (&json!("active"), &json!(false))
    );
    // A newer cairn of a teammate gets it by itself.
    let bob = Session::new(&w, &w.bob, "bob-2");
    assert_eq!(bob.says("on which port does staging run?").await, [code]);
    let memory = app
        .v2(&w.bob, "GET", &format!("memories/{code}"), json!(null))
        .await;
    assert_eq!(
        memory["more"],
        "Title: Staging port\nReason: Seen in compose.yaml."
    );
    assert_eq!(memory["rule"], false);

    // The same again is the same. And what the newer one saves is there for the older one.
    let again = app
        .post("remember", note(json!({"context": here})), old)
        .await;
    assert_eq!(
        (&again["id"], &again["deduplicated"]),
        (&json!(code), &json!(true))
    );
    let new = app
        .keep(
            &w.bob,
            "Redis sessions expire after 9 hours. Ask Sam.",
            json!({"topic": "Redis"}),
        )
        .await;
    let found = app
        .post(
            "search",
            json!({"query": "redis sessions", "context": here}),
            old,
        )
        .await;
    let card = &found["results"][0];
    assert_eq!((&card["id"], &card["kind"]), (&json!(new), &json!("fact")));
    assert_eq!(card["title"], "Redis sessions expire after 9 hours");
    let got = app
        .post(
            "get",
            json!({"ids": [new, "mem_nobody"], "detail": true}),
            old,
        )
        .await;
    assert_eq!(got["memories"][0]["scope"], "project");
    assert_eq!(got["missing"], json!(["mem_nobody"]));

    // A correction. The old one leads to it.
    let correction =
        note(json!({"context": here, "summary": "Staging runs on port 4200.", "supersedes": code}));
    let newer = app.post("remember", correction, old).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(app.state(&w.bob, code).await, "replaced");
    let got = app
        .post("get", json!({"ids": [code], "timeline": true}), old)
        .await;
    assert_eq!(got["memories"][0]["status"], "superseded");
    assert_eq!(got["memories"][0]["timeline"][0]["id"], newer);
    // Two that disagree are an open pair.
    let other = note(
        json!({"context": here, "summary": "Staging moved to port 4300 in May.", "contradicts": newer}),
    );
    let other = app.post("remember", other, old).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let pairs = app
        .v2(&w.ann, "GET", &format!("memories/{other}"), json!(null))
        .await;
    assert_eq!(pairs["open_pairs"][0]["code"], newer);

    assert_eq!(old_rows(&w).await, 0, "the old table stays as it is");
    w.app.finish().await;
}

#[tokio::test]
async fn an_older_cairn_makes_no_rule_and_forgets_nothing() {
    let Some(w) = world().await else { return };
    let (app, old, here) = (&w.app, w.ann.token.as_str(), json!({"project_id": w.shop}));
    let wanted = note(
        json!({"kind": "rule", "title": "Push", "summary": "Never push to main.", "context": here}),
    );
    let saved = app.post("remember", wanted, old).await;
    let code = saved["id"].as_str().unwrap();
    assert!(
        saved["hints"][0]
            .as_str()
            .unwrap()
            .contains("Run `cairn update`"),
        "{saved}"
    );
    let memory = app
        .v2(&w.ann, "GET", &format!("memories/{code}"), json!(null))
        .await;
    assert_eq!(
        (&memory["rule"], &memory["state"]),
        (&json!(false), &json!("current"))
    );

    // Wrong and forgotten: in doubt here, gone there.
    let reply = app.post("forget", json!({"id": code}), old).await;
    assert_eq!(reply, json!({"id": code, "status": "forgotten"}));
    assert_eq!(app.state(&w.ann, code).await, "disputed");
    assert_eq!(
        app.post("get", json!({"ids": [code]}), old).await["missing"],
        json!([code])
    );
    let found = app
        .post(
            "search",
            json!({"query": "push to main", "context": here}),
            old,
        )
        .await;
    assert_eq!(found["results"], json!([]));

    // The words of a person stay, and the older program hears why.
    let said = rule(&w, &w.ann, "Deploy only on Mondays.", json!({})).await;
    let (status, reply) = app
        .send("POST", "forget", json!({"id": said}), Some(old))
        .await;
    assert_eq!(
        (status, &reply["code"]),
        (403, &json!("needs_person")),
        "{reply}"
    );
    assert_eq!(app.state(&w.ann, &said).await, "current");
    let found = app
        .post(
            "search",
            json!({"query": "deploy mondays", "kind": "rule", "context": here}),
            old,
        )
        .await;
    assert_eq!(found["results"][0]["kind"], "rule");

    // For everybody: it waits until somebody says it is right, as in 0.1.
    let all = note(json!({"scope": "global", "summary": "ripgrep skips hidden files."}));
    let waits = app.post("remember", all, old).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(app.state(&w.ann, &waits).await, "waiting");
    let vote = app
        .post("feedback", json!({"id": waits, "vote": "helpful"}), old)
        .await;
    assert_eq!(vote, json!({"id": waits, "status": "active"}));
    assert_eq!(app.state(&w.ann, &waits).await, "current");
    // A script, by its context.
    let script = note(
        json!({"summary": "CI takes nine minutes.", "context": {"project_id": w.shop, "origin": "automation"}}),
    );
    let held = app.post("remember", script, old).await;
    assert_eq!(held["status"], "held");
    assert_eq!(
        app.state(&w.ann, held["id"].as_str().unwrap()).await,
        "waiting"
    );
    w.app.finish().await;
}

#[tokio::test]
async fn its_hooks_get_the_same_moments_inside_their_limits() {
    let Some(w) = world().await else { return };
    let (app, old, here) = (
        &w.app,
        w.ann.token.as_str(),
        json!({"project_id": w.shop, "branch": "main"}),
    );
    let never = rule(&w, &w.ann, "Never push to main.", json!({})).await;
    let port = app
        .keep(
            &w.ann,
            "Staging runs on port 4100.",
            json!({"topic": "Staging"}),
        )
        .await;
    let hang = app
        .keep(
            &w.ann,
            "npm test hangs in CI. Use npm run test:ci.",
            json!({"topic": "npm", "instead_of": ["npm test"]}),
        )
        .await;
    let limits = app
        .keep(
            &w.ann,
            "The upload limit stands in limits.toml.",
            json!({"topic": "Uploads", "check": [{"path": "limits.toml", "has": "50MB"}]}),
        )
        .await;

    let brief = app
        .post(
            "session/brief",
            json!({"session_id": "old-2", "context": here}),
            old,
        )
        .await;
    let text = brief["brief"].as_str().unwrap();
    for code in [&never, &port, &hang, &limits] {
        assert!(text.contains(code.as_str()), "{code}: {text}");
    }
    assert!(text.len() <= brief["max_bytes"].as_u64().unwrap() as usize);
    assert_eq!(brief["project_name"], "Shop");
    // It doesn't ask for new rules with every tool. They come with the next message.
    assert!(brief["rule_cards"].is_null() && brief["new_rules"].is_null());
    let cards = app
        .post(
            "session/rule-cards",
            json!({"session_id": "old-2", "context": here}),
            old,
        )
        .await;
    assert_eq!(cards["text"], "");

    let say = async |session: &str, prompt: &str| {
        let body = json!({"session_id": session, "prompt": prompt, "context": here});
        app.post("session/prompt-recall", body, old).await["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // Each comes once in a session.
    let first = say("old-3", "On which port does staging run today?").await;
    assert!(first.contains(&port) && first.len() <= 300, "{first}");
    assert_eq!(
        say("old-3", "On which port does staging run today?").await,
        ""
    );

    let run = async |session: &str, more: Value| {
        let mut body = json!({"session_id": session, "project_id": w.shop, "command": "npm test"});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        app.post("session/command-recall", body, old).await["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let warned = run("old-4", json!({})).await;
    assert!(warned.contains(&hang) && warned.len() <= 300, "{warned}");
    assert_eq!(run("old-4", json!({})).await, "");
    let failed = run(
        "old-5",
        json!({"error_tail": "npm error: staging port 4100 is in use\n"}),
    )
    .await;
    assert!(failed.contains(&hang) && failed.len() <= 300, "{failed}");

    let file = json!({"session_id": "old-6", "path": "limits.toml", "context": here});
    let topic = app.post("session/topic", file, old).await;
    let card = topic["card"].as_str().unwrap();
    assert!(
        card.contains(&limits) && card.contains("[not checked]") && card.len() <= 300,
        "{card}"
    );

    // The app and `cairn why` know what the older program showed.
    let why = app
        .v2(
            &w.ann.with(json!({"session": "old-3"})),
            "GET",
            &format!("why/{port}"),
            json!(null),
        )
        .await;
    let moments = why["moments"].as_array().unwrap();
    assert!(
        moments
            .iter()
            .any(|it| it["shown"] == true && it["moment"] == "message"),
        "{why}"
    );
    // What its git check says about files changes nothing.
    let state =
        json!({"project_id": w.shop, "branch": "main", "missing": [], "merged_branches": []});
    let _ = app
        .send("POST", "session/repo-state", state, Some(old))
        .await;
    assert_eq!(old_rows(&w).await, 0);
    w.app.finish().await;
}

#[tokio::test]
async fn a_chat_of_an_older_hermes_reads_only_itself() {
    let Some(w) = world().await else { return };
    let (app, old) = (&w.app, w.ann.token.as_str());
    rule(&w, &w.ann, "Never push to main.", json!({})).await;
    let mine = app
        .keep(
            &w.ann,
            "My train leaves at nine.",
            json!({"topic": "Train", "space": "me"}),
        )
        .await;
    let chat = |letter: &str, kind: &str| json!({"chat": {"platform": "telegram", "kind": kind, "chat_id_hash": letter.repeat(64)}});
    let saved = app
        .post("remember", note(json!({"summary": "The train to the fair leaves at ten.", "context": chat("a", "group")})), old)
        .await;
    let code = saved["id"].as_str().unwrap().to_owned();
    for (letter, kind, expected) in [
        ("a", "group", vec![code.clone()]),
        ("b", "group", vec![]),
        ("c", "dm", vec![]),
    ] {
        let found = app
            .post(
                "search",
                json!({"query": "when does the train leave", "context": chat(letter, kind)}),
                old,
            )
            .await;
        assert_eq!(common::ids(&found), expected, "{letter} {kind}");
    }
    let brief =
        json!({"session_id": format!("hchat_{}", "a".repeat(32)), "context": chat("a", "group")});
    let brief = app.post("session/brief", brief, old).await["brief"].to_string();
    assert!(
        brief.contains(&code) && !brief.contains(&mine) && !brief.contains("push to main"),
        "{brief}"
    );
    // Somebody else may have written it, so it has no power.
    let there = common::v2::Who::agent(
        old,
        json!({"session": "h", "place": {"kind": "chat", "id": "a".repeat(64), "owner": true, "audience": "one"}}),
    );
    let memory = app
        .v2(&there, "GET", &format!("memories/{code}"), json!(null))
        .await;
    assert_eq!(memory["heard_from"], "outside");
    w.app.finish().await;
}

/// A store of 0.1 is moved, and both generations of programs go on with it.
#[tokio::test]
async fn a_moved_memory_answers_to_its_old_id() {
    let Some(mut app) = App::new().await else {
        return;
    };
    let web = app.admin("ann").await;
    let token = app.device(&web, "laptop").await;
    let shop = app.project(&token, "git.example.test/shop").await;
    let here = json!({"project_id": shop});
    let id = app
        .save(&token, note(json!({"scope": "project", "context": here})))
        .await;
    app = app.switched_on().await;
    let (status, got) = app
        .send("POST", "get", json!({"ids": [id]}), Some(&token))
        .await;
    assert_eq!(status, 200);
    let code = got["memories"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(got["memories"][0]["reason"], "Seen in compose.yaml.");

    let ann = common::v2::Who::agent(
        &token,
        json!({"session": "ann-9", "project": shop, "agent": "claude"}),
    );
    let says = async |session: &str| {
        let who = ann.with(json!({"session": session}));
        app.v2(
            &who,
            "POST",
            "recall",
            json!({"moment": "message", "text": "on which port does staging run?"}),
        )
        .await["items"][0]
            .clone()
    };
    let today = cairn_core::v2::rows::day(cairn_core::id::now_seconds());
    assert_eq!(says("a").await["marks"], json!([format!("from {today}")]));
    // Somebody confirms it, under either name.
    let settled = app.settle_v2(&ann, &id, "right", json!({})).await;
    assert_eq!(settled["memories"][0]["code"], code);
    assert!(settled["nothing_changed"].is_null(), "{settled}");
    assert!(says("b").await["marks"].is_null());
    let again = app.settle_v2(&ann, &code, "right", json!({})).await;
    assert_eq!(again["nothing_changed"], true);
    app.finish().await;
}
