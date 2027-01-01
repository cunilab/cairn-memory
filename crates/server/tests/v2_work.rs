//! Open work: what an agent keeps, what Cairn reads from a session by itself, and who gets it.

mod common;
use common::v2::{Who, World, world};
use serde_json::{Value, json};

impl World {
    async fn work(&self, who: &Who, update: Value) -> Value {
        self.app.v2(who, "POST", "work", update).await
    }

    /// The lines about work at the start of a session.
    async fn opens(&self, who: &Who) -> Vec<String> {
        let told = self
            .app
            .v2(who, "POST", "recall", json!({"moment": "opening"}))
            .await;
        serde_json::from_value(told["opening"]["work"].clone()).unwrap_or_default()
    }

    /// One event of a session, as its hooks record it.
    async fn event(&self, who: &Who, kind: &str, text: &str, more: Value) {
        let at = who.at.as_ref().unwrap();
        let mut context =
            json!({"project_id": at["project"], "branch": at["branch"], "worktree": at["folder"]});
        context
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let body = json!({"event_id": cairn_core::id::new_id("e"), "session_id": who.session(), "kind": kind,
                          "content": text, "context": context});
        self.app.post("observe", body, &who.token).await;
    }

    async fn ends(&self, who: &Who) {
        self.app
            .post(
                "session/end",
                json!({"session_id": who.session()}),
                &who.token,
            )
            .await;
        self.app.settle().await;
    }
}

/// An agent of the same person on a branch, in a folder.
fn on(who: &Who, session: &str, branch: &str, folder: &str) -> Who {
    who.with(
        json!({"session": session, "branch": branch, "main": "main", "checkout": format!("{branch}@{folder}")}),
    )
}

/// The same for an event of a hook, whose context names the folder by itself.
fn seen(who: &Who, session: &str, branch: &str, folder: &str) -> Who {
    on(who, session, branch, folder).with(json!({"folder": folder}))
}

/// The header knows no `folder`.
fn asks(who: &Who) -> Who {
    let mut who = who.clone();
    who.at
        .as_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("folder");
    who
}

#[tokio::test]
async fn an_agent_keeps_the_work_and_the_next_one_goes_on_elsewhere() {
    let Some(w) = world().await else { return };
    let laptop = on(&w.ann, "l1", "feat/checkout", "laptop");
    assert_eq!(
        w.app
            .refused(&laptop, "POST", "work", json!({"next": "the payment page"}))
            .await,
        "validation"
    );
    let begun = w
        .work(
            &laptop,
            json!({"goal": "Rewrite checkout", "next": "the cart page"}),
        )
        .await;
    let code = begun["code"].as_str().unwrap().to_owned();
    w.work(
        &laptop,
        json!({"next": "the payment page", "done": ["cart page"], "dead_end": ["mocking the clock, the ORM ignores it"]}),
    )
    .await;

    // Another computer, another agent, the same branch.
    let desktop = on(&w.ann, "d1", "feat/checkout", "desktop").with(json!({"agent": "codex"}));
    assert_eq!(
        w.opens(&desktop).await,
        [format!(
            "{code} Rewrite checkout  next: the payment page  dead end: mocking the clock, the ORM ignores it"
        )]
    );
    let same = w.work(&desktop, json!({"next": "the receipt"})).await;
    assert_eq!(same["code"], code.as_str());
    // The same goal is the same work, however it is written.
    let same = w
        .work(
            &on(&w.ann, "d2", "main", "desktop"),
            json!({"goal": "rewrite  checkout."}),
        )
        .await;
    assert_eq!(same["code"], code.as_str());

    // Another goal never writes over an open one.
    let other = w
        .work(&desktop, json!({"goal": "Fix the flaky import test"}))
        .await;
    assert_ne!(other["code"], code.as_str());
    assert_eq!(w.opens(&desktop).await.len(), 2);
    assert_eq!(
        w.work(&laptop, json!({"state": "done"})).await["state"],
        "done"
    );
    let left = w.opens(&laptop).await;
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].contains("Fix the flaky import test"));
    let all: Value = w
        .app
        .v2(&w.ann_app, "GET", "work?all=true", json!(null))
        .await;
    assert_eq!(all.as_array().unwrap().len(), 2);
    assert_eq!(all[1]["project"], "Shop");
}

