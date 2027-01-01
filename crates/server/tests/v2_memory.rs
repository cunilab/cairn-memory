//! `memory_save`, `memory_get` and `memory_settle` over HTTP, as an agent and the app use them.

mod common;

use common::App;
use common::v2::Who;
use serde_json::{Value, json};

/// Ann owns Shop and Farm, and Bob works in Shop.
struct World {
    app: App,
    ann: Who,
    ann_app: Who,
    bob: Who,
    shop: String,
    farm: String,
}

async fn world() -> Option<World> {
    let app = App::new_v2().await?;
    let ann_web = app.admin("ann").await;
    let bob_web = app.member(&ann_web, "bob").await;
    let (ann, bob) = (
        app.device(&ann_web, "laptop").await,
        app.device(&bob_web, "desk").await,
    );
    let project = async |name: &str| {
        let body = json!({"repository": format!("git.example.test/{name}"), "name": name});
        app.post("projects/init", body, &ann).await["project_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (shop, farm) = (project("Shop").await, project("Farm").await);
    let ann = Who::agent(
        &ann,
        json!({"session": "ann-1", "project": shop, "agent": "claude-code"}),
    );
    let bob = Who::agent(
        &bob,
        json!({"session": "bob-1", "project": shop, "agent": "codex"}),
    );
    app.says(&bob, "Let's look at the shop").await;
    Some(World {
        ann_app: Who::app(&ann_web),
        app,
        ann,
        bob,
        shop,
        farm,
    })
}

#[tokio::test]
async fn an_agent_saves_reads_and_settles() {
    let Some(w) = world().await else { return };
    let (app, ann, bob) = (&w.app, &w.ann, &w.bob);
    let saved = app
        .v2(ann, "POST", "memories", json!({
            "answer": "Uploads are limited to 50 MB. Larger files go through the chunk endpoint.",
            "topic": "Uploads", "more": "Step one.\nStep two.", "proof": ["HTTP 413 at 51 MB"],
            "check": [{"path": "limits.toml", "has": "upload_max = \"50MB\""}], "held_commit": "4f1c9ab",
            "instead_of": ["curl -F big.iso"], "asks": ["biggest attachment a customer can send"], "until": "2099-01-31",
        }))
        .await;
    let code = saved["code"].as_str().unwrap();
    assert!(cairn_core::v2::code::is_code(code), "{saved}");
    assert_eq!(saved["state"], "current");

    let read = app
        .v2(bob, "GET", &format!("memories/{code}"), json!(null))
        .await;
    assert_eq!(read["more"], "Step one.\nStep two.");
    assert_eq!(read["space"], "project");
    assert_eq!(read["space_name"], "Shop");
    assert_eq!(read["until"], "2099-01-31");
    assert_eq!(read["checks"][0]["has"], "upload_max = \"50MB\"");
    assert_eq!(read["checks"][0]["held_commit"], "4f1c9ab");
    assert_eq!(read["said_by_person"], false);
    assert_eq!(read["history"].as_array().unwrap().len(), 1, "{read}");

    // The same words again are the same memory, whoever saves them.
    let again = app
        .v2(bob, "POST", "memories", json!({"answer": "uploads are limited to 50 mb.  Larger files go through the chunk endpoint", "topic": "Files"}))
        .await;
    assert_eq!(
        (&again["code"], &again["same"]),
        (&json!(code), &json!(true))
    );

    // A new answer. The old code leads to it.
    let new = app
        .keep(
            bob,
            "Uploads are limited to 80 MB.",
            json!({"replaces": code}),
        )
        .await;
    let old = app
        .v2(ann, "GET", &format!("memories/{code}"), json!(null))
        .await;
    assert_eq!(
        (&old["state"], &old["replaced_by"]["code"]),
        (&json!("replaced"), &json!(new))
    );
    let read = app
        .v2(ann, "GET", &format!("memories/{new}"), json!(null))
        .await;
    assert_eq!(read["replaced"][0]["code"], json!(code));
    let late = app.v2_send(ann, "POST", "memories", json!({"answer": "Uploads are limited to 90 MB.", "topic": "Uploads", "replaces": code})).await;
    assert_eq!((late.0, &late.1["code"]), (409, &json!("already_replaced")));
    assert!(
        late.1["error"].as_str().unwrap().contains(&new),
        "it names the one that counts: {}",
        late.1
    );

    // Doubted, and right again.
    let doubted = app.settle_v2(bob, &new, "wrong", json!({})).await;
    assert_eq!(doubted["memories"][0]["state"], "disputed");
    assert_eq!(
        app.settle_v2(bob, &new, "wrong", json!({})).await["nothing_changed"],
        true
    );
    app.settle_v2(ann, &new, "right", json!({})).await;
    assert_eq!(app.state(ann, &new).await, "current");
    w.app.finish().await;
}

#[tokio::test]
async fn a_rule_needs_the_persons_own_words() {
    let Some(w) = world().await else { return };
    let (app, ann) = (&w.app, &w.ann);
    let rule = |said: Option<&str>| json!({"answer": "Never deploy on a Friday.", "topic": "Deploys", "rule": true, "said": said});
    assert_eq!(
        app.refused(ann, "POST", "memories", rule(None)).await,
        "needs_person"
    );
    assert_eq!(
        app.refused(
            ann,
            "POST",
            "memories",
            rule(Some("never deploy on a friday"))
        )
        .await,
        "said_not_found"
    );
    app.says(ann, "Oh, and NEVER   deploy\non a friday please")
        .await;
    // Not in another session, and not as somebody else.
    let later = ann.with(json!({"session": "ann-2"}));
    assert_eq!(
        app.refused(
            &later,
            "POST",
            "memories",
            rule(Some("never deploy on a friday"))
        )
        .await,
        "said_not_found"
    );
    let bob = w.bob.with(json!({"session": "ann-1"}));
    assert_eq!(
        app.refused(
            &bob,
            "POST",
            "memories",
            rule(Some("never deploy on a friday"))
        )
        .await,
        "said_not_found"
    );
    for origin in ["worker", "automation"] {
        let other = ann.with(json!({"origin": origin}));
        assert_eq!(
            app.refused(
                &other,
                "POST",
                "memories",
                rule(Some("never deploy on a friday"))
            )
            .await,
            "said_not_found",
            "{origin}"
        );
    }
    let saved = app
        .v2(
            ann,
            "POST",
            "memories",
            rule(Some("never deploy on a friday")),
        )
        .await;
    let code = saved["code"].as_str().unwrap();
    let read = app
        .v2(ann, "GET", &format!("memories/{code}"), json!(null))
        .await;
    assert_eq!(
        (&read["said_by_person"], &read["heard_from"]),
        (&json!(true), &json!("person"))
    );

    // An agent alone doesn't get past a person.
    for choice in ["wrong", "forget"] {
        let path = format!("memories/{code}/settle");
        assert_eq!(
            app.refused(ann, "POST", &path, json!({"choice": choice}))
                .await,
            "needs_person"
        );
    }
    let other = app
        .v2(
            ann,
            "POST",
            "memories",
            json!({"answer": "Deploy on any day.", "topic": "Deploys", "replaces": code}),
        )
        .await;
    assert_eq!(other["state"], "waiting", "{other}");
    assert_eq!(other["reason"], "needs_person");
    assert_eq!(other["replaced"]["now"], false);
    assert_eq!(app.state(ann, code).await, "current");
    let other = other["code"].as_str().unwrap();
    assert_eq!(
        app.refused(
            ann,
            "POST",
            &format!("memories/{other}/settle"),
            json!({"choice": "right"})
        )
        .await,
        "needs_person"
    );
    // Newer words of the person, and the app.
    app.says(ann, "ok, deploy whenever you want").await;
    let settled = app
        .settle_v2(
            ann,
            other,
            "replaces",
            json!({"other": code, "said": "deploy whenever you want"}),
        )
        .await;
    assert_eq!(settled["memories"][1]["state"], "replaced", "{settled}");
    assert_eq!(app.state(ann, other).await, "current");
    app.settle_v2(&w.ann_app, other, "forget", json!({})).await;
    assert_eq!(app.state(&w.ann_app, other).await, "retired");
    app.settle_v2(&w.ann_app, other, "restore", json!({})).await;
    assert_eq!(app.state(&w.ann_app, other).await, "current");
    // In the app no words are needed.
    let typed = app
        .v2(
            &w.ann_app,
            "POST",
            "memories",
            json!({"answer": "Use tabs.", "topic": "Style", "rule": true, "project": w.shop}),
        )
        .await;
    assert_eq!(
        app.state(ann, typed["code"].as_str().unwrap()).await,
        "current"
    );
    w.app.finish().await;
}

#[tokio::test]
async fn who_a_rule_is_for_is_said_by_the_person() {
    let Some(w) = world().await else { return };
    let (app, ann) = (&w.app, &w.ann);
    app.says(ann, "the coordinator gives each worker its own branch")
        .await;
    let said = "gives each worker its own branch";
    let code = app
        .keep(
            ann,
            "Give each worker its own branch.",
            json!({"rule": true, "said": said, "for": "main"}),
        )
        .await;
    let role = async |who: &Who, more: Value| {
        let mut body = json!({"choice": "right"});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        app.v2_send(who, "POST", &format!("memories/{code}/settle"), body)
            .await
    };
    assert_eq!(
        role(ann, json!({"for": "coordinator"})).await.1["code"],
        "needs_person"
    );
    let worker = ann.with(json!({"origin": "worker"}));
    assert_eq!(
        role(
            &worker,
            json!({"for": "coordinator", "said": "the coordinator"})
        )
        .await
        .1["code"],
        "said_not_found"
    );
    assert_eq!(
        role(
            ann,
            json!({"for": "coordinator", "said": "the coordinator"})
        )
        .await
        .0,
        200
    );
    let read = app
        .v2(ann, "GET", &format!("memories/{code}"), json!(null))
        .await;
    assert_eq!(read["for"], "coordinator");
    assert_eq!(read["history"][1]["reason"], "for coordinator", "{read}");
    let lesson = app.keep(ann, "A plain lesson.", json!({})).await;
    assert_eq!(
        app.refused(
            &w.ann_app,
            "POST",
            &format!("memories/{lesson}/settle"),
            json!({"choice": "right", "for": "main"})
        )
        .await,
        "validation"
    );
    w.app.finish().await;
}

#[tokio::test]
async fn a_memory_goes_where_it_belongs_and_into_no_other_project() {
    let Some(w) = world().await else { return };
    let (app, ann, bob) = (&w.app, &w.ann, &w.bob);
    let space = async |who: &Who, code: &str| {
        let read = app
            .v2(who, "GET", &format!("memories/{code}"), json!(null))
            .await;
        (
            read["space"].as_str().unwrap().to_owned(),
            read["space_name"].as_str().unwrap_or_default().to_owned(),
        )
    };
    // An agent that leads others, in its own folder.
    let lead = Who::agent(&ann.token, json!({"session": "lead"}));
    let code = app
        .keep(
            &lead,
            "The staging server runs on port 4100.",
            json!({"project": "shop"}),
        )
        .await;
    assert_eq!(space(bob, &code).await, ("project".into(), "Shop".into()));
    let code = app
        .keep(&lead, "Farm has its own port.", json!({"project": w.farm}))
        .await;
    assert_eq!(space(ann, &code).await.1, "Farm");
    let (status, reply) = app
        .v2_send(bob, "GET", &format!("memories/{code}"), json!(null))
        .await;
    assert_eq!(
        (status, &reply["code"]),
        (404, &json!("not_found")),
        "{reply}"
    );
    for project in ["Farm", w.farm.as_str(), "Nowhere"] {
        let save = json!({"answer": "x", "topic": "y", "project": project});
        assert_eq!(
            app.refused(bob, "POST", "memories", save).await,
            "not_found",
            "{project}"
        );
    }
    let save = json!({"answer": "x", "topic": "y", "project": "Shop", "check": [{"path": "a"}]});
    assert_eq!(
        app.refused(&lead, "POST", "memories", save).await,
        "validation",
        "no checkout to test it in"
    );
    // Without a project it is mine, and a lesson of mine in a project folder stays there.
    let code = app
        .keep(&lead, "My standing desk is at 110 cm.", json!({}))
        .await;
    assert_eq!(space(ann, &code).await.0, "me");
    assert_eq!(
        app.refused(bob, "GET", &format!("memories/{code}"), json!(null))
            .await,
        "not_found"
    );
    let team = json!({"answer": "x", "topic": "y", "space": "team"});
    assert_eq!(
        app.refused(ann, "POST", "memories", team).await,
        "validation",
        "the project has no team"
    );

    // A chat: alone it is mine, with others it stays there.
    let hash = "00112233445566778899aabbccddeeff";
    let place = |owner: bool, audience: &str| json!({"session": "chat", "place": {"kind": "chat", "id": hash, "speaker": hash, "owner": owner, "audience": audience}});
    let alone = Who::agent(&ann.token, place(true, "one"));
    let code = app
        .keep(&alone, "Dr Ivan is free on Tuesdays.", json!({}))
        .await;
    assert_eq!(space(ann, &code).await.0, "me");
    for (owner, audience) in [(true, "many"), (false, "one"), (false, "many")] {
        let others = Who::agent(&ann.token, place(owner, audience));
        let code = app
            .keep(
                &others,
                &format!("Dinner is at seven, {owner} {audience}."),
                json!({}),
            )
            .await;
        assert_eq!(space(&others, &code).await.0, "chat");
        for (field, value) in [("space", "me"), ("space", "project"), ("project", "Shop")] {
            let mut save = json!({"answer": "x", "topic": "y"});
            save[field] = json!(value);
            assert_eq!(
                app.refused(&others, "POST", "memories", save).await,
                "others_can_read",
                "{field} {value}"
            );
        }
        let read = app
            .v2(&others, "GET", &format!("memories/{code}"), json!(null))
            .await;
        assert_eq!(read["heard_from"], if owner { "work" } else { "outside" });
    }
    w.app.finish().await;
}

#[tokio::test]
async fn two_memories_settle_as_the_agent_says() {
    let Some(w) = world().await else { return };
    let (app, ann) = (&w.app, &w.ann);
    let old = app
        .keep(ann, "Cache search results for 30 seconds.", json!({}))
        .await;
    let new = app
        .keep(ann, "Cache search results for 60 seconds.", json!({}))
        .await;
    let states = async || (app.state(ann, &new).await, app.state(ann, &old).await);
    app.settle_v2(ann, &new, "unsure", json!({"other": old}))
        .await;
    assert_eq!(states().await, ("waiting".into(), "current".into()));
    let open = app
        .v2(ann, "GET", &format!("memories/{old}"), json!(null))
        .await;
    assert_eq!(open["open_pairs"][0]["code"], json!(new));
    // The pair is the only open one, so it needs no name.
    app.settle_v2(ann, &new, "both", json!({"except": new}))
        .await;
    assert_eq!(states().await, ("current".into(), "current".into()));
    let (status, reply) = app
        .v2_send(
            ann,
            "POST",
            &format!("memories/{new}/settle"),
            json!({"choice": "both"}),
        )
        .await;
    assert_eq!(
        (status, &reply["code"]),
        (400, &json!("validation")),
        "no pair is open now"
    );
    app.settle_v2(ann, &new, "same", json!({"other": old}))
        .await;
    assert_eq!(states().await, ("replaced".into(), "current".into()));

    // Private against shared: nobody takes a fact away from the team.
    let mine = app
        .keep(
            ann,
            "Cache search results for 5 seconds.",
            json!({"space": "me"}),
        )
        .await;
    let settle = |choice: &str| json!({"choice": choice, "other": old});
    assert_eq!(
        app.refused(
            ann,
            "POST",
            &format!("memories/{mine}/settle"),
            settle("replaces")
        )
        .await,
        "other_space"
    );
    app.settle_v2(ann, &mine, "same", json!({"other": old}))
        .await;
    assert_eq!(app.state(ann, &mine).await, "replaced");
    assert_eq!(app.state(ann, &old).await, "current");

    // On a side branch both count, each on its branch.
    let side = ann.with(json!({"branch": "feat/cache", "main": "main"}));
    let saved = app.v2(&side, "POST", "memories", json!({"answer": "Cache search results for 90 seconds.", "topic": "Search", "replaces": old})).await;
    assert_eq!(saved["replaced"]["on_branch"], "feat/cache");
    assert_eq!(app.state(ann, &old).await, "current");
    w.app.finish().await;
}

#[tokio::test]
async fn what_a_script_saves_waits_for_an_agent() {
    let Some(w) = world().await else { return };
    let (app, ann) = (&w.app, &w.ann);
    let script = ann.with(json!({"origin": "automation", "session": "ci"}));
    let saved = app
        .v2(
            &script,
            "POST",
            "memories",
            json!({"answer": "The nightly build needs 9 minutes.", "topic": "CI"}),
        )
        .await;
    assert_eq!(
        (&saved["state"], &saved["reason"]),
        (&json!("waiting"), &json!("automated"))
    );
    let code = saved["code"].as_str().unwrap();
    assert_eq!(
        app.refused(
            &script,
            "POST",
            &format!("memories/{code}/settle"),
            json!({"choice": "right"})
        )
        .await,
        "forbidden"
    );
    app.keep(ann, "The nightly build needs 9 minutes.", json!({}))
        .await;
    assert_eq!(
        app.state(ann, code).await,
        "current",
        "an agent says the same"
    );
    let worker = ann.with(json!({"origin": "worker", "session": "w1"}));
    let code = app
        .keep(&worker, "The build cache is 2 GB.", json!({}))
        .await;
    assert_eq!(
        app.state(ann, &code).await,
        "current",
        "what a worker learns counts at once"
    );
    w.app.finish().await;
}

#[tokio::test]
async fn a_general_lesson_that_names_the_project_stays_in_it() {
    let Some(w) = world().await else { return };
    let (app, ann) = (&w.app, &w.ann);
    let save = async |answer: &str, more: Value| {
        let mut save = json!({"answer": answer, "topic": "Rust", "general": true, "about": "sqlx"});
        save.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let saved = app.v2(ann, "POST", "memories", save).await;
        let read = app
            .v2(
                ann,
                "GET",
                &format!("memories/{}", saved["code"].as_str().unwrap()),
                json!(null),
            )
            .await;
        (
            read["general"].as_bool().unwrap(),
            saved["kept_here"].as_str().unwrap_or_default().to_owned(),
        )
    };
    assert_eq!(
        save(
            "Run `cargo sqlx prepare` after every query change.",
            json!({})
        )
        .await,
        (true, String::new())
    );
    for (answer, more, why) in [
        ("Shop runs `cargo sqlx prepare` in CI.", json!({}), "Shop"),
        ("Ask bob before you change a query.", json!({}), "bob"),
        ("Queries live in crates/store/src/db.rs.", json!({}), "path"),
        (
            "Prepare queries before each commit.",
            json!({"more": "Long steps."}),
            "more",
        ),
    ] {
        let (general, kept_here) = save(answer, more).await;
        assert!(!general && kept_here.contains(why), "{answer}: {kept_here}");
    }
    w.app.finish().await;
}

#[tokio::test]
async fn a_request_says_where_it_comes_from() {
    let Some(w) = world().await else { return };
    let save = json!({"answer": "x", "topic": "y"});
    let silent = Who {
        at: None,
        ..w.ann.clone()
    };
    assert_eq!(
        w.app
            .refused(&silent, "POST", "memories", save.clone())
            .await,
        "validation"
    );
    let odd = w.ann.with(json!({"members": 3}));
    assert_eq!(
        w.app.refused(&odd, "POST", "memories", save.clone()).await,
        "validation"
    );
    let pretends = Who {
        at: Some(json!({"session": "s"})),
        ..w.ann_app.clone()
    };
    assert_eq!(
        w.app
            .refused(&pretends, "POST", "memories", save.clone())
            .await,
        "validation"
    );
    let nobody = Who {
        token: "wrong".into(),
        ..w.ann.clone()
    };
    assert_eq!(
        w.app.refused(&nobody, "POST", "memories", save).await,
        "session_required"
    );
    w.app.finish().await;
}
