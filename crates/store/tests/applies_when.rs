use cairn_core::capture::WorkContext;
use cairn_core::memory::identity::identity_hash;
use cairn_core::memory::{AppliesWhen, AppliesWhenField};
use cairn_store::memory::ListFilter;
use cairn_store::testing::{TestDb, rule};
use cairn_store::{Store, StoreError};
use serde_json::{Value, json};

fn selector(value: Value) -> AppliesWhenField {
    if value.is_null() {
        AppliesWhenField::Null
    } else {
        AppliesWhenField::parse(&value).expect("selector")
    }
}

fn ruled(title: &str, applies_when: AppliesWhenField) -> cairn_core::memory::SaveInput {
    let mut input = rule(title);
    input.applies_when = applies_when;
    input
}

async fn column(store: &Store, id: &str) -> Option<Value> {
    sqlx::query_scalar("SELECT applies_when FROM memories WHERE memory_id = $1")
        .bind(id)
        .fetch_one(store.pool())
        .await
        .unwrap()
}

fn conflict(error: StoreError) -> String {
    match error {
        StoreError::Conflict(message) => message,
        other => panic!("{other}"),
    }
}

#[tokio::test]
async fn replay_omission_preserves_selectors() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let stored = json!({"paths":["src/a.rs","src/b.rs"],"commands":["cargo test"]});
    let saved = db
        .store
        .save(
            &me,
            ruled("Omission keeps", selector(stored.clone())),
            &work,
        )
        .await
        .unwrap();
    let memory = db.store.get(&me, &saved.id).await.unwrap();
    assert_eq!(
        memory.identity_hash,
        identity_hash(
            memory.kind,
            &memory.title,
            &memory.summary,
            &memory.fields.to_json()
        )
    );
    assert_eq!(column(&db.store, &saved.id).await, Some(stored));
    let again = db
        .store
        .save(&me, rule("Omission keeps"), &work)
        .await
        .unwrap();
    assert!(again.deduplicated);
    assert_eq!(again.id, saved.id);
    assert_eq!(
        column(&db.store, &saved.id).await,
        Some(json!({"paths":["src/a.rs","src/b.rs"],"commands":["cargo test"]}))
    );
    assert_eq!(db.store.get(&me, &saved.id).await.unwrap().proof_count, 2);
    let views = db
        .store
        .memory_views(&me, vec![db.store.get(&me, &saved.id).await.unwrap()])
        .await
        .unwrap();
    assert_eq!(
        views[0].applies_when.as_ref().map(AppliesWhen::to_value),
        Some(json!({"paths":["src/a.rs","src/b.rs"],"commands":["cargo test"]}))
    );
    db.finish().await;
}

#[tokio::test]
async fn replay_equal_reordered_lists_deduplicates() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let saved = db
        .store
        .save(
            &me,
            ruled(
                "Reorder dedupes",
                selector(json!({"paths":["b.rs","a.rs"],"agents":["grok","codex"]})),
            ),
            &work,
        )
        .await
        .unwrap();
    let again = db
        .store
        .save(
            &me,
            ruled(
                "Reorder dedupes",
                selector(json!({"paths":["a.rs","b.rs"],"agents":["codex","grok"]})),
            ),
            &work,
        )
        .await
        .unwrap();
    assert!(again.deduplicated);
    assert_eq!(again.id, saved.id);
    assert_eq!(
        column(&db.store, &saved.id).await,
        Some(json!({"agents":["codex","grok"],"paths":["a.rs","b.rs"]}))
    );
    assert_eq!(db.store.get(&me, &saved.id).await.unwrap().proof_count, 2);
    db.finish().await;
}

#[tokio::test]
async fn replay_explicit_null_conflicts_with_condition() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let saved = db
        .store
        .save(
            &me,
            ruled("Null conflicts", selector(json!({"agents":["codex"]}))),
            &work,
        )
        .await
        .unwrap();
    let err = db
        .store
        .save(&me, ruled("Null conflicts", AppliesWhenField::Null), &work)
        .await
        .unwrap_err();
    assert_eq!(conflict(err), "applies_when differs from the stored memory");
    assert_eq!(
        column(&db.store, &saved.id).await,
        Some(json!({"agents":["codex"]}))
    );
    assert_eq!(db.store.get(&me, &saved.id).await.unwrap().proof_count, 1);
    db.finish().await;
}

#[tokio::test]
async fn correction_inherits_selectors() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let saved = db
        .store
        .save(
            &me,
            ruled(
                "Inherit source",
                selector(json!({"paths":["crates/store/"]})),
            ),
            &work,
        )
        .await
        .unwrap();
    let mut next = rule("Inherit successor");
    next.supersedes = Some(saved.id.clone());
    let successor = db.store.save(&me, next, &work).await.unwrap();
    assert!(!successor.deduplicated);
    assert_ne!(successor.id, saved.id);
    assert_eq!(
        column(&db.store, &successor.id).await,
        Some(json!({"paths":["crates/store/"]}))
    );
    db.finish().await;
}

#[tokio::test]
async fn correction_with_new_identity_can_clear() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let saved = db
        .store
        .save(
            &me,
            ruled("Clear source", selector(json!({"agents":["hermes"]}))),
            &work,
        )
        .await
        .unwrap();
    let mut next = ruled("Clear successor", AppliesWhenField::Null);
    next.supersedes = Some(saved.id.clone());
    let successor = db.store.save(&me, next, &work).await.unwrap();
    assert!(!successor.deduplicated);
    assert!(column(&db.store, &successor.id).await.is_none());
    assert_eq!(
        column(&db.store, &saved.id).await,
        Some(json!({"agents":["hermes"]}))
    );
    db.finish().await;
}