#[tokio::test]
async fn work_is_private_until_it_is_shared() {
    let Some(w) = world().await else { return };
    let mine = w
        .work(&w.ann, json!({"goal": "Move the importer to Rust"}))
        .await;
    let code = mine["code"].as_str().unwrap();
    assert_eq!(w.opens(&w.bob).await, Vec::<String>::new());
    w.work(&w.ann, json!({"shared": true})).await;
    assert_eq!(
        w.opens(&w.bob).await,
        [format!("{code} Move the importer to Rust  [shared]")]
    );
    assert_eq!(
        w.app
            .refused(&w.bob, "POST", "work", json!({"code": code, "next": "x"}))
            .await,
        "forbidden"
    );
    // In another project, in a group and outside a project it isn't shown.
    let farm = w.ann.with(json!({"project": w.farm, "session": "f1"}));
    assert_eq!(w.opens(&farm).await, Vec::<String>::new());
    let hash = "a".repeat(64);
    let group = Who::agent(
        &w.ann.token,
        json!({"session": "g1", "place": {"kind": "chat", "id": hash, "speaker": hash, "owner": true, "audience": "many"}}),
    );
    assert_eq!(w.opens(&group).await, Vec::<String>::new());
    // Alone in a folder without a project there is nobody to share with.
    let alone = Who::agent(&w.ann.token, json!({"session": "h1"}));
    w.work(&alone, json!({"goal": "Plan the trip"})).await;
    assert_eq!(
        w.app
            .refused(&alone, "POST", "work", json!({"shared": true}))
            .await,
        "validation"
    );
}

#[tokio::test]
async fn without_an_agents_help_the_session_says_what_it_works_on() {
    let Some(w) = world().await else { return };
    let first = seen(&w.ann, "l1", "feat/uploads", "laptop");
    let edit = json!({"files": ["apps/web/upload.tsx"]});
    w.event(
        &first,
        "prompt",
        "Hi! Let big uploads go through the chunk endpoint",
        json!({}),
    )
    .await;
    w.event(&first, "edit", "edited", edit.clone()).await;
    w.event(
        &first,
        "assistant",
        "The client sends chunks now.\nNext: show the progress",
        json!({}),
    )
    .await;
    w.ends(&first).await;
    let later = asks(&seen(&w.ann, "d1", "feat/uploads", "desktop"));
    let lines = w.opens(&later).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0]
            .ends_with("Let big uploads go through the chunk endpoint  next: show the progress"),
        "{lines:?}"
    );

    // “continue” goes on with it, and the next step moves.
    let next = seen(&w.ann, "d2", "feat/uploads", "desktop");
    w.event(&next, "prompt", "continue please", json!({})).await;
    w.event(
        &next,
        "assistant",
        "Done.\nNext: a test for 2 GB",
        json!({}),
    )
    .await;
    w.ends(&next).await;
    let lines = w.opens(&later).await;
    assert!(
        lines.len() == 1 && lines[0].ends_with("next: a test for 2 GB"),
        "{lines:?}"
    );

    // An agent that names the goal better keeps one work, not two.
    let named = w
        .work(
            &asks(&first),
            json!({"goal": "Chunked uploads", "next": "the release"}),
        )
        .await;
    assert_eq!(
        w.opens(&later).await,
        [format!(
            "{} Chunked uploads  next: the release",
            named["code"].as_str().unwrap()
        )]
    );
    // What the agent said during this turn stays, whatever its answer ends with.
    w.event(&first, "assistant", "Next: something else", json!({}))
        .await;
    w.ends(&first).await;
    assert!(w.opens(&later).await[0].ends_with("next: the release"));

    // A question is no work, and a script makes none.
    let asked = seen(&w.ann, "q1", "main", "laptop");
    w.event(
        &asked,
        "prompt",
        "What does the queue do in this project?",
        json!({}),
    )
    .await;
    w.event(&asked, "assistant", "It sends mails.", json!({}))
        .await;
    w.ends(&asked).await;
    let ci = seen(&w.ann, "ci1", "feat/ci", "runner");
    let script = json!({"origin": "automation"});
    w.event(
        &ci,
        "prompt",
        "Update every dependency and open a pull request",
        script.clone(),
    )
    .await;
    w.event(
        &ci,
        "edit",
        "edited",
        json!({"origin": "automation", "files": ["Cargo.lock"]}),
    )
    .await;
    w.ends(&ci).await;
    let all: Value = w
        .app
        .v2(&w.ann_app, "GET", "work?all=true", json!(null))
        .await;
    assert_eq!(all.as_array().unwrap().len(), 1, "{all}");
    let ci = asks(&ci).with(json!({"origin": "automation"}));
    assert_eq!(
        w.app
            .refused(&ci, "POST", "work", json!({"goal": "Update all"}))
            .await,
        "forbidden"
    );
    assert_eq!(w.opens(&ci).await, Vec::<String>::new());
}

