//! The search model as a plus, and the jobs that nobody asks for. The first tests bring made-up vectors, the
//! last one needs the real model (`CAIRN_TEST_EMBEDDING_MODEL_DIR`), which GitHub's checks have.

mod common;
use cairn_server::{LocalEmbeddings, worker};
use cairn_store::v2::{Asker, Meaning, V2};
use common::v2::{Who, World, world};
use serde_json::json;

fn vector(parts: &[(usize, f32)]) -> Vec<f32> {
    let mut vector = vec![0.0; 384];
    for (at, value) in parts {
        vector[*at] = *value;
    }
    vector
}

fn asker(w: &World, who: &Who, account: &str) -> Asker {
    let _ = w;
    Asker {
        account: account.into(),
        device: Some("dev_test".into()),
        app: false,
        at: serde_json::from_value(who.at.clone().unwrap()).unwrap(),
    }
}

async fn account(w: &World, name: &str) -> String {
    sqlx::query_scalar("SELECT person_id FROM accounts WHERE email LIKE $1 || '@%'")
        .bind(name)
        .fetch_one(w.app.db.store.pool())
        .await
        .unwrap()
}

/// Gives every memory without a vector the one that fits its text.
async fn give(v2: &V2, model: &str, of: impl Fn(&str) -> Vec<f32>) -> usize {
    let unread = v2.without_vector(model, 50).await.unwrap();
    for one in &unread {
        v2.keep_vector(one, model, &of(&one.text)).await.unwrap();
    }
    unread.len()
}

#[tokio::test]
async fn a_near_meaning_brings_a_memory_that_shares_no_word() {
    let Some(w) = world().await else { return };
    let v2 = w.app.state.v2.clone().unwrap();
    let blank = w
        .app
        .keep(
            &w.ann,
            "Invoices render a blank page for an emoji.",
            json!({}),
        )
        .await;
    let ship = w
        .app
        .keep(
            &w.ann,
            "We ship every second Tuesday.",
            json!({"topic": "Release"}),
        )
        .await;
    let bobs = w
        .app
        .keep(&w.bob, "My own bills are blue.", json!({"space": "me"}))
        .await;
    let axis = |text: &str| match text {
        t if t.contains("Invoices") => vector(&[(0, 1.0)]),
        t if t.contains("bills") => vector(&[(0, 1.0)]),
        _ => vector(&[(1, 1.0)]),
    };
    assert_eq!(give(&v2, "m1", axis).await, 3);
    assert_eq!(give(&v2, "m1", axis).await, 0);

    let ann = asker(&w, &w.ann, &account(&w, "ann").await);
    let near = |model: &str, cos: f32| Meaning {
        model: model.into(),
        vectors: vec![
            vector(&[(5, 1.0)]),
            vector(&[(0, cos), (7, (1.0 - cos * cos).sqrt())]),
        ],
    };
    let message = serde_json::from_value(
        json!({"moment": "message", "text": "pdf shows an empty sheet with symbols"}),
    )
    .unwrap();
    let codes = async |meaning: Option<&Meaning>| -> Vec<String> {
        let told = v2.recall(&ann, &message, meaning).await.unwrap();
        told.items.into_iter().map(|item| item.code).collect()
    };
    // The best sentence decides here too. Bob's memory is as near and stays with Bob.
    assert_eq!(codes(Some(&near("m1", 0.6))).await, [blank.as_str()]);
    assert_eq!(codes(Some(&near("m1", 0.4))).await, Vec::<String>::new());
    assert_eq!(codes(None).await, Vec::<String>::new());
    // Vectors of two models are never compared.
    assert_eq!(codes(Some(&near("m2", 0.6))).await, Vec::<String>::new());

    // A search lists it a little earlier, and never what is far.
    let search = serde_json::from_value(json!({"query": "empty sheet"})).unwrap();
    let found = v2
        .search(&ann, &search, Some(&near("m1", 0.4)))
        .await
        .unwrap();
    let found: Vec<&str> = found.items.iter().map(|item| item.code.as_str()).collect();
    assert_eq!(found, [blank.as_str()]);
    assert!(!found.contains(&ship.as_str()) && !found.contains(&bobs.as_str()));

    // A new model starts again, and a vector is kept only for the text it was made of.
    let mut unread = v2.without_vector("m2", 50).await.unwrap();
    assert_eq!(unread.len(), 3);
    let one = unread.iter_mut().find(|one| one.code == blank).unwrap();
    one.hash = "0".repeat(64);
    v2.keep_vector(one, "m2", &vector(&[(0, 1.0)]))
        .await
        .unwrap();
    assert_eq!(v2.without_vector("m2", 50).await.unwrap().len(), 3);
}