#[tokio::test]
async fn conflicting_replay_does_not_increment_proof() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let saved = db
        .store
        .save(
            &me,
            ruled("Proof stays", selector(json!({"paths":["src/a.rs"]}))),
            &work,
        )
        .await
        .unwrap();
    let before = db.store.get(&me, &saved.id).await.unwrap();
    let err = db
        .store
        .save(
            &me,
            ruled("Proof stays", selector(json!({"paths":["src/b.rs"]}))),
            &work,
        )
        .await
        .unwrap_err();
    assert_eq!(conflict(err), "applies_when differs from the stored memory");
    let after = db.store.get(&me, &saved.id).await.unwrap();
    assert_eq!(after.proof_count, 1);
    assert_eq!(after.identity_hash, before.identity_hash);
    assert_eq!(
        column(&db.store, &saved.id).await,
        Some(json!({"paths":["src/a.rs"]}))
    );
    db.finish().await;
}

#[tokio::test]
async fn conditional_round_trip() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let other = db.person("other").await;
    let work = WorkContext::default();
    db.store
        .save(&me, rule("Unrestricted export"), &work)
        .await
        .unwrap();
    db.store
        .save(
            &me,
            ruled(
                "Conditional export",
                selector(
                    json!({"paths":["crates/store/"],"commands":["cargo test"],"agents":["codex"]}),
                ),
            ),
            &work,
        )
        .await
        .unwrap();
    let export = db.store.export_owned(&me).await.unwrap();
    let value = serde_json::to_value(&export).unwrap();
    let memories = value["memories"].as_array().unwrap();
    let plain = memories
        .iter()
        .find(|item| item["title"] == "Unrestricted export")
        .unwrap();
    assert!(plain.get("applies_when").is_none());
    let conditional = memories
        .iter()
        .find(|item| item["title"] == "Conditional export")
        .unwrap();
    assert_eq!(
        conditional["applies_when"],
        json!({"agents":["codex"],"commands":["cargo test"],"paths":["crates/store/"]})
    );
    let report = db
        .store
        .import_memories(&other, memories, false)
        .await
        .unwrap();
    assert_eq!(report.new, 2, "{:?}", report.invalid);
    assert!(report.invalid.is_empty());
    let imported = db
        .store
        .list(&other, &ListFilter::default())
        .await
        .unwrap()
        .memories
        .into_iter()
        .find(|memory| memory.title == "Conditional export")
        .unwrap();
    assert_eq!(
        imported.applies_when.map(|value| value.to_value()),
        Some(json!({"agents":["codex"],"commands":["cargo test"],"paths":["crates/store/"]}))
    );
    db.finish().await;
}

#[tokio::test]
async fn old_file_imports_unrestricted() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let item = json!({
        "kind": "rule",
        "title": "Old file rule",
        "summary": "Old file rule summary for the test",
        "reason": "because the test needs one",
        "scope": "personal"
    });
    let report = db.store.import_memories(&me, &[item], false).await.unwrap();
    assert_eq!(report.new, 1, "{:?}", report.invalid);
    let imported = db
        .store
        .list(&me, &ListFilter::default())
        .await
        .unwrap()
        .memories
        .into_iter()
        .find(|memory| memory.title == "Old file rule")
        .unwrap();
    assert!(imported.applies_when.is_none());
    assert!(column(&db.store, &imported.id).await.is_none());
    db.finish().await;
}

#[tokio::test]
async fn dry_run_conflicts_like_a_real_import() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let saved = db
        .store
        .save(
            &me,
            ruled("Import conflict", selector(json!({"paths":["src/a.rs"]}))),
            &work,
        )
        .await
        .unwrap();
    let item = json!({
        "kind": "rule",
        "title": "Import conflict",
        "summary": "Import conflict summary for the test",
        "reason": "because the test needs one",
        "scope": "personal",
        "applies_when": {"paths":["src/b.rs"]}
    });
    let dry = db
        .store
        .import_memories(&me, std::slice::from_ref(&item), true)
        .await
        .unwrap();
    let real = db
        .store
        .import_memories(&me, std::slice::from_ref(&item), false)
        .await
        .unwrap();
    assert_eq!(dry.new, real.new);
    assert_eq!(dry.duplicate, real.duplicate);
    assert_eq!(dry.invalid.len(), 1);
    assert_eq!(dry.invalid[0].index, real.invalid[0].index);
    assert_eq!(dry.invalid[0].error, real.invalid[0].error);
    assert_eq!(
        dry.invalid[0].error,
        "applies_when differs from the stored memory"
    );
    assert_eq!(
        column(&db.store, &saved.id).await,
        Some(json!({"paths":["src/a.rs"]}))
    );
    assert_eq!(db.store.get(&me, &saved.id).await.unwrap().proof_count, 1);

    let fresh = json!([
        {
            "kind": "rule",
            "title": "File pair",
            "summary": "File pair summary for the test",
            "reason": "because the test needs one",
            "scope": "personal",
            "applies_when": {"agents":["codex"]}
        },
        {
            "kind": "rule",
            "title": "File pair",
            "summary": "File pair summary for the test",
            "reason": "because the test needs one",
            "scope": "personal",
            "applies_when": {"agents":["grok"]}
        }
    ]);
    let items = fresh.as_array().unwrap();
    let dry = db.store.import_memories(&me, items, true).await.unwrap();
    let real = db.store.import_memories(&me, items, false).await.unwrap();
    assert_eq!((dry.new, dry.duplicate), (real.new, real.duplicate));
    assert_eq!(dry.new, 1);
    assert_eq!(dry.invalid.len(), real.invalid.len());
    assert_eq!(dry.invalid[0].error, real.invalid[0].error);
    assert_eq!(
        dry.invalid[0].error,
        "applies_when differs from the stored memory"
    );
    db.finish().await;
}