#[tokio::test]
async fn a_worker_has_its_own_work_and_never_touches_yours() {
    let Some(w) = world().await else { return };
    let mine = w
        .work(
            &on(&w.ann, "s1", "main", "laptop"),
            json!({"goal": "Rewrite checkout", "next": "check both branches"}),
        )
        .await;
    let code = mine["code"].as_str().unwrap();
    let worker = json!({"origin": "automation", "worker": true});
    let cart = seen(&w.ann, "w1", "feat/cart", "tree1");
    w.event(
        &cart,
        "prompt",
        "You are a worker. Build what the ticket says and report.",
        worker.clone(),
    )
    .await;
    let mut edit = worker.clone();
    edit["files"] = json!(["web/cart/a.ts", "web/cart/b.ts"]);
    w.event(&cart, "edit", "edited", edit).await;
    w.event(&cart, "assistant", "Next: the empty cart", worker.clone())
        .await;
    w.ends(&cart).await;

    // You get yours, and the worker's only where it stopped.
    let here = w.opens(&on(&w.ann, "s2", "main", "laptop")).await;
    assert_eq!(
        here,
        [format!(
            "{code} Rewrite checkout  next: check both branches"
        )]
    );
    let there = w.opens(&on(&w.ann, "s3", "feat/cart", "tree1")).await;
    assert_eq!(there.len(), 2);
    assert!(
        there[1].ends_with(
            "feat/cart, 2 files in web/cart  next: the empty cart  [a worker began this]"
        ),
        "{there:?}"
    );
    // The next worker on this branch goes on there, and never sees or changes what is yours.
    let second =
        on(&w.ann, "w2", "feat/cart", "tree2").with(json!({"origin": "worker", "parent": "s1"}));
    let found = w.opens(&second).await;
    assert!(
        found.len() == 1 && found[0].contains("next: the empty cart"),
        "{found:?}"
    );
    assert_eq!(
        w.app
            .refused(&second, "POST", "work", json!({"code": code, "next": "x"}))
            .await,
        "forbidden"
    );
    // A work of its own hangs under the work of the session that started it.
    let own = w.work(&second, json!({"goal": "Empty cart"})).await;
    assert_eq!(own["parent"], code);
    assert_eq!(own["worker"], true);
}

#[tokio::test]
async fn merged_work_is_done_and_untouched_work_goes_quiet() {
    let Some(w) = world().await else { return };
    let side = on(&w.ann, "s1", "feat/cart", "laptop");
    let work = w.work(&side, json!({"goal": "Cart page"})).await;
    let code = work["code"].as_str().unwrap();
    let main = on(&w.ann, "s2", "main", "laptop");
    let told = w
        .app
        .v2(&main, "POST", "recall", json!({"moment": "opening"}))
        .await;
    let look = &told["opening"]["look"][0];
    assert_eq!(
        (
            look["code"].as_str(),
            look["branch"].as_str(),
            look["from_here"].as_bool()
        ),
        (Some(code), Some("feat/cart"), Some(true))
    );
    // Nobody else's checkout can end it, and a side branch can't say that something was merged.
    let commit = "c".repeat(40);
    let report = json!({"commit": commit, "merged": [code]});
    w.app
        .v2(
            &on(&w.bob, "b1", "main", "x"),
            "POST",
            "checks",
            report.clone(),
        )
        .await;
    w.app.v2(&side, "POST", "checks", report.clone()).await;
    assert_eq!(w.opens(&main).await.len(), 1);
    w.app.v2(&main, "POST", "checks", report).await;
    assert_eq!(w.opens(&main).await, Vec::<String>::new());

    let old = w.work(&main, json!({"goal": "Order import"})).await;
    sqlx::query("UPDATE works SET updated_at = now() - interval '8 days' WHERE code = $1")
        .bind(old["code"].as_str().unwrap())
        .execute(w.app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(w.opens(&main).await, Vec::<String>::new());
    let listed: Value = w.app.v2(&main, "GET", "work", json!(null)).await;
    assert_eq!(listed[0]["state"], "quiet");
    // A change wakes it up.
    w.work(&main, json!({"code": old["code"], "next": "the last file"}))
        .await;
    assert_eq!(w.opens(&main).await.len(), 1);
}