#[tokio::test]
async fn each_hour_ends_what_has_a_last_day_and_forgets_what_was_shown() {
    let Some(w) = world().await else { return };
    let v2 = w.app.state.v2.clone().unwrap();
    let today: String = sqlx::query_scalar("SELECT current_date::text")
        .fetch_one(w.app.db.store.pool())
        .await
        .unwrap();
    let sale = w
        .app
        .keep(
            &w.ann,
            "The winter sale banner stays on the start page.",
            json!({"until": today}),
        )
        .await;
    let lasting = w
        .app
        .keep(&w.ann, "The shop opens at nine.", json!({}))
        .await;
    w.app
        .v2(&w.ann, "POST", "recall/done", json!({"receipt": "rc_1", "moment": "message", "shown": [{"code": sale}, {"code": lasting}]}))
        .await;
    let round = v2.round().await.unwrap();
    assert_eq!((round.ended, round.cleaned), (0, 0));

    let owner = w.app.db.store.pool();
    sqlx::query("ALTER TABLE items DISABLE TRIGGER USER")
        .execute(owner)
        .await
        .unwrap();
    sqlx::query("UPDATE items SET until = current_date - 1 WHERE code = $1")
        .bind(&sale)
        .execute(owner)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE items ENABLE TRIGGER USER")
        .execute(owner)
        .await
        .unwrap();
    sqlx::query("UPDATE deliveries SET at = now() - interval '8 days' WHERE code = $1")
        .bind(&sale)
        .execute(owner)
        .await
        .unwrap();
    let round = v2.round().await.unwrap();
    assert_eq!((round.ended, round.cleaned), (1, 1));
    assert_eq!(w.app.state(&w.ann, &sale).await, "retired");
    assert_eq!(w.app.state(&w.ann, &lasting).await, "current");
    assert_eq!(v2.round().await.unwrap().ended, 0);
}

#[tokio::test]
async fn the_real_model_finds_a_paraphrase() {
    let Ok(folder) = std::env::var("CAIRN_TEST_EMBEDDING_MODEL_DIR") else {
        println!("SKIP (no CAIRN_TEST_EMBEDDING_MODEL_DIR)");
        return;
    };
    let Some(mut w) = world().await else { return };
    let model = LocalEmbeddings::load(std::path::Path::new(&folder)).expect("the pinned model");
    w.app.state.embeddings = Some(model.clone());
    w.app.router = cairn_server::router(w.app.state.clone());
    let v2 = w.app.state.v2.clone().unwrap();
    let blank = w
        .app
        .keep(
            &w.ann,
            "Invoices render a blank page when a customer name has an emoji. Strip it first.",
            json!({"topic": "Invoices"}),
        )
        .await;
    for other in ["We ship every second Tuesday.", "The queue is RabbitMQ."] {
        w.app.keep(&w.ann, other, json!({})).await;
    }
    while worker::vectors(&v2, &model).await.unwrap().0 > 0 {}
    let found = async |who: &Who, query: &str| {
        let told = w
            .app
            .v2(who, "POST", "memories/search", json!({"query": query}))
            .await;
        told["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| item["code"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        found(&w.ann, "pdf bill shows empty sheet with unusual symbols").await,
        [blank]
    );
    assert_eq!(
        found(&w.ann, "how do I bake sourdough bread").await,
        Vec::<String>::new()
    );
}
