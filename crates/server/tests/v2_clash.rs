//! The list after a save: which older memories come, and which pairs open by themselves.

mod common;

use common::App;
use common::v2::{Who, world};
use serde::Deserialize;
use serde_json::{Value, json};

fn codes(list: &Value) -> Vec<&str> {
    list.as_array()
        .map(|list| list.iter().map(|m| m["code"].as_str().unwrap()).collect())
        .unwrap_or_default()
}

async fn save(app: &App, who: &Who, answer: &str, topic: &str, more: Value) -> Value {
    let mut save = json!({"answer": answer, "topic": topic});
    save.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    app.v2(who, "POST", "memories", save).await
}

#[tokio::test]
async fn the_same_command_or_line_opens_a_pair_and_nothing_else_does() {
    let Some(w) = world().await else { return };
    let (app, ann) = (&w.app, &w.ann);
    let command = json!({"instead_of": ["npm test"]});
    let old = app
        .keep(ann, "Run the tests with pnpm test.", command.clone())
        .await;
    let line = json!({"check": [{"path": "limits.toml", "has": "upload_max = \"20MB\""}]});
    let limit = app.keep(ann, "Uploads are limited to 20 MB.", line).await;

    let new = save(
        app,
        ann,
        "Unit checks go through just check.",
        "Checks",
        json!({"instead_of": ["NPM test"]}),
    )
    .await;
    assert_eq!(
        codes(&new["clash"]),
        [old.as_str()],
        "no word is the same: {new}"
    );
    let read = app
        .v2(ann, "GET", &format!("memories/{old}"), json!(null))
        .await;
    assert_eq!(codes(&read["open_pairs"]), [new["code"].as_str().unwrap()]);
    assert_eq!(
        (app.state(ann, &old).await, read["state"].as_str()),
        ("current".into(), Some("current"))
    );

    let line = json!({"check": [{"path": "limits.toml", "has": "upload_max = \"50MB\""}]});
    let new = save(app, ann, "Files may be 50 MB now.", "Files", line).await;
    assert_eq!(codes(&new["clash"]), [limit.as_str()]);
    let other = json!({"check": [{"path": "limits.toml", "has": "timeout = 30"}]});
    let new = save(app, ann, "Requests end after 30 seconds.", "Gateway", other).await;
    assert_eq!(codes(&new["clash"]), [""; 0], "another key of the file");
    // Settled once as both, it is never listed or asked again.
    let two = app
        .keep(
            ann,
            "The nightly job also runs npm test.",
            json!({"instead_of": ["npm test"]}),
        )
        .await;
    app.settle_v2(ann, &two, "both", json!({"other": old}))
        .await;
    let read = app
        .v2(ann, "GET", &format!("memories/{two}"), json!(null))
        .await;
    assert!(!codes(&read["open_pairs"]).contains(&old.as_str()));
    w.app.finish().await;
}

