//! What a checkout reports about checks and branches, and for whom it counts.

mod common;

use common::v2::{Who, World, world};
use serde_json::{Value, json};

const OLD: &str = "1111111";
const NEW: &str = "2222222";

fn limit(size: u8) -> Value {
    json!({"topic": "Uploads", "check": [{"path": "limits.toml", "has": format!("max = {size}")}], "held_commit": OLD})
}

/// On a branch of a checkout whose default branch is `main`.
fn on(who: &Who, branch: &str) -> Who {
    who.with(json!({"branch": branch, "main": "main", "checkout": format!("{branch}@wt"), "session": "s1"}))
}

async fn report(w: &World, who: &Who, body: Value) {
    w.app.v2(who, "POST", "checks", body).await;
}

fn result(code: &str, holds: bool, held: &str) -> Value {
    json!({"commit": NEW, "results": [{"code": code, "n": 1, "holds": holds, "everyone": true, "held": held}]})
}

#[tokio::test]
async fn a_break_counts_for_everyone_only_from_the_newest_default_branch() {
    let Some(w) = world().await else { return };
    let (main, side) = (on(&w.ann, "main"), on(&w.ann, "side"));
    let code = w
        .app
        .keep(&main, "Uploads are limited to 50 MB.", limit(50))
        .await;
    let state = async || w.app.state(&w.ann, &code).await;
    // A side branch, a local change, and another computer that was faster.
    report(&w, &side, result(&code, false, OLD)).await;
    assert_eq!(state().await, "current");
    report(
        &w,
        &main,
        json!({"commit": NEW, "results": [{"code": code, "n": 1, "holds": false}]}),
    )
    .await;
    assert_eq!(state().await, "current");
    report(&w, &main, result(&code, false, NEW)).await;
    assert_eq!(state().await, "current");
    report(&w, &main, result(&code, false, OLD)).await;
    assert_eq!(state().await, "disputed");
    let found = w
        .app
        .v2(
            &main,
            "POST",
            "memories/search",
            json!({"query": "uploads limited"}),
        )
        .await;
    assert_eq!(
        found["items"][0]["marks"],
        json!(["in doubt, its check broke"]),
        "{found}"
    );
    // Whoever opens the file is still asked for the new answer, also when another session saw the break first.
    let opens = json!({"moment": "file", "file": "limits.toml"});
    let found = w.app.v2(&main, "POST", "recall", opens).await;
    assert_eq!(found["items"][0]["code"], code, "{found}");
    let asks =
        json!({"moment": "message", "text": "how large are uploads, what are they limited to?"});
    let found = w.app.v2(&main, "POST", "recall", asks).await;
    assert!(found["items"][0].is_null(), "{found}");
    // The same conditions bring it back, and the commit goes on with it.
    report(&w, &side, result(&code, true, OLD)).await;
    assert_eq!(state().await, "disputed");
    report(&w, &main, result(&code, true, OLD)).await;
    assert_eq!(state().await, "current");
    let memory = w
        .app
        .v2(&main, "GET", &format!("memories/{code}"), Value::Null)
        .await;
    assert_eq!(memory["checks"][0]["held_commit"], NEW);
    // Somebody who isn't in the project changes nothing.
    let cleo = w.app.member(&w.ann_app.token, "cleo").await;
    let cleo = Who::agent(&w.app.device(&cleo, "x").await, json!({"agent": "codex"}));
    report(&w, &on(&cleo, "main"), result(&code, false, NEW)).await;
    assert_eq!(state().await, "current");
}

