//! The semantic channel and the consolidate job, with the real pinned MiniLM model.
//! Needs `CAIRN_TEST_EMBEDDING_MODEL_DIR` (or `CAIRN_EMBEDDING_MODEL_DIR`); skipped without it
//! unless `CAIRN_TEST_REQUIRE_DB=1`.

mod common;
use cairn_server::LocalEmbeddings;
use cairn_store::retrieve::Narrow;
use common::{App, ids};
use serde_json::json;
use std::path::PathBuf;

fn model() -> Option<LocalEmbeddings> {
    let dir = std::env::var("CAIRN_TEST_EMBEDDING_MODEL_DIR")
        .or_else(|_| std::env::var("CAIRN_EMBEDDING_MODEL_DIR"));
    let Ok(dir) = dir else {
        assert!(
            std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref() != Ok("1"),
            "CAIRN_TEST_REQUIRE_DB=1 but no embedding model directory is set"
        );
        println!("SKIP (no CAIRN_TEST_EMBEDDING_MODEL_DIR)");
        return None;
    };
    Some(LocalEmbeddings::load(&PathBuf::from(dir)).expect("load the pinned model"))
}

#[tokio::test]
async fn meaning_finds_memories_and_never_crosses_people() {
    let Some(model) = model() else { return };
    let Some(app) = App::with_model(Some(model)).await else {
        return;
    };
    assert_eq!(
        app.ok("GET", "health", json!(null), None).await["semantic_search"],
        "enabled"
    );
    let alice = app.admin("alice").await;
    let bob = app.member(&alice, "bob").await;
    let mine = app
        .post("remember", json!({"kind": "gotcha", "title": "Invoices render a blank page", "summary": "The typst template fails when a customer name has an emoji.", "reason": "font fallback", "scope": "personal", "fields": {"fix": "Strip emoji from the customer name."}}), &alice)
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    app.post("remember", json!({"kind": "fact", "title": "Release cadence", "summary": "We ship every second Tuesday.", "reason": "agreed and the test says why", "scope": "personal"}), &alice).await;
    app.settle().await;

    // The vector channel finds the memory when no word of the query appears in it...
    let paraphrase = "pdf bill shows empty sheet with unusual symbols";
    let vector = app
        .state
        .embeddings
        .as_ref()
        .unwrap()
        .query(paraphrase)
        .await
        .unwrap();
    let person = |me: &serde_json::Value| me["person_id"].as_str().unwrap().to_owned();
    let alice_id = person(&app.get("auth/me", &alice).await);
    let bob_id = person(&app.get("auth/me", &bob).await);
    let store = &app.db.store;
    let alice_projects = store.member_projects(&alice_id).await.unwrap();
    let bob_projects = store.member_projects(&bob_id).await.unwrap();
    let candidates = store
        .vector_candidates(&alice_id, &alice_projects, &vector, 50, &Narrow::NONE)
        .await
        .unwrap();
    assert_eq!(candidates.first().map(|(id, _)| id), Some(&mine));
    // ...and the visibility rule is applied to what it returns: bob gets nothing of alice's.
    assert!(
        store
            .vector_candidates(&bob_id, &bob_projects, &vector, 50, &Narrow::NONE)
            .await
            .unwrap()
            .is_empty()
    );
    // The gate keeps a paraphrase on cosine alone (`semantic_paraphrase_found`), for alice only.
    let found = app
        .post("search", json!({"query": paraphrase}), &alice)
        .await;
    assert_eq!(ids(&found).first(), Some(&mine), "{found}");
    assert!(ids(&app.post("search", json!({"query": paraphrase}), &bob).await).is_empty());
    // A query that shares words finds it for alice and reaches nothing for bob.
    let query = json!({"query": "invoices render blank page with emoji"});
    assert_eq!(
        ids(&app.post("search", query.clone(), &alice).await).first(),
        Some(&mine)
    );
    assert!(ids(&app.post("search", query, &bob).await).is_empty());
    let by_kind = app
        .post(
            "search",
            json!({"query": "invoice blank page", "kind": "gotcha"}),
            &bob,
        )
        .await;
    assert!(ids(&by_kind).is_empty(), "{by_kind}");
    app.finish().await;
}