#[tokio::test]
async fn the_nearest_come_first_and_private_ones_never() {
    let Some(w) = world().await else { return };
    let (app, ann, bob) = (&w.app, &w.ann, &w.bob);
    for answer in [
        "Cache search results for 30 seconds.",
        "Search shows at most 50 results.",
        "The gateway drops an answer after 60 seconds.",
        "Invoices are sent on the first of the month.",
    ] {
        let topic = if answer.contains("earch") {
            "Search"
        } else {
            "Gateway"
        };
        save(app, ann, answer, topic, json!({})).await;
    }
    save(
        app,
        ann,
        "Cache my own search results for an hour.",
        "Search",
        json!({"space": "me"}),
    )
    .await;
    let new = save(
        app,
        bob,
        "Cache search results for 60 seconds.",
        "search",
        json!({}),
    )
    .await;
    let answers: Vec<_> = new["nearest"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["answer"].as_str().unwrap())
        .collect();
    assert_eq!(
        answers,
        [
            "Cache search results for 30 seconds.",
            "Search shows at most 50 results.",
            "The gateway drops an answer after 60 seconds.",
        ]
    );
    assert_eq!(new["near_topics"], json!(null), "the topic exists");
    let read = app
        .v2(
            bob,
            "GET",
            &format!("memories/{}", new["code"].as_str().unwrap()),
            json!(null),
        )
        .await;
    assert_eq!(read["topic"], "Search", "as it is written already");

    // Plural and word form, in both languages. And the near ones of a new topic.
    save(app, ann, "An upload stops at 50 MB.", "Uploads", json!({})).await;
    for (topic, known) in [
        ("upload", "Uploads"),
        ("UPLOADING", "Uploads"),
        ("Invoices", "Invoices"),
    ] {
        let new = save(
            app,
            ann,
            &format!("Something about {topic}."),
            topic,
            json!({}),
        )
        .await;
        let read = app
            .v2(
                ann,
                "GET",
                &format!("memories/{}", new["code"].as_str().unwrap()),
                json!(null),
            )
            .await;
        assert_eq!(read["topic"], known);
    }
    let new = save(
        app,
        ann,
        "Cached search answers are dropped after a deploy.",
        "Cache",
        json!({}),
    )
    .await;
    assert_eq!(
        new["near_topics"][0],
        json!({"topic": "Search", "memories": 3}),
        "{new}"
    );

    // In a group only what was said there is compared.
    let hash = "00112233445566778899aabbccddeeff";
    let group = Who::agent(
        &ann.token,
        json!({"session": "g", "place": {"kind": "chat", "id": hash, "owner": true, "audience": "many"}}),
    );
    let new = save(
        app,
        &group,
        "Cache search results for 10 seconds.",
        "Search",
        json!({"instead_of": ["npm test"]}),
    )
    .await;
    assert_eq!(
        (codes(&new["nearest"]), codes(&new["clash"])),
        (vec![], vec![]),
        "{new}"
    );
    w.app.finish().await;
}

#[derive(Deserialize)]
struct Fixture {
    memories: Vec<Known>,
    clashes: Vec<New>,
}

#[derive(Deserialize)]
struct Known {
    key: String,
    answer: String,
    topic: String,
}

#[derive(Deserialize)]
struct New {
    old: String,
    kind: String,
    answer: String,
}

/// The test of `bench/v0.2.0/clashes.py` again, with the real code and without a search model. It found 76
/// of 100 with another topic and 88 with the same one.
#[tokio::test]
async fn the_older_one_of_a_clash_is_among_the_three_nearest() {
    let Some(w) = world().await else { return };
    let (app, ann) = (&w.app, &w.ann);
    let fixture: Fixture = serde_json::from_str(include_str!("fixtures/clashes.json")).unwrap();
    let mut known = std::collections::HashMap::new();
    for memory in &fixture.memories {
        let saved = save(app, ann, &memory.answer, &memory.topic, json!({})).await;
        known.insert(
            memory.key.as_str(),
            (
                saved["code"].as_str().unwrap().to_owned(),
                memory.topic.as_str(),
            ),
        );
    }
    let mut lines = Vec::new();
    for same_topic in [false, true] {
        let mut found = std::collections::BTreeMap::<&str, usize>::new();
        for new in &fixture.clashes {
            let (old, topic) = &known[new.old.as_str()];
            let topic = if same_topic { topic } else { "Miscellaneous" };
            let saved = save(app, ann, &new.answer, topic, json!({})).await;
            if codes(&saved["nearest"]).contains(&old.as_str()) {
                *found.entry(&new.kind).or_default() += 1;
            }
            // Out of the way of the next one.
            app.settle_v2(
                &w.ann_app,
                saved["code"].as_str().unwrap(),
                "forget",
                json!({}),
            )
            .await;
        }
        let all: usize = found.values().sum();
        lines.push((same_topic, 100 * all / fixture.clashes.len(), found));
    }
    println!("{lines:?}");
    assert!(lines[0].1 >= 74 && lines[1].1 >= 86, "{lines:?}");
    w.app.finish().await;
}