#[tokio::test]
async fn words_that_stop_a_command_stay_in_force_and_a_rule_is_carried_on() {
    let Some(w) = world().await else { return };
    let main = on(&w.ann, "main");
    let rule = async |answer: &str, more: Value| {
        w.app.says(&main, answer).await;
        let mut body = json!({"rule": true, "said": answer, "held_commit": OLD});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        w.app.keep(&main, answer, body).await
    };
    let check = |text: &str| json!([{"path": "package.json", "has": text}]);
    let stop = rule(
        "Stop npm install.",
        json!({"instead_of": ["npm install"], "stop": true, "check": check("pnpm@8")}),
    )
    .await;
    let pnpm = rule("Use pnpm 8 here.", json!({"check": check("pnpm@8")})).await;
    let new = json!({"answer": "Use pnpm 9 here.", "topic": "Rules", "rule": true, "replaces": pnpm, "check": check("pnpm@9"), "held_commit": NEW});
    assert_eq!(
        w.app.refused(&main, "POST", "memories", new.clone()).await,
        "needs_person"
    );
    for code in [&stop, &pnpm] {
        report(&w, &main, result(code, false, OLD)).await;
    }
    assert_eq!(w.app.state(&w.ann, &stop).await, "current");
    assert_eq!(w.app.state(&w.ann, &pnpm).await, "disputed");
    let saved = w.app.v2(&main, "POST", "memories", new).await;
    let new = saved["code"].as_str().unwrap();
    assert_eq!(
        (
            w.app.state(&w.ann, new).await,
            w.app.state(&w.ann, &pnpm).await
        ),
        ("current".into(), "replaced".into())
    );
}

#[tokio::test]
async fn a_check_follows_its_line_once() {
    let Some(w) = world().await else { return };
    let (main, side) = (on(&w.ann, "main"), on(&w.ann, "side"));
    let code = w
        .app
        .keep(&main, "Uploads are limited to 50 MB.", limit(50))
        .await;
    report(&w, &main, result(&code, false, OLD)).await;
    let moved = |to: &str| json!({"commit": NEW, "moved": [{"code": code, "n": 1, "from": "limits.toml", "to": to}]});
    report(&w, &side, moved("side/limits.toml")).await;
    report(&w, &main, moved("../limits.toml")).await;
    assert_eq!(w.app.state(&w.ann, &code).await, "disputed");
    report(&w, &main, moved("config/limits.toml")).await;
    report(&w, &main, moved("other/limits.toml")).await;
    assert_eq!(w.app.state(&w.ann, &code).await, "current");
    let memory = w
        .app
        .v2(&main, "GET", &format!("memories/{code}"), Value::Null)
        .await;
    assert_eq!(memory["checks"][0]["path"], "config/limits.toml");
    assert_eq!(memory["checks"][0]["was_at"], json!(["limits.toml"]));
    assert!(
        memory["history"].to_string().contains("code moved"),
        "{memory}"
    );
}

#[tokio::test]
async fn an_answer_of_a_side_branch_counts_everywhere_after_the_merge() {
    let Some(w) = world().await else { return };
    let (main, side) = (on(&w.ann, "main"), on(&w.ann, "side"));
    let lees = on(&w.bob, "main");
    for right in [false, true] {
        let old = w
            .app
            .keep(
                &main,
                &format!("Uploads are limited to 50 MB, {right}."),
                json!({"topic": "Uploads"}),
            )
            .await;
        let new = w
            .app
            .keep(
                &side,
                &format!("Uploads are limited to 80 MB, {right}."),
                json!({"topic": "Uploads", "replaces": old}),
            )
            .await;
        let opening = async |who: &Who| {
            let told = w
                .app
                .v2(who, "POST", "recall", json!({"moment": "opening"}))
                .await;
            let codes: Vec<String> = told["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|it| it["code"].as_str().unwrap().into())
                .collect();
            (
                codes.contains(&old),
                codes.contains(&new),
                told["opening"]["look"].to_string().contains(&new),
            )
        };
        assert_eq!(opening(&side).await, (false, true, false));
        assert_eq!(opening(&lees).await, (true, false, true));
        report(&w, &side, json!({"commit": NEW, "merged": [new]})).await;
        assert_eq!(opening(&lees).await, (true, false, true));
        match right {
            false => report(&w, &lees, json!({"commit": NEW, "merged": [new]})).await,
            true => drop(w.app.settle_v2(&main, &new, "right", json!({})).await),
        }
        assert_eq!(opening(&lees).await, (false, true, false));
        assert_eq!(w.app.state(&w.ann, &old).await, "replaced");
    }
}