#[tokio::test]
async fn a_strong_paraphrase_can_be_confirmed_by_the_summary() {
    let Some(model) = model() else { return };
    let Some(app) = App::with_model(Some(model)).await else {
        return;
    };
    let user = app.admin("paraphrase-summary").await;
    let device = app.device(&user, "E2E retrieval").await;
    let project = app
        .post(
            "projects/init",
            json!({
                "repository": "local:paraphrase-summary", "name": "E2E paraphrase summary",
            }),
            &device,
        )
        .await["project_id"]
        .clone();

    let corpus: serde_json::Value =
        serde_json::from_str(include_str!("../../../bench/fixtures/corpus.json")).unwrap();
    let mut note = corpus["memories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|note| note["key"] == "dec-money-integer-cents")
        .unwrap()
        .clone();
    note.as_object_mut().unwrap().remove("key");
    note["scope"] = json!("project");
    note["context"]["project_id"] = project.clone();
    let id = app.save(&device, note).await;
    app.settle().await;
    let found = app
        .post(
            "search",
            json!({
                "query": "how should prices be represented to stop fractional slips",
                "context": {"project_id": project},
            }),
            &device,
        )
        .await;
    assert_eq!(ids(&found), [id], "{found}");
    app.finish().await;
}

#[tokio::test]
async fn consolidation_keeps_near_duplicates_active() {
    let Some(model) = model() else { return };
    let Some(app) = App::with_model(Some(model)).await else {
        return;
    };
    let owner = app.admin("owner").await;
    let save = |title: &str, summary: &str| {
        app.post("remember", json!({"kind": "rule", "title": title, "summary": summary, "reason": "money and the test says why", "scope": "personal"}), &owner)
    };
    let old = save(
        "Store money as integer cents",
        "Never store money as floats; use integer cents everywhere.",
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    app.settle().await;
    let similar = save(
        "Store money as integer cents.",
        "Never store money as floats; use integer cents everywhere!",
    )
    .await;
    assert_ne!(similar["id"], old);
    assert_eq!(similar["deduplicated"], false);
    app.settle().await;
    let old_memory = app.get(&format!("memories/{old}"), &owner).await;
    assert_eq!(old_memory["status"], "active", "{old_memory}");
    let links = old_memory["links"].as_array().unwrap();
    assert!(
        links.iter().all(|l| l["relation"] != "supersedes"),
        "{links:?}"
    );
    // Another person's near-identical memory is left alone.
    let other = app.member(&owner, "other").await;
    app.post("remember", json!({"kind": "rule", "title": "Store money as integer cents", "summary": "Never store money as floats; use integer cents everywhere.", "reason": "money and the test says why", "scope": "personal"}), &other).await;
    app.settle().await;
    assert_eq!(
        app.get(&format!("memories/{old}"), &owner).await["status"],
        "active"
    );
    app.finish().await;
}

/// The gate's margin shrinks as a store grows (review I5): the nearest unrelated neighbour of an
/// off-topic query gets closer. With 400 everyday notes, an off-topic query, including one that
/// shares an ordinary word with a note, still returns nothing, and a paraphrase still finds its
/// memory. Real MiniLM embeddings of 400 short notes take a few seconds. This is a guard, not a
/// calibration: no constant was chosen with it.
#[tokio::test]
async fn off_topic_queries_stay_empty_among_400_distractors() {
    let Some(model) = model() else { return };
    let Some(app) = App::with_model(Some(model)).await else {
        return;
    };
    let me = app.admin("me").await;
    let topics = [
        "sourdough starter",
        "telescope mirror",
        "garden irrigation",
        "train timetable",
        "dentist visit",
        "bike repair",
        "language class",
        "book club",
        "guitar practice",
        "insurance renewal",
        "office lunch order",
        "parking permit",
        "recipe for leek soup",
        "running route",
        "moving checklist",
        "conference notes",
    ];
    let details = [
        "needs attention before the weekend",
        "was moved to the second Tuesday of the month",
        "costs a little more than last year",
        "is booked through the front desk",
        "should be compared against two other quotes",
        "is easier in the morning when it is quiet",
        "was agreed with the whole family",
        "stays the same until the end of spring",
    ];
    for i in 0..400 {
        let title = format!("{} {}", topics[i % topics.len()], 100 + i);
        let summary = format!(
            "The {} {}.",
            topics[i % topics.len()],
            details[(i / 2) % details.len()]
        );
        app.post("remember", json!({"kind": "fact", "title": title, "summary": summary, "reason": "note and the test says why", "scope": "personal"}), &me).await;
    }
    let target = app
        .post("remember", json!({"kind": "gotcha", "title": "Invoices render a blank page", "summary": "The typst template fails when a customer name has an emoji.", "reason": "font fallback", "scope": "personal", "fields": {"fix": "Strip emoji from the customer name."}}), &me)
        .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for _ in 0..200 {
        if app.db.store.pending_embeddings(1).await.unwrap().is_empty() {
            break;
        }
        app.settle().await;
    }
    for query in [
        "volcanic eruption evacuation plan",
        "quantum chromodynamics lattice simulation",
        "quarterly revenue forecast for the mining sector",
        "ancient Roman aqueduct engineering",
        // One ordinary word in common with the notes, nothing else.
        "tuning a diesel engine for a rally race",
        "plan the national budget for next year",
    ] {
        let found = app.post("search", json!({"query": query}), &me).await;
        assert!(ids(&found).is_empty(), "`{query}` returned cards: {found}");
    }
    let found = app
        .post(
            "search",
            json!({"query": "pdf bill shows empty sheet with unusual symbols"}),
            &me,
        )
        .await;
    assert_eq!(ids(&found).first(), Some(&target), "{found}");
    app.finish().await;
}

#[tokio::test]
async fn ranking_follows_the_match_not_the_kind_or_the_age_of_the_embedding() {
    let Some(model) = model() else { return };
    let Some(app) = App::with_model(Some(model)).await else {
        return;
    };
    let me = app.admin("alice").await;
    let save = |body: serde_json::Value| app.post("remember", body, &me);
    save(json!({"kind":"decision","title":"Cairn keeps MiniLM embeddings","summary":"Cairn 0.1.6 keeps the MiniLM embedding model; larger models did not improve end-to-end recall.","reason":"measured on bench v2","scope":"personal"})).await;
    save(json!({"kind":"gotcha","title":"cairn init 404 after wipe","summary":"After a server wipe cairn init returns 404 because the committed project.json names a project the server no longer has.","reason":"seen in a live test","scope":"personal","fields":{"fix":"Re-register the project with cairn init."}})).await;
    let old = save(json!({"kind":"procedure","title":"Release a Cairn version","summary":"Bump the version, merge to main, tag vX.Y.Z and let the release workflow publish assets.","reason":"release steps","scope":"personal","fields":{"steps":["Bump the workspace version","Merge to main","Push the tag"]}})).await;
    app.settle().await;
    let search = |query: &str| {
        let found = app.post("search", json!({"query": query}), &me);
        async move { found.await["results"].as_array().unwrap().clone() }
    };
    let title = |card: &serde_json::Value| card["title"].as_str().unwrap().to_owned();

    // The procedure matches both words and the intent; it is first, with a score that is a match
    // quality (not 1.0 because it is on top), and nothing that only shares "cairn" outranks it.
    for query in ["how do I release cairn", "release cairn"] {
        let cards = search(query).await;
        assert_eq!(
            title(&cards[0]),
            "Release a Cairn version",
            "{query}: {cards:?}"
        );
        let top = cards[0]["score"].as_f64().unwrap();
        assert!(top > 0.0 && top < 1.0, "{query}: absolute score, got {top}");
        for weaker in &cards[1..] {
            assert!(
                weaker["score"].as_f64().unwrap() < top,
                "{query}: {cards:?}"
            );
        }
    }

    // A superseding save is searchable at once, before its embedding exists, and still first.
    let new = save(json!({"kind":"procedure","title":"Release a Cairn version","summary":"Run scripts/release.sh with the new version, then tag vX.Y.Z and wait for the release workflow to publish assets.","reason":"the release steps changed","scope":"personal","supersedes": old["id"],"fields":{"steps":["Run scripts/release.sh","Push the tag"]}})).await;
    for settled in [false, true] {
        if settled {
            app.settle().await;
        }
        let cards = search("release cairn").await;
        assert_eq!(cards[0]["id"], new["id"], "settled {settled}: {cards:?}");
        assert!(
            cards
                .iter()
                .position(|card| card["id"] == old["id"])
                .unwrap_or(1)
                > 0,
            "the superseded procedure stays below the replacement: {cards:?}"
        );
    }
    app.finish().await;
}

/// A real MiniLM paraphrase of a personal rule gives a hint at save time.
#[tokio::test]
async fn paraphrase_gives_a_hint_on_save() {
    let Some(model) = model() else { return };
    let Some(app) = App::with_model(Some(model)).await else {
        return;
    };
    let owner = app.admin("owner").await;
    // Personal rules can receive similarity hints across projects, where coaching does not compare them.
    let device = app.device(&owner, "release").await;
    let project = app.project(&device, "github.com/acme/release").await;
    let first = json!({
        "kind": "rule",
        "title": "Store money as integer cents",
        "summary": "Never store money as floats; use integer cents everywhere.",
        "reason": "money and the test says why",
        "scope": "personal",
        "context": {"project_id": project},
    });
    let second = json!({
        "kind": "rule",
        "title": "Store money as integer cents.",
        "summary": "Never store money as floats; use integer cents everywhere!",
        "reason": "money and the test says why",
        "scope": "personal",
    });
    let saved = app.post("remember", first, &owner).await;
    let id = saved["id"].as_str().unwrap().to_owned();
    assert_eq!(saved["deduplicated"], false);
    app.settle().await;
    let stored: String =
        sqlx::query_scalar("SELECT embedding::text FROM memories WHERE memory_id = $1")
            .bind(&id)
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    let stored = parse_vector(&stored);
    let again_text = embedding_text(&second);
    let started = std::time::Instant::now();
    let again = app
        .state
        .embeddings
        .as_ref()
        .unwrap()
        .query(&again_text)
        .await
        .expect("embed the paraphrase");
    let embed_time = started.elapsed();
    let cosine = cosine(&stored, &again);
    println!("paraphrase cosine {cosine}; one query embed {embed_time:?}");
    assert!(
        cosine >= 0.85,
        "paraphrase cosine {cosine} is below the similarity threshold"
    );
    let hint = format!(
        "Similar to {id} 'Store money as integer cents': if this is the same lesson, save again with supersedes={id}; otherwise keep both."
    );
    // The route waits 250ms for a vector and then saves with no hint. Under
    // parallel load that embed took 631ms, so the hint was missing. The store
    // path is the same save once the vector is already in hand.
    let person = app.get("auth/me", &owner).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let input: cairn_core::memory::SaveInput = serde_json::from_value(second).unwrap();
    let similar = app
        .db
        .store
        .save_from_session_with_embedding(
            &person,
            input,
            &cairn_core::capture::WorkContext::default(),
            None,
            None,
            None,
            Some(again),
        )
        .await
        .unwrap();
    assert_ne!(similar.id, id, "{similar:?}");
    assert!(!similar.deduplicated, "{similar:?}");
    assert_eq!(similar.hints, vec![hint]);
    assert!(similar.suggest.is_none(), "{similar:?}");
    let proof_count: i32 =
        sqlx::query_scalar("SELECT proof_count FROM memories WHERE memory_id = $1")
            .bind(&id)
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(proof_count, 1);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM memories")
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(count, 2);
    app.finish().await;
}

fn embedding_text(body: &serde_json::Value) -> String {
    let input: cairn_core::memory::SaveInput = serde_json::from_value(body.clone()).unwrap();
    let redact = cairn_core::capture::redact_sensitive_content;
    let fields = cairn_core::memory::Fields::parse(input.kind, input.fields.clone())
        .unwrap()
        .map_text(redact);
    let title = redact(input.title.trim());
    let summary = redact(input.summary.trim());
    let reason = redact(input.reason.trim());
    let evidence = cairn_core::memory::identity::normalize_evidence(&[]);
    let entities = cairn_core::process::entities::derive_with_evidence(
        &[
            title.as_str(),
            summary.as_str(),
            reason.as_str(),
            fields.text().as_str(),
        ],
        &evidence,
        &cairn_core::capture::WorkContext::default(),
    );
    cairn_core::process::embed::embedding_text_parts(&title, &summary, &reason, &fields, &entities)
}

fn parse_vector(text: &str) -> Vec<f32> {
    text.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|item| item.trim().parse().unwrap())
        .collect()
}

fn cosine(left: &[f32], right: &[f32]) -> f32 {
    left.iter().zip(right).map(|(a, b)| a * b).sum()
}
