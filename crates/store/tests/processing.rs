//! Step 6b: the link job, global promotion and its guards, quarantine auto-retry.

use cairn_core::capture::WorkContext;
use cairn_core::memory::{Kind, Scope};
use cairn_core::retrieve::brief::BriefBudget;
use cairn_store::memory::ListFilter;
use cairn_store::testing::{TestDb, rule, save_input};
use sqlx::Row;

fn in_project(id: &str, files: &[&str]) -> WorkContext {
    WorkContext {
        project_id: Some(id.to_owned()),
        files: files.iter().map(|f| (*f).to_owned()).collect(),
        ..WorkContext::default()
    }
}

fn with_files(files: &[&str]) -> WorkContext {
    WorkContext {
        files: files.iter().map(|f| (*f).to_owned()).collect(),
        ..WorkContext::default()
    }
}

/// `(source, target, relation, origin)` of every link, sorted.
async fn links(db: &TestDb) -> Vec<(String, String, String, String)> {
    sqlx::query("SELECT source_id, target_id, relation, origin FROM links ORDER BY created_at, source_id, target_id")
        .fetch_all(db.store.pool())
        .await
        .unwrap()
        .iter()
        .map(|r| {
            (
                r.get("source_id"),
                r.get("target_id"),
                r.get("relation"),
                r.get("origin"),
            )
        })
        .collect()
}

fn tilted(weight: f32, axis: usize) -> Vec<f32> {
    let mut v = vec![0.0; 384];
    v[0] = weight;
    v[axis] = (1.0 - weight * weight).sqrt();
    v
}

async fn current_embedding_hash(store: &cairn_store::Store, id: &str) -> String {
    store
        .embed_items(&[id.to_owned()])
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.alias_ord.is_none())
        .unwrap()
        .source_hash
}

#[tokio::test]
async fn link_job_relates_shared_file_within_cohort() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (a, b) = (db.person("a").await, db.person("b").await);
    let (project, _) = store
        .init_project(&a, "github.com/acme/one", None)
        .await
        .unwrap();
    store
        .join_project(&b, &project.project_id, None)
        .await
        .unwrap();
    let first = store
        .save(
            &a,
            rule("Queue claims use leases"),
            &in_project(&project.project_id, &["src/jobs/queue.rs"]),
        )
        .await
        .unwrap()
        .id;
    let second = store
        .save(
            &b,
            rule("Queue retries are capped"),
            &in_project(&project.project_id, &["src/jobs/queue.rs"]),
        )
        .await
        .unwrap()
        .id;
    let unrelated = store
        .save(
            &a,
            rule("Billing rounds to cents"),
            &in_project(&project.project_id, &["src/billing/money.rs"]),
        )
        .await
        .unwrap()
        .id;
    for id in [&first, &second, &unrelated] {
        store.link_memory(id).await.unwrap();
    }
    let shown = links(&db).await;
    assert_eq!(
        shown.len(),
        1,
        "only the shared file links, across members of one project: {shown:?}"
    );
    let mut ends = [shown[0].0.clone(), shown[0].1.clone()];
    ends.sort();
    let mut want = [first.clone(), second.clone()];
    want.sort();
    assert_eq!(
        (ends, shown[0].2.as_str(), shown[0].3.as_str()),
        (want, "relates", "auto")
    );
    // Running the job again changes nothing.
    assert_eq!(store.link_memory(&second).await.unwrap(), 0);
    db.finish().await;
}

#[tokio::test]
async fn link_job_never_crosses_cohort() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (a, b) = (db.person("a").await, db.person("b").await);
    let work = with_files(&["src/shared.rs"]);
    let one = store
        .save(&a, rule("Alice private rule"), &work)
        .await
        .unwrap()
        .id;
    let two = store
        .save(&b, rule("Bob private rule"), &work)
        .await
        .unwrap()
        .id;
    store.link_memory(&one).await.unwrap();
    store.link_memory(&two).await.unwrap();
    assert!(
        links(&db).await.is_empty(),
        "two people's personal memories are never linked"
    );

    // Nor does a personal memory kept inside a shared project link to another member's.
    let (project, _) = store
        .init_project(&a, "github.com/acme/two", None)
        .await
        .unwrap();
    store
        .join_project(&b, &project.project_id, None)
        .await
        .unwrap();
    let mut mine = rule("Alice personal in project");
    mine.scope = Some(Scope::Personal);
    let mine = store
        .save(
            &a,
            mine,
            &in_project(&project.project_id, &["src/shared.rs"]),
        )
        .await
        .unwrap()
        .id;
    let theirs = store
        .save(
            &b,
            rule("Bob project rule here"),
            &in_project(&project.project_id, &["src/shared.rs"]),
        )
        .await
        .unwrap()
        .id;
    store.link_memory(&theirs).await.unwrap();
    store.link_memory(&mine).await.unwrap();
    // The raw table: one personal memory of Bob's against Alice's personal memory in the same
    // project must not link, whatever the read path would hide.
    let mut bob_personal = rule("Bob personal in project");
    bob_personal.scope = Some(Scope::Personal);
    let bob_personal = store
        .save(
            &b,
            bob_personal,
            &in_project(&project.project_id, &["src/shared.rs"]),
        )
        .await
        .unwrap()
        .id;
    store.link_memory(&bob_personal).await.unwrap();
    store.link_memory(&mine).await.unwrap();
    let raw = links(&db).await;
    assert!(
        !raw.iter()
            .any(|l| [&l.0, &l.1].contains(&&bob_personal) && [&l.0, &l.1].contains(&&mine)),
        "personal memories of two members never link: {raw:?}"
    );
    // Alice (a project member) may be linked from her personal memory to a project rule; the link
    // is hidden from Bob, who cannot read her personal memory, and no link reaches her first rule.
    let seen_by_bob = store.get(&b, &theirs).await.unwrap();
    assert!(
        seen_by_bob
            .links
            .iter()
            .all(|l| ![&l.source, &l.target].contains(&&mine)),
        "{:?}",
        seen_by_bob.links
    );
    let all = links(&db).await;
    assert!(
        !all.iter()
            .any(|l| [&l.0, &l.1].contains(&&theirs) && [&l.0, &l.1].contains(&&one)),
        "{all:?}"
    );
    db.finish().await;
}

#[tokio::test]
async fn link_job_caps_at_8() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/hub", None)
        .await
        .unwrap();
    let mut ids = Vec::new();
    for n in 0..12 {
        let id = store
            .save(
                &me,
                rule(&format!("Hub rule number {n}")),
                &in_project(&project.project_id, &["src/hub.rs"]),
            )
            .await
            .unwrap()
            .id;
        ids.push(id);
    }
    for id in &ids {
        store.link_memory(id).await.unwrap();
    }
    let all = links(&db).await;
    let mut most = 0;
    for id in &ids {
        let n = all.iter().filter(|l| &l.0 == id || &l.1 == id).count();
        assert!(n <= 8, "{id} carries {n} auto links");
        most = most.max(n);
    }
    assert_eq!(most, 8, "the cap is what stopped the linking");
    db.finish().await;
}

#[tokio::test]
async fn gotcha_fix_links_procedure() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/ship", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id, &[]);
    let procedure = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "procedure", "title": "Release checklist", "summary": "How a release is cut and verified.",
                "reason": "Releases broke before.", "fields": {"steps": ["Run `deploy_check` first", "Tag the release"]}})),
            &work,
        )
        .await
        .unwrap()
        .id;
    let gotcha = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "gotcha", "title": "Release fails on stale config", "summary": "The release job exits early when the config is stale.",
                "reason": "Seen twice.", "fields": {"symptom": "job exits", "fix": "Run `deploy_check` before tagging"}})),
            &work,
        )
        .await
        .unwrap()
        .id;
    store.link_memory(&gotcha).await.unwrap();
    assert_eq!(
        links(&db).await,
        [(
            procedure.clone(),
            gotcha.clone(),
            "fixes".into(),
            "auto".into()
        )],
        "the procedure fixes the gotcha, not just relates to it"
    );
    // The reverse direction finds the same pair and adds nothing.
    assert_eq!(store.link_memory(&procedure).await.unwrap(), 0);
    db.finish().await;
}

/// Two owners, two projects, one gotcha learned twice (cosine 0.97). Returns the ids.
async fn twin_gotchas(db: &TestDb) -> (String, String, String, String, String) {
    let store = &db.store;
    let (a, b) = (db.person("a").await, db.person("b").await);
    let (pa, _) = store
        .init_project(&a, "github.com/acme/one", None)
        .await
        .unwrap();
    let (pb, _) = store
        .init_project(&b, "github.com/acme/two", None)
        .await
        .unwrap();
    let gotcha = |title: &str| {
        save_input(serde_json::json!({
            "kind": "gotcha", "title": title, "summary": "Webhooks are delivered twice by the provider.",
            "reason": "Seen in production.", "fields": {"symptom": "double charge", "fix": "Dedupe on the event id"},
            "evidence": ["src/webhooks/replay.rs", "https://internal.example/runbooks/webhooks"]}))
    };
    let one = store
        .save(
            &a,
            gotcha("Webhook replays double charge"),
            &in_project(&pa.project_id, &[]),
        )
        .await
        .unwrap()
        .id;
    let two = store
        .save(
            &b,
            gotcha("Provider replays webhook events"),
            &in_project(&pb.project_id, &[]),
        )
        .await
        .unwrap()
        .id;
    store
        .upsert_embedding(
            &one,
            &current_embedding_hash(&db.store, &one).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    store
        .upsert_embedding(
            &two,
            &current_embedding_hash(&db.store, &two).await,
            &tilted(0.97, 2),
        )
        .await
        .unwrap();
    (a, b, one, two, pa.project_id)
}

async fn globals(db: &TestDb) -> Vec<String> {
    sqlx::query_scalar("SELECT memory_id FROM memories WHERE scope = 'global' AND origin = 'system' ORDER BY memory_id")
        .fetch_all(db.store.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn promoted_global_copy_keeps_source_detail() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (a, b) = (db.person("a").await, db.person("b").await);
    let (pa, _) = store
        .init_project(&a, "github.com/acme/one", None)
        .await
        .unwrap();
    let (pb, _) = store
        .init_project(&b, "github.com/acme/two", None)
        .await
        .unwrap();
    let gotcha = |title: &str, detail: &str| {
        save_input(serde_json::json!({
            "kind": "gotcha",
            "title": title,
            "summary": "Webhooks are delivered twice by the provider.",
            "reason": "Seen in production.",
            "detail": detail,
            "fields": {"symptom": "double charge", "fix": "Dedupe on the event id"}
        }))
    };
    let older = store
        .save(
            &a,
            gotcha(
                "Webhook replays double charge",
                "older detail stays on its own row",
            ),
            &in_project(&pa.project_id, &[]),
        )
        .await
        .unwrap()
        .id;
    let newer = store
        .save(
            &b,
            gotcha(
                "Provider replays webhook events",
                "newer detail must be copied onto the global row",
            ),
            &in_project(&pb.project_id, &[]),
        )
        .await
        .unwrap()
        .id;
    sqlx::query(
        "UPDATE memories SET created_at = now() - interval '1 minute' WHERE memory_id = $1",
    )
    .bind(&older)
    .execute(store.pool())
    .await
    .unwrap();
    store
        .upsert_embedding(
            &older,
            &current_embedding_hash(store, &older).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    store
        .upsert_embedding(
            &newer,
            &current_embedding_hash(store, &newer).await,
            &tilted(0.97, 2),
        )
        .await
        .unwrap();
    let global = store.promote_memory(&newer).await.unwrap().expect("copy");
    let (title, detail): (String, String) =
        sqlx::query_as("SELECT title, detail FROM memories WHERE memory_id = $1")
            .bind(&global)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!(title, "Provider replays webhook events");
    assert_eq!(detail, "newer detail must be copied onto the global row");
    db.finish().await;
}

#[tokio::test]
async fn promotion_skips_a_rule_that_names_a_project() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (a, b) = (db.person("a").await, db.person("b").await);
    let (pa, _) = store
        .init_project(&a, "github.com/acme/north", Some("North Ledger"))
        .await
        .unwrap();
    let (pb, _) = store
        .init_project(&b, "github.com/acme/south", Some("South Ledger"))
        .await
        .unwrap();
    let rule = |title: &str| {
        save_input(serde_json::json!({
            "kind": "rule",
            "title": title,
            "summary": "North Ledger claims jobs with a non-blocking lock.",
            "reason": "Waiting on a locked job wastes the worker.",
        }))
    };
    let older = store
        .save(
            &a,
            rule("Claim jobs without waiting"),
            &in_project(&pa.project_id, &[]),
        )
        .await
        .unwrap()
        .id;
    let newer = store
        .save(
            &b,
            rule("Take jobs without waiting"),
            &in_project(&pb.project_id, &[]),
        )
        .await
        .unwrap()
        .id;
    store
        .upsert_embedding(
            &older,
            &current_embedding_hash(store, &older).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    store
        .upsert_embedding(
            &newer,
            &current_embedding_hash(store, &newer).await,
            &tilted(0.97, 2),
        )
        .await
        .unwrap();
    assert!(store.promote_memory(&newer).await.unwrap().is_none());
    assert!(
        globals(&db).await.is_empty(),
        "a named project blocks the copy"
    );
    db.finish().await;
}

#[tokio::test]
async fn promotion_checks_the_newer_twins_text() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (a, b) = (db.person("a").await, db.person("b").await);
    let (pa, _) = store
        .init_project(&a, "github.com/acme/north", Some("North Ledger"))
        .await
        .unwrap();
    let (pb, _) = store
        .init_project(&b, "github.com/acme/south", Some("South Ledger"))
        .await
        .unwrap();
    let rule = |title: &str, detail: &str| {
        save_input(serde_json::json!({
            "kind": "rule",
            "title": title,
            "summary": "Workers claim a job with a non-blocking lock.",
            "reason": "Waiting on a locked job wastes the worker.",
            "detail": detail,
        }))
    };
    let older = store
        .save(
            &a,
            rule(
                "Claim jobs without waiting",
                "A non-blocking lock lets the worker take the next job.",
            ),
            &in_project(&pa.project_id, &[]),
        )
        .await
        .unwrap()
        .id;
    let newer = store
        .save(
            &b,
            rule(
                "Take jobs without waiting",
                "South Ledger keeps this queue on its own lock.",
            ),
            &in_project(&pb.project_id, &[]),
        )
        .await
        .unwrap()
        .id;
    sqlx::query(
        "UPDATE memories SET created_at = now() - interval '1 minute' WHERE memory_id = $1",
    )
    .bind(&older)
    .execute(store.pool())
    .await
    .unwrap();
    store
        .upsert_embedding(
            &older,
            &current_embedding_hash(store, &older).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    store
        .upsert_embedding(
            &newer,
            &current_embedding_hash(store, &newer).await,
            &tilted(0.97, 2),
        )
        .await
        .unwrap();
    assert!(store.promote_memory(&older).await.unwrap().is_none());
    assert!(
        globals(&db).await.is_empty(),
        "the newer twin names a project"
    );
    db.finish().await;
}

#[tokio::test]
async fn promotion_creates_one_global_across_owners() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (a, _b, one, two, _) = twin_gotchas(&db).await;
    store.consolidate_memory(&one).await.unwrap();
    store.consolidate_memory(&two).await.unwrap();
    let copies = globals(&db).await;
    assert_eq!(copies.len(), 1, "both twins promote to the same copy");
    let global = &copies[0];
    // The copy carries the lesson only: no one's evidence, and no person as its owner.
    let (owner, evidence): (String, i32) =
        sqlx::query_as("SELECT owner_id, cardinality(evidence) FROM memories WHERE memory_id = $1")
            .bind(global)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!((owner.as_str(), evidence), ("system", 0));
    let sources: i32 = sqlx::query_scalar(
        "SELECT min(cardinality(evidence)) FROM memories WHERE memory_id = ANY($1)",
    )
    .bind([one.as_str(), two.as_str()])
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert!(sources > 0, "the sources carry evidence the copy must not");
    let mut linked: Vec<_> = links(&db)
        .await
        .into_iter()
        .filter(|l| &l.0 == global)
        .map(|l| (l.1, l.2, l.3))
        .collect();
    linked.sort();
    let mut want = vec![
        (one.clone(), "relates".to_owned(), "auto".to_owned()),
        (two.clone(), "relates".to_owned(), "auto".to_owned()),
    ];
    want.sort();
    assert_eq!(linked, want);
    // A stranger reads the copy but sees neither source in its links.
    let stranger = db.person("stranger").await;
    let seen = store.get(&stranger, global).await.unwrap();
    assert_eq!(
        (seen.scope, seen.title.as_str()),
        (Scope::Global, "Provider replays webhook events")
    );
    assert!(seen.links.is_empty(), "{:?}", seen.links);
    // A promoted gotcha is system-made but has no 180-day clock: it lives while two sources do,
    // so the age sweep cannot expire it for the reconcile pass to revive.
    assert_eq!(seen.expires_at, None);
    assert!(store.get(&stranger, &one).await.is_err());
    // Nobody can forget the copy, and the audit trail has the promotion.
    assert!(store.forget(&stranger, global).await.is_err());
    assert!(store.forget(&a, global).await.is_err());
    let audit = store.list_audit(&a, &Default::default()).await.unwrap();
    assert!(
        audit.iter().any(|e| e.action == "memory_promoted"),
        "{audit:?}"
    );
    db.finish().await;
}

#[tokio::test]
async fn promotion_never_takes_personal_or_other_kinds() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (a, b) = (db.person("a").await, db.person("b").await);
    let (pa, _) = store
        .init_project(&a, "github.com/acme/one", None)
        .await
        .unwrap();
    let (pb, _) = store
        .init_project(&b, "github.com/acme/two", None)
        .await
        .unwrap();
    let save = |kind: &str, scope: &str, title: &str| {
        save_input(
            serde_json::json!({"kind": kind, "scope": scope, "title": title,
            "summary": "A statement that is the same everywhere.", "reason": "Stated twice on purpose.", "fields": {}}),
        )
    };
    let mut ids = Vec::new();
    // personal rule (even inside a project) vs project rule; project facts; project decisions.
    for (owner, project, kind, scope, title) in [
        (&a, &pa, "rule", "personal", "Personal rule in project"),
        (&b, &pb, "rule", "project", "Project rule elsewhere"),
        (&a, &pa, "fact", "project", "Fact in the first project"),
        (&b, &pb, "fact", "project", "Fact in the second project"),
        (&a, &pa, "decision", "project", "Decision in first project"),
        (&b, &pb, "decision", "project", "Decision in second project"),
    ] {
        let id = store
            .save(
                owner,
                save(kind, scope, title),
                &in_project(&project.project_id, &[]),
            )
            .await
            .unwrap()
            .id;
        store
            .upsert_embedding(
                &id,
                &current_embedding_hash(&db.store, &id).await,
                &tilted(1.0, 1),
            )
            .await
            .unwrap();
        ids.push(id);
    }
    for id in &ids {
        store.consolidate_memory(id).await.unwrap();
    }
    assert!(
        globals(&db).await.is_empty(),
        "no personal text, fact or decision is ever published"
    );
    db.finish().await;
}

#[tokio::test]
async fn promotion_redacts_the_copy() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (_a, _b, one, two, _) = twin_gotchas(&db).await;
    // A secret that slipped into a stored project memory (for example before a redaction rule existed).
    sqlx::query(
        "UPDATE memories SET summary = 'Key token=sk_live_abcdef123456789 leaked in a log line.',
                title = 'Rotate token=sk_live_abcdef123456789 now',
                reason = 'Seen with password=hunter2hunter2 in prod.',
                evidence = ARRAY['https://x.test/?token=sk_live_abcdef123456789'],
                fields = '{\"symptom\":\"x\",\"fix\":\"rotate password=hunter2hunter2 now\"}' WHERE memory_id = ANY($1)",
    )
    .bind([one.as_str(), two.as_str()])
    .execute(store.pool())
    .await
    .unwrap();
    store.consolidate_memory(&two).await.unwrap();
    let copy = globals(&db).await;
    assert_eq!(copy.len(), 1);
    let row = sqlx::query(
        "SELECT title || ' ' || summary || ' ' || reason || ' ' || fields::text || ' ' || array_to_string(evidence, ' ') AS text
           FROM memories WHERE memory_id = $1",
    )
    .bind(&copy[0])
    .fetch_one(store.pool())
    .await
    .unwrap();
    let text: String = row.get("text");
    for secret in ["sk_live_abcdef123456789", "hunter2hunter2"] {
        assert!(!text.contains(secret), "{text}");
    }
    db.finish().await;
}

#[tokio::test]
async fn promotion_withdrawn_below_two_live_sources() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (a, b, one, two, _) = twin_gotchas(&db).await;
    store.consolidate_memory(&two).await.unwrap();
    let global = globals(&db).await.remove(0);
    assert!(store.get(&b, &global).await.is_ok());
    // One source is forgotten: fewer than 2 live sources, the copy disappears for everyone.
    store.forget(&a, &one).await.unwrap();
    assert_eq!(store.reconcile_promoted().await.unwrap(), (0, 0));
    for person in [&a, &b] {
        let copy = store.get(person, &global).await.expect("copy stays active");
        assert_eq!(copy.status, cairn_core::memory::Status::Active);
    }
    // The sweep runs the same check and does not withdraw twice.
    store.sweep().await.unwrap();
    assert_eq!(store.reconcile_promoted().await.unwrap(), (0, 0));
    db.finish().await;
}

#[tokio::test]
async fn promotion_revives_with_two_live_sources() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (a, b, one, two, _) = twin_gotchas(&db).await;
    store.consolidate_memory(&two).await.unwrap();
    let global = globals(&db).await.remove(0);
    // A source expires: withdrawn. It comes back: the copy is live again.
    sqlx::query(
        "UPDATE memories SET expires_at = now() - interval '1 second' WHERE memory_id = $1",
    )
    .bind(&one)
    .execute(store.pool())
    .await
    .unwrap();
    assert_eq!(store.reconcile_promoted().await.unwrap(), (0, 0));
    assert!(
        store.get(&b, &global).await.is_ok(),
        "an old source is still live"
    );
    sqlx::query("UPDATE memories SET expires_at = NULL WHERE memory_id = $1")
        .bind(&one)
        .execute(store.pool())
        .await
        .unwrap();
    assert_eq!(store.reconcile_promoted().await.unwrap(), (0, 0));
    assert!(store.get(&a, &global).await.is_ok());
    // A stale source still counts as live.
    sqlx::query("UPDATE memories SET stale_cause = 'missing' WHERE memory_id = $1")
        .bind(&two)
        .execute(store.pool())
        .await
        .unwrap();
    assert_eq!(store.reconcile_promoted().await.unwrap(), (0, 0));
    db.finish().await;
}

#[tokio::test]
async fn quarantined_jobs_retry_without_a_human() {
    use cairn_core::process::jobs::{JOB_ATTEMPT_CAP, JobEnd, JobKind};
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    store.enqueue_job(JobKind::Link, "mem_x").await.unwrap();
    let job = store.claim_jobs(JobKind::Link, 1).await.unwrap().remove(0);
    store
        .settle_job(
            &job.job_id,
            job.claim_id.as_deref().unwrap(),
            JobEnd::Quarantine("bad".into()),
        )
        .await
        .unwrap();
    store.sweep().await.unwrap();
    assert_eq!(
        store.job_snapshot().await.unwrap().quarantined,
        1,
        "too soon to retry"
    );
    // The cool-down is a day, not an hour.
    sqlx::query(
        "UPDATE jobs SET finished_at = now() - interval '23 hours' WHERE status = 'quarantined'",
    )
    .execute(store.pool())
    .await
    .unwrap();
    store.sweep().await.unwrap();
    assert_eq!(store.job_snapshot().await.unwrap().quarantined, 1);
    sqlx::query(
        "UPDATE jobs SET finished_at = now() - interval '25 hours' WHERE status = 'quarantined'",
    )
    .execute(store.pool())
    .await
    .unwrap();
    store.sweep().await.unwrap();
    let snapshot = store.job_snapshot().await.unwrap();
    assert_eq!((snapshot.pending, snapshot.quarantined), (1, 0));
    // One try is left: a failure quarantines it again.
    let job = store.claim_jobs(JobKind::Link, 1).await.unwrap().remove(0);
    assert_eq!(job.attempts, JOB_ATTEMPT_CAP);
    store
        .settle_job(
            &job.job_id,
            job.claim_id.as_deref().unwrap(),
            JobEnd::Retry("still bad".into()),
        )
        .await
        .unwrap();
    assert_eq!(store.job_snapshot().await.unwrap().quarantined, 1);
    db.finish().await;
}

#[tokio::test]
async fn consolidation_records_memory_merged_for_the_owner() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (a, b) = (db.person("a").await, db.person("b").await);
    let older = store
        .save(&a, rule("Money is integer cents"), &WorkContext::default())
        .await
        .unwrap()
        .id;
    let newer = store
        .save(
            &a,
            rule("Money is stored as cents"),
            &WorkContext::default(),
        )
        .await
        .unwrap()
        .id;
    for (id, vector) in [(&older, tilted(1.0, 1)), (&newer, tilted(0.97, 2))] {
        store
            .upsert_embedding(id, &current_embedding_hash(&db.store, id).await, &vector)
            .await
            .unwrap();
    }
    let out = store.consolidate_memory(&older).await.unwrap();
    store.consolidate_memory(&newer).await.unwrap();
    assert!(
        out.superseded.is_empty() && out.related == vec![newer.clone()],
        "{out:?}"
    );
    let events = store.list_audit(&a, &Default::default()).await.unwrap();
    let merged: Vec<_> = events
        .iter()
        .filter(|e| e.action == "memory_merged")
        .collect();
    assert!(merged.is_empty(), "{events:?}");
    assert!(
        store
            .list_audit(&b, &Default::default())
            .await
            .unwrap()
            .is_empty()
    );
    db.finish().await;
}

#[tokio::test]
async fn quarantined_jobs_retry_once_after_an_upgrade() {
    use cairn_core::process::jobs::{JobEnd, JobKind};
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    store.enqueue_job(JobKind::Link, "mem_x").await.unwrap();
    let job = store.claim_jobs(JobKind::Link, 1).await.unwrap().remove(0);
    store
        .settle_job(
            &job.job_id,
            job.claim_id.as_deref().unwrap(),
            JobEnd::Quarantine("bad".into()),
        )
        .await
        .unwrap();
    // The first start only records the version; a restart on the same version retries nothing.
    for _ in 0..2 {
        assert_eq!(
            store
                .retry_quarantined_after_upgrade("0.1.5")
                .await
                .unwrap(),
            0
        );
    }
    assert_eq!(store.job_snapshot().await.unwrap().quarantined, 1);
    // A new version retries it at once, whatever its age, and only once.
    assert_eq!(
        store
            .retry_quarantined_after_upgrade("0.1.6")
            .await
            .unwrap(),
        1
    );
    let snapshot = store.job_snapshot().await.unwrap();
    assert_eq!((snapshot.pending, snapshot.quarantined), (1, 0));
    let job = store.claim_jobs(JobKind::Link, 1).await.unwrap().remove(0);
    store
        .settle_job(
            &job.job_id,
            job.claim_id.as_deref().unwrap(),
            JobEnd::Quarantine("still bad".into()),
        )
        .await
        .unwrap();
    assert_eq!(
        store
            .retry_quarantined_after_upgrade("0.1.6")
            .await
            .unwrap(),
        0
    );
    assert_eq!(store.job_snapshot().await.unwrap().quarantined, 1);
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_promotion_makes_one_copy() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (_a, _b, one, two, _) = twin_gotchas(&db).await;
    let store = &db.store;
    for _ in 0..3 {
        let (x, y) = tokio::join!(store.promote_memory(&one), store.promote_memory(&two));
        x.unwrap();
        y.unwrap();
    }
    assert_eq!(globals(&db).await.len(), 1, "racing twins share one copy");
    db.finish().await;
}

#[tokio::test]
async fn a_copy_not_yet_linked_is_joined_by_cosine() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (_a, _b, one, two, _) = twin_gotchas(&db).await;
    store.consolidate_memory(&two).await.unwrap();
    let global = globals(&db).await.remove(0);
    // The copy is embedded but its links are gone: only the vector can find it.
    sqlx::query("DELETE FROM links WHERE source_id = $1")
        .bind(&global)
        .execute(store.pool())
        .await
        .unwrap();
    store
        .upsert_embedding(
            &global,
            &current_embedding_hash(&db.store, &global).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    let c = db.person("c").await;
    let (pc, _) = store
        .init_project(&c, "github.com/acme/three", None)
        .await
        .unwrap();
    let three = store
        .save(
            &c,
            save_input(serde_json::json!({
                "kind": "gotcha", "title": "Webhook retries charge twice",
                "summary": "The provider redelivers webhooks.", "reason": "Seen in production.",
                "fields": {"symptom": "double charge", "fix": "Dedupe on the event id"}})),
            &in_project(&pc.project_id, &[]),
        )
        .await
        .unwrap()
        .id;
    store
        .upsert_embedding(
            &three,
            &current_embedding_hash(&db.store, &three).await,
            &tilted(0.98, 3),
        )
        .await
        .unwrap();
    assert_eq!(
        store.promote_memory(&three).await.unwrap().as_deref(),
        Some(global.as_str())
    );
    assert_eq!(
        globals(&db).await,
        std::slice::from_ref(&global),
        "no second copy"
    );
    let linked: Vec<String> = links(&db)
        .await
        .into_iter()
        .filter(|l| l.0 == global)
        .map(|l| l.1)
        .collect();
    assert!(linked.contains(&three), "{linked:?}");
    assert!(linked.contains(&one) || linked.contains(&two), "{linked:?}");
    db.finish().await;
}

/// The copy commits before its links. Rejecting that link write leaves an unembedded orphan
/// that the next promotion reuses, restoring both relates edges.
#[tokio::test]
async fn interrupted_promotion_reuses_unembedded_copy_and_restores_both_links() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (_a, _b, one, two, _) = twin_gotchas(&db).await;
    sqlx::query(
        "ALTER TABLE links ADD CONSTRAINT test_interrupt_promotion CHECK (relation <> 'relates') NOT VALID",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let interrupted = store
        .promote_memory(&one)
        .await
        .expect_err("the link constraint rejects the first promotion");
    assert!(
        interrupted.to_string().contains("test_interrupt_promotion"),
        "{interrupted}"
    );
    let copies = globals(&db).await;
    assert_eq!(copies.len(), 1, "one orphan global copy: {copies:?}");
    let orphan = copies[0].clone();
    let unembedded: bool =
        sqlx::query_scalar("SELECT embedding IS NULL FROM memories WHERE memory_id = $1")
            .bind(&orphan)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert!(unembedded, "the orphan has no embedding");
    let outgoing: Vec<_> = links(&db)
        .await
        .into_iter()
        .filter(|link| link.0 == orphan && link.2 == "relates")
        .collect();
    assert!(
        outgoing.is_empty(),
        "the orphan has no outgoing relates links: {outgoing:?}"
    );
    sqlx::query("ALTER TABLE links DROP CONSTRAINT test_interrupt_promotion")
        .execute(store.pool())
        .await
        .unwrap();
    let recovered = store
        .promote_memory(&one)
        .await
        .expect("retry promotes")
        .expect("retry returns the copy");
    assert_eq!(recovered, orphan, "retry reuses the orphan");
    assert_eq!(globals(&db).await, vec![orphan.clone()]);
    let restored = links(&db).await;
    let mut targets: Vec<String> = restored
        .iter()
        .filter(|link| link.0 == orphan && link.2 == "relates")
        .map(|link| link.1.clone())
        .collect();
    targets.sort();
    let mut want = vec![one.clone(), two.clone()];
    want.sort();
    assert_eq!(targets, want, "both sources are linked");
    let again = store
        .promote_memory(&one)
        .await
        .expect("third call")
        .expect("third call returns the copy");
    assert_eq!(again, orphan);
    assert_eq!(links(&db).await, restored);
    db.finish().await;
}

/// A twin hides behind more same-project neighbours than the index scan returns by default.
#[tokio::test]
async fn twin_search_finds_a_twin_behind_a_crowd_of_nearer_neighbours() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    // A second pool that forbids scans and sorts the HNSW index cannot replace, so the planner must
    // use it (a tiny test table would otherwise be read in full).
    let url = format!(
        "{}{}options=-c%20enable_seqscan%3Doff%20-c%20enable_bitmapscan%3Doff%20-c%20enable_sort%3Doff",
        db.url(),
        if db.url().contains('?') { "&" } else { "?" }
    );
    let indexed = cairn_store::Store::connect(&url, db.store.schema())
        .await
        .unwrap();
    let (a, b) = (db.person("a").await, db.person("b").await);
    let (pa, _) = indexed
        .init_project(&a, "github.com/acme/one", None)
        .await
        .unwrap();
    let (pb, _) = indexed
        .init_project(&b, "github.com/acme/two", None)
        .await
        .unwrap();
    let gotcha = |title: String| {
        save_input(serde_json::json!({
            "kind": "gotcha", "title": title, "summary": "Webhooks are delivered twice.",
            "reason": "Seen in production.", "fields": {"symptom": "double charge", "fix": "Dedupe on the event id"}}))
    };
    let subject = indexed
        .save(
            &a,
            gotcha("Webhook replays charge twice".into()),
            &in_project(&pa.project_id, &[]),
        )
        .await
        .unwrap()
        .id;
    indexed
        .upsert_embedding(
            &subject,
            &current_embedding_hash(&db.store, &subject).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    // 110 neighbours in the subject's own project, all nearer than the twin (which sits beside one
    // of them, so the graph can reach it).
    for n in 0..110 {
        let id = indexed
            .save(
                &a,
                gotcha(format!("Crowd gotcha number {n}")),
                &in_project(&pa.project_id, &[]),
            )
            .await
            .unwrap()
            .id;
        indexed
            .upsert_embedding(
                &id,
                &current_embedding_hash(&db.store, &id).await,
                &tilted(0.97, 2 + n),
            )
            .await
            .unwrap();
    }
    let twin = indexed
        .save(
            &b,
            gotcha("Provider replays webhook events".into()),
            &in_project(&pb.project_id, &[]),
        )
        .await
        .unwrap()
        .id;
    indexed
        .upsert_embedding(
            &twin,
            &current_embedding_hash(&db.store, &twin).await,
            &tilted(0.95, 2),
        )
        .await
        .unwrap();
    sqlx::raw_sql("ANALYZE memories")
        .execute(indexed.pool())
        .await
        .unwrap();
    assert!(
        indexed.promote_memory(&subject).await.unwrap().is_some(),
        "the twin is found past the first ef_search (100) index hits"
    );
    indexed.pool().close().await;
    db.finish().await;
}

#[tokio::test]
async fn the_link_cohort_excludes_expired_memories_and_promoted_copies() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (_a, _b, _one, two, pa) = twin_gotchas(&db).await;
    store.consolidate_memory(&two).await.unwrap();
    let global = globals(&db).await.remove(0);
    let a = db.person("c").await;
    store.join_project(&a, &pa, None).await.unwrap();
    let work = in_project(&pa, &["src/shared.rs"]);
    let live = store
        .save(&a, rule("Shared file rule one"), &work)
        .await
        .unwrap()
        .id;
    let gone = store
        .save(&a, rule("Shared file rule two"), &work)
        .await
        .unwrap()
        .id;
    let fresh = store
        .save(&a, rule("Shared file rule three"), &work)
        .await
        .unwrap()
        .id;
    sqlx::query(
        "UPDATE memories SET expires_at = now() - interval '1 second' WHERE memory_id = $1",
    )
    .bind(&gone)
    .execute(store.pool())
    .await
    .unwrap();
    // The promoted copy cites the same file, yet no rule links to it.
    sqlx::query(
        "INSERT INTO entities (memory_id, kind, name) VALUES ($1, 'file', 'src/shared.rs')",
    )
    .bind(&global)
    .execute(store.pool())
    .await
    .unwrap();
    store.link_memory(&fresh).await.unwrap();
    store.link_memory(&live).await.unwrap();
    let shown: Vec<_> = links(&db)
        .await
        .into_iter()
        .filter(|l| [&l.0, &l.1].iter().any(|id| [&live, &fresh].contains(id)))
        .collect();
    assert!(
        shown.iter().any(|l| [&l.0, &l.1].contains(&&gone)),
        "age does not drop a memory from the link cohort: {shown:?}"
    );
    assert!(
        shown.iter().all(|l| ![&l.0, &l.1].contains(&&global)),
        "a promoted copy stays out: {shown:?}"
    );
    db.finish().await;
}

#[tokio::test]
async fn a_stale_copy_that_lapses_is_not_revived_by_reconcile() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (_a, _b, _one, two, _) = twin_gotchas(&db).await;
    store.consolidate_memory(&two).await.unwrap();
    let global = globals(&db).await.remove(0);
    sqlx::query(
        "UPDATE memories SET status = 'active', stale_cause = 'feedback',
                status_changed_at = now() - interval '100 days' WHERE memory_id = $1",
    )
    .bind(&global)
    .execute(store.pool())
    .await
    .unwrap();
    store.sweep().await.unwrap();
    let after = |store: &cairn_store::Store| {
        let (store, global) = (store.clone(), global.clone());
        async move {
            sqlx::query_as::<_, (bool, String)>(
                "SELECT coalesce(expires_at <= now(), false), updated_at::text FROM memories WHERE memory_id = $1",
            )
            .bind(global)
            .fetch_one(store.pool())
            .await
            .unwrap()
        }
    };
    let first = after(store).await;
    assert!(
        !first.0,
        "sweep does not expire a stale promoted copy: {first:?}"
    );
    store.sweep().await.unwrap();
    assert_eq!(after(store).await, first, "a second sweep changes nothing");
    db.finish().await;
}

#[tokio::test]
async fn quarantined_twins_of_one_key_do_not_fail_the_sweep() {
    use cairn_core::process::jobs::{JobEnd, JobKind};
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    // Quarantining keeps one row per key, so the twin is written the way an older server left it.
    store.enqueue_job(JobKind::Link, "mem_x").await.unwrap();
    let job = store.claim_jobs(JobKind::Link, 1).await.unwrap().remove(0);
    store
        .settle_job(
            &job.job_id,
            job.claim_id.as_deref().unwrap(),
            JobEnd::Quarantine("bad".into()),
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO jobs (job_id, kind, job_key, status, attempts, finished_at)
         VALUES ('job_twin', 'link', 'mem_x', 'quarantined', 5, now())",
    )
    .execute(store.pool())
    .await
    .unwrap();
    assert_eq!(store.job_snapshot().await.unwrap().quarantined, 2);
    sqlx::query(
        "UPDATE jobs SET finished_at = now() - interval '25 hours' WHERE status = 'quarantined'",
    )
    .execute(store.pool())
    .await
    .unwrap();
    store
        .sweep()
        .await
        .expect("the retry cannot trip jobs_one_pending");
    let snapshot = store.job_snapshot().await.unwrap();
    assert_eq!((snapshot.pending, snapshot.quarantined), (1, 0));
    db.finish().await;
}

async fn column_rank(store: &cairn_store::Store, id: &str) -> String {
    sqlx::query_scalar("SELECT rank FROM memories WHERE memory_id = $1")
        .bind(id)
        .fetch_one(store.pool())
        .await
        .unwrap()
}

async fn column_proof(store: &cairn_store::Store, id: &str) -> i32 {
    sqlx::query_scalar("SELECT proof_count FROM memories WHERE memory_id = $1")
        .bind(id)
        .fetch_one(store.pool())
        .await
        .unwrap()
}

fn capture(
    event: &str,
    session: &str,
    kind: &str,
    content: &str,
    ok: Option<bool>,
    project: Option<&str>,
    file: Option<&str>,
) -> cairn_core::capture::ObservationInput {
    let mut context = serde_json::json!({
        "repository": "github.com/acme/one",
        "branch": "feat",
        "worktree": "wt-1",
    });
    if kind == "command" {
        context["commands"] = serde_json::json!([content.lines().next().unwrap_or("")]);
    }
    if let Some(file) = file {
        context["files"] = serde_json::json!([file]);
    }
    if let Some(project) = project {
        context["project_id"] = serde_json::json!(project);
    } else {
        // No project id, and not the person's repository: the fallback must not attach it.
        context["repository"] = serde_json::json!("local:scratch");
    }
    serde_json::from_value(serde_json::json!({
        "event_id": event,
        "session_id": session,
        "kind": kind,
        "ok": ok,
        "content": content,
        "context": context,
    }))
    .unwrap()
}

async fn distill_fail_fix(
    store: &cairn_store::Store,
    person: &str,
    session: &str,
    project: Option<&str>,
) {
    let fail = "cargo test\nexit 101: error[E0308]: mismatched types in src/billing/money.rs";
    store
        .capture(
            person,
            capture(
                &format!("{session}-c1"),
                session,
                "command",
                fail,
                Some(false),
                project,
                None,
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            person,
            capture(
                &format!("{session}-e1"),
                session,
                "edit",
                "Edit src/billing/money.rs\nx",
                None,
                project,
                Some("src/billing/money.rs"),
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            person,
            capture(
                &format!("{session}-c2"),
                session,
                "command",
                "cargo test",
                Some(true),
                project,
                None,
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            person,
            capture(
                &format!("{session}-a1"),
                session,
                "assistant",
                "Decision: keep the queue in Postgres\nReason: one database is enough here",
                None,
                project,
                None,
            ),
        )
        .await
        .unwrap();
    store.end_session(person, session).await.unwrap();
    store.distill_session(person, session).await.unwrap();
}

#[tokio::test]
async fn distilled_notes_take_project_scope_and_candidate_rank() {
    use cairn_core::memory::Kind;
    use cairn_core::process::Origin;
    use cairn_store::memory::ListFilter;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("a").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/one", None)
        .await
        .unwrap();
    let pid = project.project_id.clone();
    distill_fail_fix(store, &person, "in-project", Some(&pid)).await;
    distill_fail_fix(store, &person, "no-project", None).await;

    let all = store
        .list(&person, &ListFilter::default())
        .await
        .unwrap()
        .memories;
    let gotcha = all
        .iter()
        .find(|m| m.kind == Kind::Gotcha && m.project_id.as_deref() == Some(pid.as_str()))
        .expect("project gotcha");
    assert_eq!(gotcha.scope, Scope::Project, "project session");
    assert_eq!(column_rank(store, &gotcha.id).await, "candidate");
    assert_eq!(gotcha.origin, Origin::System);
    for kind in [Kind::Fact, Kind::Decision] {
        let note = all
            .iter()
            .find(|m| m.kind == kind && m.project_id.as_deref() == Some(pid.as_str()))
            .unwrap_or_else(|| panic!("project {kind:?}"));
        assert_eq!(note.scope, Scope::Project);
        assert_eq!(column_rank(store, &note.id).await, "candidate");
        assert_eq!(note.origin, Origin::System);
    }
    let lone = all
        .iter()
        .find(|m| m.kind == Kind::Gotcha && m.project_id.is_none())
        .expect("personal gotcha");
    assert_eq!(lone.scope, Scope::Personal);
    assert_eq!(column_rank(store, &lone.id).await, "candidate");
    let handoffs: Vec<_> = all.iter().filter(|m| m.kind == Kind::Handoff).collect();
    assert_eq!(handoffs.len(), 2);
    for handoff in handoffs {
        assert_eq!(handoff.scope, Scope::Personal);
        assert_eq!(column_rank(store, &handoff.id).await, "normal");
    }
    let counts = store
        .project_counts(std::slice::from_ref(&pid))
        .await
        .unwrap();
    let project_notes = all
        .iter()
        .filter(|m| m.scope == Scope::Project && m.project_id.as_deref() == Some(pid.as_str()))
        .count() as i64;
    assert!(project_notes >= 1);
    assert_eq!(counts[&pid].memories, project_notes);
    assert_eq!(counts[&pid].candidates, project_notes);
    db.finish().await;
}

#[tokio::test]
async fn using_a_candidate_promotes_it() {
    use cairn_core::memory::Kind;
    use cairn_store::memory::{ListFilter, Vote};

    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("a").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/one", None)
        .await
        .unwrap();
    let pid = project.project_id;
    distill_fail_fix(store, &person, "s1", Some(&pid)).await;
    let all = store
        .list(&person, &ListFilter::default())
        .await
        .unwrap()
        .memories;
    let id = |kind| {
        all.iter()
            .find(|m| m.kind == kind)
            .unwrap_or_else(|| panic!("{kind:?}"))
            .id
            .clone()
    };
    let (gotcha, fact, decision) = (id(Kind::Gotcha), id(Kind::Fact), id(Kind::Decision));
    assert_eq!(column_rank(store, &gotcha).await, "candidate");
    store
        .mark_fetched(std::slice::from_ref(&gotcha))
        .await
        .unwrap();
    assert_eq!(column_rank(store, &gotcha).await, "normal");
    assert_eq!(column_rank(store, &fact).await, "candidate");
    store.feedback(&person, &fact, Vote::Helpful).await.unwrap();
    assert_eq!(column_rank(store, &fact).await, "normal");
    assert_eq!(column_rank(store, &decision).await, "candidate");
    store
        .save(
            &person,
            save_input(serde_json::json!({
                "kind": "decision",
                "title": "keep the queue in Postgres",
                "summary": "decision noted in a session: keep the queue in Postgres",
                "reason": "one database is enough here",
                "scope": "project",
            })),
            &WorkContext {
                project_id: Some(pid.clone()),
                repository: Some("github.com/acme/one".into()),
                branch: Some("feat".into()),
                worktree: Some("wt-1".into()),
                ..WorkContext::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(column_rank(store, &decision).await, "normal");
    let decisions = store
        .list(
            &person,
            &ListFilter {
                kind: Some(Kind::Decision),
                ..ListFilter::default()
            },
        )
        .await
        .unwrap()
        .memories;
    assert_eq!(decisions.len(), 1);
    db.finish().await;
}

#[tokio::test]
async fn restatement_promotes_a_system_candidate() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("a").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/one", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id, &[]);
    let older = store
        .save(&person, rule("Queue claims use leases"), &work)
        .await
        .unwrap()
        .id;
    let newer = store
        .save(&person, rule("Queue claims still use leases"), &work)
        .await
        .unwrap()
        .id;
    store
        .upsert_embedding(
            &older,
            &current_embedding_hash(&db.store, &older).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    store
        .upsert_embedding(
            &newer,
            &current_embedding_hash(&db.store, &newer).await,
            &tilted(0.99, 1),
        )
        .await
        .unwrap();
    sqlx::query("UPDATE memories SET origin = 'system', rank = CASE WHEN memory_id = $1 THEN 'candidate' ELSE rank END WHERE memory_id IN ($1, $2)")
        .bind(&newer)
        .bind(&older)
        .execute(store.pool())
        .await
        .unwrap();
    let out = store.consolidate_memory(&older).await.unwrap();
    assert!(out.superseded.is_empty(), "{out:?}");
    assert_eq!(out.related, vec![newer.clone()]);
    assert_eq!(column_rank(store, &newer).await, "candidate");
    assert_eq!(column_rank(store, &older).await, "normal");
    assert_eq!(column_proof(store, &newer).await, 1);
    assert_eq!(column_proof(store, &older).await, 1);
    db.finish().await;
}

#[tokio::test]
async fn duplicate_saves_count_proofs() {
    use cairn_core::memory::model::Rank;
    use cairn_core::retrieve::pack::{Hit, pack};

    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("a").await;
    let input = save_input(serde_json::json!({
        "kind": "gotcha",
        "title": "Retry the webhook once",
        "summary": "The provider delivers the same webhook twice after a timeout.",
        "reason": "A second delivery double-charges the customer.",
        "fields": {"symptom": "two charges", "cause": "a retry", "fix": "dedupe the event id"}
    }));
    let work = WorkContext::default();
    let first = store.save(&person, input.clone(), &work).await.unwrap();
    assert!(!first.deduplicated);
    sqlx::query("UPDATE memories SET rank = 'candidate', origin = 'system' WHERE memory_id = $1")
        .bind(&first.id)
        .execute(store.pool())
        .await
        .unwrap();
    let second = store.save(&person, input.clone(), &work).await.unwrap();
    let third = store.save(&person, input, &work).await.unwrap();
    assert!(second.deduplicated && third.deduplicated);
    assert_eq!(second.id, first.id);
    assert_eq!(third.id, first.id);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM memories WHERE memory_id = $1")
        .bind(&first.id)
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(rows, 1);
    assert_eq!(column_proof(store, &first.id).await, 3);
    assert_eq!(column_rank(store, &first.id).await, "normal");
    let memory = store.get(&person, &first.id).await.unwrap();
    assert_eq!(memory.rank, Rank::Normal);
    let cards = pack(
        &[Hit {
            memory,
            score: 1.0,
            why: String::new(),
        }],
        5,
        1200,
    );
    let json = serde_json::to_value(&cards).unwrap();
    assert_eq!(json["results"][0]["seen"], 3);
    db.finish().await;
}

#[tokio::test]
async fn coached_candidates_cannot_automatically_merge() {
    use cairn_core::memory::Status;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("coached").await;
    let (project, _) = store
        .init_project(
            &person,
            "github.com/acme/coaching",
            Some("E2E Candidate consolidations"),
        )
        .await
        .unwrap();
    let work = in_project(&project.project_id, &[]);
    let existing = store
        .save(&person, rule("Queue claims use leases"), &work)
        .await
        .unwrap();
    // A weak title hides the note; a short reason alone would only be advice.
    let mut weak = rule("Queue claims still use leases");
    weak.title = "Queue leases".into();
    weak.reason = "Seen.".into();
    let coached = store.save_from(&person, weak, &work, None).await.unwrap();
    assert!(!coached.hints.is_empty());
    for id in [&existing.id, &coached.id] {
        store
            .upsert_embedding(
                id,
                &current_embedding_hash(store, id).await,
                &tilted(1.0, 1),
            )
            .await
            .unwrap();
    }
    for id in [&existing.id, &coached.id] {
        let out = store.consolidate_memory(id).await.unwrap();
        assert!(
            out.superseded.is_empty() && out.related.is_empty(),
            "{out:?}"
        );
        assert_eq!(store.get(&person, id).await.unwrap().status, Status::Active);
    }
    assert_eq!(column_rank(store, &coached.id).await, "candidate");
    assert_eq!(column_rank(store, &existing.id).await, "normal");
    assert!(links(&db).await.is_empty());
    let mut retry = rule("Queue claims use leases");
    retry.reason = "Seen.".into();
    let saved = store.save_from(&person, retry, &work, None).await.unwrap();
    assert!(saved.deduplicated && saved.hints.is_empty());
    assert_eq!(saved.id, existing.id);
    assert_eq!(column_rank(store, &existing.id).await, "normal");
    db.finish().await;
}

/// Cosine is high enough to supersede, but `node 20` and `node 22` are different rare tokens.
#[tokio::test]
async fn rare_tokens_relate_instead_of_superseding() {
    use cairn_core::memory::Status;
    use cairn_core::memory::model::Rank;
    use cairn_core::retrieve::filter::Filter;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("a").await;
    let work = WorkContext::default();
    let older = store
        .save(&person, rule("Use node 20 for the desktop app"), &work)
        .await
        .unwrap()
        .id;
    let newer = store
        .save(&person, rule("Use node 22 for the desktop app"), &work)
        .await
        .unwrap()
        .id;
    store
        .upsert_embedding(
            &older,
            &current_embedding_hash(&db.store, &older).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    store
        .upsert_embedding(
            &newer,
            &current_embedding_hash(&db.store, &newer).await,
            &tilted(0.97, 2),
        )
        .await
        .unwrap();
    let out = store.consolidate_memory(&newer).await.unwrap();
    assert!(out.superseded.is_empty(), "{out:?}");
    assert_eq!(out.related, vec![older.clone()]);
    let linked = links(&db).await;
    assert!(
        linked.iter().any(|link| {
            link.2 == "relates"
                && link.3 == "auto"
                && ((link.0 == newer && link.1 == older) || (link.0 == older && link.1 == newer))
        }),
        "{linked:?}"
    );
    for id in [&older, &newer] {
        let memory = store.get(&person, id).await.unwrap();
        assert_eq!(memory.status, Status::Active);
        assert_eq!(memory.rank, Rank::Normal);
    }
    let cards = store
        .search(
            &person,
            "desktop app",
            Some(&tilted(1.0, 1)),
            5,
            1200,
            &Filter::default(),
        )
        .await
        .unwrap();
    let ids: Vec<&str> = cards.results.iter().map(|card| card.id.as_str()).collect();
    assert!(
        ids.contains(&older.as_str()) && ids.contains(&newer.as_str()),
        "{ids:?}"
    );
    db.finish().await;
}

async fn handoff_stamp(store: &cairn_store::Store, id: &str) -> (String, String) {
    let row =
        sqlx::query("SELECT updated_at::text AS at, summary FROM memories WHERE memory_id = $1")
            .bind(id)
            .fetch_one(store.pool())
            .await
            .unwrap();
    (row.get("at"), row.get("summary"))
}

async fn session_origin(store: &cairn_store::Store, person: &str, session: &str) -> String {
    let context: serde_json::Value =
        sqlx::query_scalar("SELECT context FROM sessions WHERE person_id = $1 AND session_id = $2")
            .bind(person)
            .bind(session)
            .fetch_one(store.pool())
            .await
            .unwrap();
    context["origin"].as_str().unwrap_or("").to_owned()
}

/// One checkout's captures, with a file name that makes this session's handoff its own.
async fn distill_checkout(
    store: &cairn_store::Store,
    person: &str,
    session: &str,
    file: &str,
    project: &str,
    origin: Option<&str>,
) -> (bool, usize) {
    let take =
        |event: String, kind: &str, content: String, ok: Option<bool>, file: Option<&str>| {
            let mut input = capture(&event, session, kind, &content, ok, Some(project), file);
            input.context.origin = origin.map(str::to_owned);
            input
        };
    store
        .capture(
            person,
            take(
                format!("{session}-c1"),
                "command",
                format!("cargo test\nexit 101: error[E0308]: mismatched types in {file}"),
                Some(false),
                None,
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            person,
            take(
                format!("{session}-e1"),
                "edit",
                format!("Edit {file}\nx"),
                None,
                Some(file),
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            person,
            take(
                format!("{session}-c2"),
                "command",
                "cargo test".to_owned(),
                Some(true),
                None,
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            person,
            take(
                format!("{session}-a1"),
                "assistant",
                format!("Decision: keep {file} in Postgres\nReason: one database is enough here"),
                None,
                None,
            ),
        )
        .await
        .unwrap();
    store.end_session(person, session).await.unwrap();
    let report = store.distill_session(person, session).await.unwrap();
    (report.handoff, report.notes)
}

#[tokio::test]
async fn automated_session_never_overwrites_handoff() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("a").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/one", None)
        .await
        .unwrap();
    let pid = project.project_id;
    distill_checkout(store, &person, "person", "src/billing/money.rs", &pid, None).await;
    let id: String = sqlx::query_scalar(
        "SELECT memory_id FROM memories WHERE owner_id = $1 AND kind = 'handoff'",
    )
    .bind(&person)
    .fetch_one(store.pool())
    .await
    .unwrap();
    let before = handoff_stamp(store, &id).await;

    let (handoff, saved) = distill_checkout(
        store,
        &person,
        "auto",
        "src/billing/tax.rs",
        &pid,
        Some("automation"),
    )
    .await;
    let after = handoff_stamp(store, &id).await;
    let origin = session_origin(store, &person, "auto").await;
    assert!(
        !handoff && saved > 0 && after == before && origin == "automation",
        "handoff_written={handoff} notes={saved} origin={origin} same_row={}",
        after == before
    );
    let candidates: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM memories WHERE kind <> 'handoff' AND rank = 'candidate'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert!(
        candidates >= i64::try_from(saved).unwrap(),
        "notes stay candidates"
    );
    let events = store
        .list_audit(&person, &Default::default())
        .await
        .unwrap();
    let automated = events
        .iter()
        .filter(|event| {
            event.action == "session_distilled"
                && event.metadata["automated"] == serde_json::json!(true)
        })
        .count();
    assert_eq!(automated, 1, "{events:?}");

    let (later_handoff, _) =
        distill_checkout(store, &person, "later", "src/billing/later.rs", &pid, None).await;
    assert!(
        later_handoff,
        "a later normal session still writes the handoff"
    );
    let handoffs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM memories WHERE owner_id = $1 AND kind = 'handoff'",
    )
    .bind(&person)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(handoffs, 2);
    assert_eq!(handoff_stamp(store, &id).await.1, before.1);
    db.finish().await;
}

struct OriginCapture<'a> {
    event: &'a str,
    session: &'a str,
    kind: &'a str,
    content: &'a str,
    file: Option<&'a str>,
    origin: Option<&'a str>,
}

async fn capture_origin(
    store: &cairn_store::Store,
    person: &str,
    project: &str,
    worktree: &str,
    shot: OriginCapture<'_>,
) {
    let mut input = capture(
        shot.event,
        shot.session,
        shot.kind,
        shot.content,
        None,
        Some(project),
        shot.file,
    );
    input.context.worktree = Some(worktree.to_owned());
    input.context.origin = shot.origin.map(str::to_owned);
    store.capture(person, input).await.unwrap();
}

/// Developer then worker, and worker then developer. An earlier capture without
/// `origin` does not beat a later `automation`, and a later capture does not clear it.
async fn worker_then_or_after_developer(
    store: &cairn_store::Store,
    person: &str,
    project: &str,
    worktree: &str,
    worker_first: bool,
) {
    let developer = format!("{worktree}-dev");
    let worker = format!("{worktree}-worker");
    let run_developer = || async {
        capture_origin(
            store,
            person,
            project,
            worktree,
            OriginCapture {
                event: &format!("{developer}-p"),
                session: &developer,
                kind: "prompt",
                content: &format!("Prepare the harbor release notes for {worktree}"),
                file: None,
                origin: None,
            },
        )
        .await;
        capture_origin(
            store,
            person,
            project,
            worktree,
            OriginCapture {
                event: &format!("{developer}-e"),
                session: &developer,
                kind: "edit",
                content: "Edit src/harbor.rs\nx",
                file: Some("src/harbor.rs"),
                origin: None,
            },
        )
        .await;
        capture_origin(
            store,
            person,
            project,
            worktree,
            OriginCapture {
                event: &format!("{developer}-a"),
                session: &developer,
                kind: "assistant",
                content: &format!("Next: publish the harbor notes for {worktree}"),
                file: None,
                origin: None,
            },
        )
        .await;
        store.end_session(person, &developer).await.unwrap();
        store.distill_session(person, &developer).await.unwrap()
    };
    let run_worker = || async {
        // An earlier upload has no mark.
        capture_origin(
            store,
            person,
            project,
            worktree,
            OriginCapture {
                event: &format!("{worker}-p"),
                session: &worker,
                kind: "prompt",
                content: "Rewrite the harbor page tonight",
                file: None,
                origin: None,
            },
        )
        .await;
        capture_origin(
            store,
            person,
            project,
            worktree,
            OriginCapture {
                event: &format!("{worker}-e"),
                session: &worker,
                kind: "edit",
                content: "Edit src/worker.rs\nx",
                file: Some("src/worker.rs"),
                origin: Some("automation"),
            },
        )
        .await;
        capture_origin(
            store,
            person,
            project,
            worktree,
            OriginCapture {
                event: &format!("{worker}-a"),
                session: &worker,
                kind: "assistant",
                content: &format!("Decision: keep the worker harbor note for {worktree}\nReason: the worker still records what it learned\nNext: ship the worker page for {worktree}"),
                file: None,
                origin: None,
            },
        )
        .await;
        assert_eq!(
            session_origin(store, person, &worker).await,
            "automation",
            "{worktree}"
        );
        store.end_session(person, &worker).await.unwrap();
        store.distill_session(person, &worker).await.unwrap()
    };
    if worker_first {
        let worker_report = run_worker().await;
        assert!(
            !worker_report.handoff && worker_report.notes > 0,
            "{worktree}: {worker_report:?}"
        );
        let early: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM memories WHERE kind = 'handoff' AND repo_worktree = $1",
        )
        .bind(worktree)
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(early, 0, "{worktree}");
        let developer_report = run_developer().await;
        assert!(developer_report.handoff, "{worktree}");
    } else {
        let developer_report = run_developer().await;
        assert!(developer_report.handoff, "{worktree}");
        let worker_report = run_worker().await;
        assert!(
            !worker_report.handoff && worker_report.notes > 0,
            "{worktree}: {worker_report:?}"
        );
    }
    let notes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM memories WHERE kind = 'decision' AND title = $2 AND repo_worktree = $1",
    )
    .bind(worktree)
    .bind(format!("keep the worker harbor note for {worktree}"))
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(notes, 1, "{worktree}");
    let work = WorkContext {
        project_id: Some(project.to_owned()),
        repository: Some("github.com/acme/one".into()),
        branch: Some("feat".into()),
        worktree: Some(worktree.to_owned()),
        ..WorkContext::default()
    };
    let found = last_handoffs(store, person, &work).await;
    let summary = &found.results[0].summary;
    assert!(
        summary.contains(&format!("publish the harbor notes for {worktree}")),
        "{worktree}: {found:?}"
    );
    assert!(
        !summary.contains(&format!("ship the worker page for {worktree}")),
        "{worktree}: {found:?}"
    );
}

/// What an agent gets from `memory_search` with `kind: "handoff"`.
async fn last_handoffs(
    store: &cairn_store::Store,
    person: &str,
    work: &WorkContext,
) -> cairn_core::retrieve::pack::Cards {
    let filter = cairn_core::retrieve::filter::Filter {
        kind: Some(Kind::Handoff),
        context: Some(work.clone()),
        ..Default::default()
    };
    store
        .search(person, "last handoff", None, 5, 4_000, &filter)
        .await
        .unwrap()
}

#[tokio::test]
async fn worker_origin_sticks_and_either_end_order_keeps_the_developer_handoff() {
    // A marked worker in the same checkout does not replace the developer's handoff, in either end order.
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("a").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/one", None)
        .await
        .unwrap();
    let pid = project.project_id;
    worker_then_or_after_developer(store, &person, &pid, "wt-dev-first", false).await;
    worker_then_or_after_developer(store, &person, &pid, "wt-worker-first", true).await;
    db.finish().await;
}

#[derive(Debug, PartialEq)]
struct HandoffRow {
    at: String,
    summary: String,
    fields: serde_json::Value,
}

async fn handoff_row(store: &cairn_store::Store, id: &str) -> HandoffRow {
    let row = sqlx::query(
        "SELECT updated_at::text AS at, summary, fields FROM memories WHERE memory_id = $1",
    )
    .bind(id)
    .fetch_one(store.pool())
    .await
    .unwrap();
    HandoffRow {
        at: row.get("at"),
        summary: row.get("summary"),
        fields: row.get("fields"),
    }
}

/// A rich handoff stays when a later chat in the same checkout has no files and no open
/// items. A later session that edits a file still replaces it.
#[tokio::test]
async fn chat_session_keeps_richer_handoff() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("a").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/one", None)
        .await
        .unwrap();
    let pid = project.project_id;
    for (event, file) in [("a-e1", "src/a.rs"), ("a-e2", "src/b.rs")] {
        store
            .capture(
                &person,
                capture(
                    event,
                    "rich",
                    "edit",
                    &format!("Edit {file}\nx"),
                    None,
                    Some(&pid),
                    Some(file),
                ),
            )
            .await
            .unwrap();
    }
    store
        .capture(
            &person,
            capture(
                "a-p1",
                "rich",
                "prompt",
                "TODO: fix flaky test",
                None,
                Some(&pid),
                None,
            ),
        )
        .await
        .unwrap();
    store.end_session(&person, "rich").await.unwrap();
    let written = store.distill_session(&person, "rich").await.unwrap();
    assert!(written.handoff, "the rich session writes the handoff");
    let id: String = sqlx::query_scalar(
        "SELECT memory_id FROM memories WHERE owner_id = $1 AND kind = 'handoff'",
    )
    .bind(&person)
    .fetch_one(store.pool())
    .await
    .unwrap();
    let before = handoff_row(store, &id).await;
    assert_eq!(before.fields["files"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        before.fields["open_questions"].as_array().map(Vec::len),
        Some(1)
    );

    store
        .capture(
            &person,
            capture(
                "b-p1",
                "chat",
                "prompt",
                "we should maybe adjust the roadmap, need to think\nnext: revisit later",
                None,
                Some(&pid),
                None,
            ),
        )
        .await
        .unwrap();
    store.end_session(&person, "chat").await.unwrap();
    let chat = store.distill_session(&person, "chat").await.unwrap();
    let after = handoff_row(store, &id).await;
    let kept_audit = store
        .list_audit(&person, &Default::default())
        .await
        .unwrap()
        .into_iter()
        .any(|event| {
            event.action == "session_distilled"
                && event.metadata["handoff_kept"] == serde_json::json!(true)
        });
    assert!(
        chat.handoff_kept
            && chat.handoff
            && after.summary == before.summary
            && after.fields == before.fields
            && kept_audit,
        "kept={} wrote={} audit={}",
        chat.handoff_kept,
        chat.handoff,
        kept_audit
    );

    store
        .capture(
            &person,
            capture(
                "c-e1",
                "edits",
                "edit",
                "Edit src/c.rs\nx",
                None,
                Some(&pid),
                Some("src/c.rs"),
            ),
        )
        .await
        .unwrap();
    store.end_session(&person, "edits").await.unwrap();
    let edited = store.distill_session(&person, "edits").await.unwrap();
    assert!(
        edited.handoff && !edited.handoff_kept,
        "an edit session replaces the handoff"
    );
    let replaced: serde_json::Value = sqlx::query_scalar(
        "SELECT fields FROM memories WHERE owner_id = $1 AND kind = 'handoff' AND status = 'active'",
    )
    .bind(&person)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert!(
        replaced["files"]
            .as_array()
            .is_some_and(|files| files.iter().any(|file| file == "src/c.rs")),
        "replaced files: {replaced}"
    );
    db.finish().await;
}

#[tokio::test]
async fn ended_session_writes_handoff_and_no_session_note() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("a").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/one", None)
        .await
        .unwrap();
    let session = "ended";
    store
        .capture(
            &person,
            capture(
                "e1",
                session,
                "edit",
                "Edit src/lib.rs\nx",
                None,
                Some(&project.project_id),
                Some("src/lib.rs"),
            ),
        )
        .await
        .unwrap();
    store.end_session(&person, session).await.unwrap();
    let report = store.distill_session(&person, session).await.unwrap();
    assert!(report.handoff, "an ended session still writes its handoff");
    let memories = store
        .list(&person, &ListFilter::default())
        .await
        .unwrap()
        .memories;
    assert!(
        memories.iter().any(|memory| memory.kind == Kind::Handoff),
        "handoff row: {memories:?}"
    );
    let session_notes: Vec<_> = memories
        .iter()
        .filter(|memory| memory.kind == Kind::Note && memory.title.starts_with("Session "))
        .map(|memory| memory.title.clone())
        .collect();
    assert!(session_notes.is_empty(), "{session_notes:?}");
    let digest_written: Option<bool> = sqlx::query_scalar(
        "SELECT digest_written FROM sessions WHERE person_id = $1 AND session_id = $2",
    )
    .bind(&person)
    .bind(session)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(digest_written, Some(false));
    db.finish().await;
}

#[tokio::test]
async fn repeated_distillation_creates_no_session_digest() {
    use cairn_core::memory::Kind;
    use cairn_store::memory::ListFilter;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("a").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/one", None)
        .await
        .unwrap();
    let pid = project.project_id;
    let session = "digest";
    let fail = "cargo test\nexit 101: error[E0308]: mismatched types in src/ui/LedControls.tsx";
    store
        .capture(
            &person,
            capture(
                "d-p1",
                session,
                "prompt",
                "zephyr-quilt: do not copy this prompt into the digest",
                None,
                Some(&pid),
                None,
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            &person,
            capture(
                "d-c1",
                session,
                "command",
                fail,
                Some(false),
                Some(&pid),
                None,
            ),
        )
        .await
        .unwrap();
    for (event, file) in [
        ("d-e1", "src/ui/LedControls.tsx"),
        ("d-e2", "src/panel/removed.tsx"),
    ] {
        store
            .capture(
                &person,
                capture(
                    event,
                    session,
                    "edit",
                    &format!("Edit {file}\nx"),
                    None,
                    Some(&pid),
                    Some(file),
                ),
            )
            .await
            .unwrap();
    }
    store
        .capture(
            &person,
            capture(
                "d-c2",
                session,
                "command",
                "cargo test",
                Some(true),
                Some(&pid),
                None,
            ),
        )
        .await
        .unwrap();
    store.end_session(&person, session).await.unwrap();
    store.distill_session(&person, session).await.unwrap();
    let notes: Vec<_> = store
        .list(&person, &ListFilter::default())
        .await
        .unwrap()
        .memories
        .into_iter()
        .filter(|memory| memory.kind == Kind::Note)
        .collect();
    assert!(
        notes.iter().all(|note| !note.title.starts_with("Session ")),
        "{notes:?}"
    );
    store.distill_session(&person, session).await.unwrap();
    let again = store
        .list(
            &person,
            &ListFilter {
                kind: Some(Kind::Note),
                ..ListFilter::default()
            },
        )
        .await
        .unwrap()
        .memories;
    assert!(
        again.iter().all(|note| !note.title.starts_with("Session ")),
        "{again:?}"
    );
    db.finish().await;
}

#[tokio::test]
async fn handoffs_form_a_chain_and_brief_shows_latest() {
    use cairn_core::retrieve::filter::Filter;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("a").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/one", None)
        .await
        .unwrap();
    let pid = project.project_id;
    let session = |name: &str, event: &str, kind: &str, content: &str, file: Option<&str>| {
        store.capture(
            &person,
            capture(event, name, kind, content, None, Some(&pid), file),
        )
    };
    session(
        "c1",
        "c1-e",
        "edit",
        "Edit src/chain-one.rs\nx",
        Some("src/chain-one.rs"),
    )
    .await
    .unwrap();
    session("c1", "c1-p", "prompt", "TODO: first open item", None)
        .await
        .unwrap();
    store.end_session(&person, "c1").await.unwrap();
    store.distill_session(&person, "c1").await.unwrap();
    session(
        "c2",
        "c2-e",
        "edit",
        "Edit src/chain-two.rs\nx",
        Some("src/chain-two.rs"),
    )
    .await
    .unwrap();
    store.end_session(&person, "c2").await.unwrap();
    store.distill_session(&person, "c2").await.unwrap();
    session("c3", "c3-p", "prompt", "next: thin handoff later", None)
        .await
        .unwrap();
    store.end_session(&person, "c3").await.unwrap();
    let third = store.distill_session(&person, "c3").await.unwrap();
    assert!(third.handoff && third.handoff_kept);
    let rows: Vec<(String, String, serde_json::Value)> = sqlx::query_as(
        "SELECT memory_id, status, fields FROM memories
          WHERE owner_id = $1 AND kind = 'handoff' ORDER BY created_at, memory_id",
    )
    .bind(&person)
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert_eq!(rows[0].1, "superseded");
    assert_eq!(rows[1].1, "superseded");
    assert_eq!(rows[2].1, "active");
    let links: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT source_id, target_id, origin FROM links
          WHERE relation = 'supersedes' ORDER BY created_at",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(
        links,
        vec![
            (rows[1].0.clone(), rows[0].0.clone(), "system".to_owned()),
            (rows[2].0.clone(), rows[1].0.clone(), "system".to_owned()),
        ]
    );
    let auto: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM links WHERE relation = 'supersedes' AND origin = 'auto'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(
        auto, 0,
        "proof_count counts origin=auto and must skip the chain"
    );
    let work = WorkContext {
        project_id: Some(pid),
        repository: Some("github.com/acme/one".into()),
        branch: Some("feat".into()),
        worktree: Some("wt-1".into()),
        ..WorkContext::default()
    };
    let brief = store
        .brief(&person, &work, None, BriefBudget::Extended)
        .await
        .unwrap()
        .text;
    assert!(
        !brief.contains(&rows[1].0) && !brief.contains(&rows[2].0),
        "a session start lists no handoff: {brief}"
    );
    let cards = store
        .search(
            &person,
            "Handoff feat",
            None,
            5,
            1200,
            &Filter {
                kind: Some(cairn_core::memory::Kind::Handoff),
                ..Filter::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(cards.results.len(), 1, "{cards:?}");
    assert_eq!(cards.results[0].id, rows[1].0);
    db.finish().await;
}

#[tokio::test]
async fn system_redistill_does_not_confirm_candidate_or_increment_proof_count() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("p").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/one", None)
        .await
        .unwrap();
    let pid = project.project_id;
    let session = "s-gotcha";
    store
        .capture(
            &person,
            capture(
                "g1",
                session,
                "prompt",
                "Gotcha: lock timeouts under load\nFix: retry\nReason: one database",
                None,
                Some(&pid),
                None,
            ),
        )
        .await
        .unwrap();

    // Distill 3 times
    store.distill_session(&person, session).await.unwrap();
    store.distill_session(&person, session).await.unwrap();
    store.distill_session(&person, session).await.unwrap();

    let memories = store
        .list(&person, &ListFilter::default())
        .await
        .unwrap()
        .memories;
    let gotcha = memories
        .iter()
        .find(|m| m.kind == Kind::Gotcha)
        .expect("gotcha memory exists");

    assert_eq!(column_rank(store, &gotcha.id).await, "candidate");
    assert_eq!(gotcha.proof_count, 1, "proof_count stays 1");

    let work = WorkContext {
        project_id: Some(pid),
        repository: Some("github.com/acme/one".into()),
        branch: Some("feat".into()),
        worktree: Some("wt-1".into()),
        ..WorkContext::default()
    };
    let brief = store
        .brief(&person, &work, None, BriefBudget::Extended)
        .await
        .unwrap()
        .text;
    assert!(
        !brief.contains(&gotcha.id),
        "candidate gotcha must not be in the team brief: {brief}"
    );
    db.finish().await;
}

#[tokio::test]
async fn checkpoints_defer_handoff_until_end_or_idle_and_never_write_digest() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("p").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/one", None)
        .await
        .unwrap();
    let pid = project.project_id;

    // Part 1: 3 checkpoints then end -> exactly 1 handoff and no session digest
    let s1 = "s1";
    for i in 1..=3 {
        store
            .capture(
                &person,
                capture(
                    &format!("c{i}-e"),
                    s1,
                    "edit",
                    &format!("Edit src/file{i}.rs\nx"),
                    None,
                    Some(&pid),
                    Some(&format!("src/file{i}.rs")),
                ),
            )
            .await
            .unwrap();
        store
            .capture(
                &person,
                capture(
                    &format!("c{i}-p"),
                    s1,
                    "prompt",
                    &format!("Decision: decision {i}\nReason: reason {i}\nTODO: todo {i}"),
                    None,
                    Some(&pid),
                    None,
                ),
            )
            .await
            .unwrap();
        assert!(store.checkpoint_session(&person, s1).await.unwrap());
        let rep = store.distill_session(&person, s1).await.unwrap();
        assert!(!rep.handoff, "checkpoint must not write handoff");
    }

    let mid_memories = store
        .list(&person, &ListFilter::default())
        .await
        .unwrap()
        .memories;
    let mid_handoffs = mid_memories
        .iter()
        .filter(|m| m.kind == Kind::Handoff)
        .count();
    let mid_digests = mid_memories
        .iter()
        .filter(|m| m.kind == Kind::Note && m.title.starts_with("Session "))
        .count();
    assert_eq!(mid_handoffs, 0, "0 handoffs during checkpoints");
    assert_eq!(mid_digests, 0, "0 digests during checkpoints");

    // First end_session queues the final distill
    assert!(
        store.end_session(&person, s1).await.unwrap(),
        "first end queues"
    );
    let end_rep = store.distill_session(&person, s1).await.unwrap();
    assert!(end_rep.handoff, "end distill writes handoff");

    // Repeat end_session on already-ended session queues nothing
    assert!(
        !store.end_session(&person, s1).await.unwrap(),
        "repeat end queues nothing"
    );

    let post_memories = store
        .list(&person, &ListFilter::default())
        .await
        .unwrap()
        .memories;
    let post_handoffs = post_memories
        .iter()
        .filter(|m| m.kind == Kind::Handoff)
        .count();
    let post_digests = post_memories
        .iter()
        .filter(|m| m.kind == Kind::Note && m.title.starts_with("Session "))
        .count();
    assert_eq!(post_handoffs, 1, "exactly 1 handoff after end");
    assert_eq!(post_digests, 0, "no session digest after end");

    // Part 2: checkpoints then idle -> 1 handoff via sweep
    let s2 = "s2";
    store
        .capture(
            &person,
            capture(
                "s2-e",
                s2,
                "edit",
                "Edit src/foo.rs\nx",
                None,
                Some(&pid),
                Some("src/foo.rs"),
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            &person,
            capture(
                "s2-p",
                s2,
                "prompt",
                "next: check this",
                None,
                Some(&pid),
                None,
            ),
        )
        .await
        .unwrap();
    assert!(store.checkpoint_session(&person, s2).await.unwrap());
    store.distill_session(&person, s2).await.unwrap();

    // Age observations past idle window (make them 1 hour old, well within 48h)
    sqlx::query(
        "UPDATE observations SET captured_at = now() - interval '1 hour' WHERE session_id = $1",
    )
    .bind(s2)
    .execute(store.pool())
    .await
    .unwrap();

    let sweep_rep = store.sweep().await.unwrap();
    assert_eq!(sweep_rep.sessions_closed, 1, "sweep closed idle session s2");
    let sweep_distill = store.distill_session(&person, s2).await.unwrap();
    assert!(sweep_distill.handoff, "sweep distill writes handoff");

    // Part 3: session idle for more than 48h is NOT picked by sweep (upgrade guard)
    let s3 = "s3";
    store
        .capture(
            &person,
            capture(
                "s3-e",
                s3,
                "edit",
                "Edit src/bar.rs\nx",
                None,
                Some(&pid),
                Some("src/bar.rs"),
            ),
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE observations SET captured_at = now() - interval '50 hours' WHERE session_id = $1",
    )
    .bind(s3)
    .execute(store.pool())
    .await
    .unwrap();
    let old_sweep = store.sweep().await.unwrap();
    assert_eq!(
        old_sweep.sessions_closed, 0,
        "session older than 48h not closed by sweep"
    );

    db.finish().await;
}

#[tokio::test]
async fn thin_handoff_repeat_does_not_supersede_rich_handoff() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("p").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/one", None)
        .await
        .unwrap();
    let pid = project.project_id;

    // 1. Thin H1: prompt with "TODO: one item", no edits.
    let s1 = "s1";
    store
        .capture(
            &person,
            capture(
                "h1-p",
                s1,
                "prompt",
                "TODO: one item",
                None,
                Some(&pid),
                None,
            ),
        )
        .await
        .unwrap();
    store.end_session(&person, s1).await.unwrap();
    let rep1 = store.distill_session(&person, s1).await.unwrap();
    assert!(rep1.handoff);

    let h1_id = store
        .list(&person, &ListFilter::default())
        .await
        .unwrap()
        .memories
        .into_iter()
        .find(|m| m.kind == Kind::Handoff)
        .unwrap()
        .id;

    // 2. Rich H2: edit file + prompt
    let s2 = "s2";
    store
        .capture(
            &person,
            capture(
                "h2-e",
                s2,
                "edit",
                "Edit src/rich.rs\nx",
                None,
                Some(&pid),
                Some("src/rich.rs"),
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            &person,
            capture(
                "h2-p",
                s2,
                "prompt",
                "TODO: next rich item",
                None,
                Some(&pid),
                None,
            ),
        )
        .await
        .unwrap();
    store.end_session(&person, s2).await.unwrap();
    let rep2 = store.distill_session(&person, s2).await.unwrap();
    assert!(rep2.handoff);

    let memories_after_h2 = store
        .list(&person, &ListFilter::default())
        .await
        .unwrap()
        .memories;
    let h2 = memories_after_h2
        .iter()
        .find(|m| m.kind == Kind::Handoff && m.id != h1_id)
        .unwrap();
    let h2_id = h2.id.clone();
    assert_eq!(h2.status, cairn_core::memory::Status::Active);

    // 3. Thin repeat same day: identical prompt content as H1, dedupes onto H1
    let s3 = "s3";
    store
        .capture(
            &person,
            capture(
                "h3-p",
                s3,
                "prompt",
                "TODO: one item",
                None,
                Some(&pid),
                None,
            ),
        )
        .await
        .unwrap();
    store.end_session(&person, s3).await.unwrap();
    let rep3 = store.distill_session(&person, s3).await.unwrap();
    // Since it deduped onto H1, report.handoff should be false
    assert!(!rep3.handoff, "deduped handoff is not written as new");
    let outcome: String = sqlx::query_scalar(
        "SELECT handoff_outcome FROM sessions WHERE person_id = $1 AND session_id = $2",
    )
    .bind(&person)
    .bind(s3)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(outcome, "kept");
    let status: String = sqlx::query_scalar("SELECT status FROM memories WHERE memory_id = $1")
        .bind(&h1_id)
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(status, "superseded");

    // H2 must STILL be active, NOT superseded by H1!
    let h2_after = store.get(&person, &h2_id).await.unwrap();
    assert_eq!(
        h2_after.status,
        cairn_core::memory::Status::Active,
        "H2 must stay active and not be superseded by deduplicated H1"
    );

    // Check links: no link where H1 supersedes H2
    let all_links = links(&db).await;
    assert!(
        !all_links
            .iter()
            .any(|(src, tgt, rel, _)| src == &h1_id && tgt == &h2_id && rel == "supersedes"),
        "H1 must not supersede H2 in links: {all_links:?}"
    );

    db.finish().await;
}

/// A prompt-only session closed by the hook (`end_session`) distills to what the idle sweep
/// would have made of it: the hook only makes the close timely.
#[tokio::test]
async fn prompt_only_close_distills_like_the_idle_sweep() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("p").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/prompt-only", None)
        .await
        .unwrap();
    let pid = project.project_id;
    for session in ["ended", "swept"] {
        let prompt = capture(
            &format!("e-{session}"),
            session,
            "prompt",
            "hello can you help me explore this repository?",
            None,
            Some(&pid),
            None,
        );
        store.capture(&person, prompt).await.unwrap();
    }
    store.end_session(&person, "ended").await.unwrap();
    sqlx::query("UPDATE observations SET captured_at = now() - interval '2 hours' WHERE session_id = 'swept'")
        .execute(store.pool())
        .await
        .unwrap();
    assert_eq!(store.sweep().await.unwrap().sessions_closed, 1);
    let count = "SELECT count(*) FROM memories";
    let before: i64 = sqlx::query_scalar(count)
        .fetch_one(store.pool())
        .await
        .unwrap();
    let mut outcomes = Vec::new();
    for session in ["ended", "swept"] {
        store.distill_session(&person, session).await.unwrap();
        let row: String = sqlx::query_scalar(
            "SELECT json_build_object('ended', ended_at IS NOT NULL, 'notes', notes_written, 'digest', digest_written,
                    'handoff', handoff_outcome, 'why_none', why_none, 'files', files_changed)::text
               FROM sessions WHERE person_id = $1 AND session_id = $2",
        )
        .bind(&person)
        .bind(session)
        .fetch_one(store.pool())
        .await
        .unwrap();
        outcomes.push(row);
    }
    assert!(
        outcomes[0].contains(r#""ended" : true"#),
        "the close ended the session: {outcomes:?}"
    );
    assert_eq!(outcomes[0], outcomes[1]);
    assert!(
        outcomes[0].contains(r#""notes" : 0"#),
        "no notes: {outcomes:?}"
    );
    let after: i64 = sqlx::query_scalar(count)
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(after, before, "no new memories");
    db.finish().await;
}

#[tokio::test]
async fn distill_records_session_outcome() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("p").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/outcome", None)
        .await
        .unwrap();
    let pid = project.project_id;

    // 1. Chat only session: no edits, only chat
    let s1 = "s1";
    store
        .capture(
            &person,
            capture(
                "e1",
                s1,
                "prompt",
                "hello can you help me explore this repository?",
                None,
                Some(&pid),
                None,
            ),
        )
        .await
        .unwrap();
    store.end_session(&person, s1).await.unwrap();
    let rep1 = store.distill_session(&person, s1).await.unwrap();
    assert_eq!(rep1.notes, 0);

    let row1 = sqlx::query(
        "SELECT notes_written, why_none, files_changed, digest_written, handoff_outcome, distilled_at IS NOT NULL as is_distilled
           FROM sessions WHERE person_id = $1 AND session_id = $2",
    )
    .bind(&person)
    .bind(s1)
    .fetch_one(store.pool())
    .await
    .unwrap();

    let notes_written: i32 = row1.try_get("notes_written").unwrap();
    let why_none: Vec<String> = row1.try_get("why_none").unwrap();
    let files_changed: i32 = row1.try_get("files_changed").unwrap();
    let is_distilled: bool = row1.try_get("is_distilled").unwrap();
    assert!(is_distilled);
    assert_eq!(notes_written, 0);
    assert!(why_none.iter().any(|c| c == "no_edits"));
    assert_eq!(files_changed, 0);

    // 2. Session with edits and passing cargo test
    let s2 = "s2";
    store
        .capture(
            &person,
            capture(
                "e2-edit",
                s2,
                "edit",
                "edited src/lib.rs",
                None,
                Some(&pid),
                Some("src/lib.rs"),
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            &person,
            capture(
                "e2-cmd",
                s2,
                "command",
                "cargo test",
                Some(true),
                Some(&pid),
                None,
            ),
        )
        .await
        .unwrap();
    let checkpoint = store.distill_session(&person, s2).await.unwrap();
    assert!(checkpoint.notes >= 1);
    let open: (i32, Option<bool>, Option<String>) = sqlx::query_as(
        "SELECT notes_written, digest_written, handoff_outcome FROM sessions WHERE person_id = $1 AND session_id = $2",
    )
    .bind(&person)
    .bind(s2)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(open, (checkpoint.notes as i32, None, None));
    store.end_session(&person, s2).await.unwrap();
    store.distill_session(&person, s2).await.unwrap();

    let row2 = sqlx::query(
        "SELECT notes_written, why_none, files_changed, digest_written
           FROM sessions WHERE person_id = $1 AND session_id = $2",
    )
    .bind(&person)
    .bind(s2)
    .fetch_one(store.pool())
    .await
    .unwrap();

    let notes2: i32 = row2.try_get("notes_written").unwrap();
    let files2: i32 = row2.try_get("files_changed").unwrap();
    let digest2: bool = row2.try_get("digest_written").unwrap();
    assert_eq!(notes2, checkpoint.notes as i32);
    assert!(files2 >= 1);
    assert!(!digest2);

    let mut automated = capture(
        "auto-e",
        "auto-empty",
        "prompt",
        "hello",
        None,
        Some(&pid),
        None,
    );
    automated.context.origin = Some("automation".into());
    store.capture(&person, automated).await.unwrap();
    store.end_session(&person, "auto-empty").await.unwrap();
    store.distill_session(&person, "auto-empty").await.unwrap();
    let outcome: String = sqlx::query_scalar(
        "SELECT handoff_outcome FROM sessions WHERE person_id = $1 AND session_id = 'auto-empty'",
    )
    .bind(&person)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(outcome, "skipped");

    db.finish().await;
}

#[tokio::test]
async fn distill_records_all_forgotten_notes() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("p").await;
    for session in ["first-note", "second-note"] {
        store
            .capture(
                &person,
                capture(
                    session,
                    session,
                    "assistant",
                    "Decision: keep the queue in Postgres\nReason: one database is enough here",
                    None,
                    None,
                    None,
                ),
            )
            .await
            .unwrap();
        let report = store.distill_session(&person, session).await.unwrap();
        if session == "first-note" {
            assert_eq!(report.notes, 1);
            let id: String = sqlx::query_scalar(
                "SELECT memory_id FROM memories WHERE owner_id = $1 AND kind = 'decision'",
            )
            .bind(&person)
            .fetch_one(store.pool())
            .await
            .unwrap();
            store.forget(&person, &id).await.unwrap();
        } else {
            assert_eq!(report.notes, 0);
            let reasons: Option<Vec<String>> = sqlx::query_scalar(
                "SELECT why_none FROM sessions WHERE person_id = $1 AND session_id = $2",
            )
            .bind(&person)
            .bind(session)
            .fetch_one(store.pool())
            .await
            .unwrap();
            assert_eq!(reasons, Some(vec!["all_forgotten".to_owned()]));
        }
    }
    db.finish().await;
}

#[tokio::test]
async fn forgotten_matching_handoff_records_none() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("p").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/outcome", None)
        .await
        .unwrap();
    for session in ["first", "second"] {
        store
            .capture(
                &person,
                capture(
                    session,
                    session,
                    "prompt",
                    "TODO: one item",
                    None,
                    Some(&project.project_id),
                    None,
                ),
            )
            .await
            .unwrap();
        store.end_session(&person, session).await.unwrap();
        let report = store.distill_session(&person, session).await.unwrap();
        if session == "first" {
            assert!(report.handoff);
            let id: String = sqlx::query_scalar(
                "SELECT memory_id FROM memories WHERE owner_id = $1 AND kind = 'handoff'",
            )
            .bind(&person)
            .fetch_one(store.pool())
            .await
            .unwrap();
            store.forget(&person, &id).await.unwrap();
        } else {
            assert!(!report.handoff);
        }
    }
    let outcome: String = sqlx::query_scalar(
        "SELECT handoff_outcome FROM sessions WHERE person_id = $1 AND session_id = 'second'",
    )
    .bind(&person)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(outcome, "none");
    let statuses: Vec<String> =
        sqlx::query_scalar("SELECT status FROM memories WHERE owner_id = $1 AND kind = 'handoff'")
            .bind(&person)
            .fetch_all(store.pool())
            .await
            .unwrap();
    assert_eq!(statuses, ["forgotten"]);
    db.finish().await;
}

/// Same owner, scope, project and kind at cosine 0.92 used to supersede. Save-time merge owns
/// that cohort, so consolidate only adds `relates`.
#[tokio::test]
async fn same_cohort_pair_at_92_relates_and_does_not_supersede() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("a").await;
    let older = store
        .save(
            &person,
            rule("Queue claims use leases"),
            &WorkContext::default(),
        )
        .await
        .unwrap()
        .id;
    let newer = store
        .save(
            &person,
            rule("Queue claims still use leases"),
            &WorkContext::default(),
        )
        .await
        .unwrap()
        .id;
    store
        .upsert_embedding(
            &older,
            &current_embedding_hash(store, &older).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    store
        .upsert_embedding(
            &newer,
            &current_embedding_hash(store, &newer).await,
            &tilted(0.92, 1),
        )
        .await
        .unwrap();
    let out = store.consolidate_memory(&newer).await.unwrap();
    assert!(out.superseded.is_empty(), "{out:?}");
    assert_eq!(out.related, vec![older.clone()]);
    assert_eq!(
        store.get(&person, &older).await.unwrap().status,
        cairn_core::memory::Status::Active
    );
    assert_eq!(
        store.get(&person, &newer).await.unwrap().status,
        cairn_core::memory::Status::Active
    );
    db.finish().await;
}

/// A worker's distilled note is held. The developer's own candidate stays searchable.
#[tokio::test]
async fn held_worker_note_stays_out_until_an_agent_saves_it() {
    use cairn_core::memory::Status;
    use cairn_core::retrieve::brief::BriefBudget;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("held").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/held", None)
        .await
        .unwrap();
    let pid = project.project_id;
    let work = WorkContext {
        project_id: Some(pid.clone()),
        repository: Some("github.com/acme/held".into()),
        branch: Some("feat".into()),
        worktree: Some("wt-1".into()),
        ..WorkContext::default()
    };
    // A worker session's candidate is absent from search, the brief and recall.
    distill_phrase(
        store,
        &person,
        "worker",
        "keep the quartzlatch shut tight",
        &pid,
        Some("automation"),
    )
    .await;
    // The developer's own candidate is still there.
    distill_phrase(
        store,
        &person,
        "developer",
        "keep the amberlatch shut tight",
        &pid,
        None,
    )
    .await;
    let held_id = decision_id(store, &person, "keep the quartzlatch shut tight").await;
    let own_id = decision_id(store, &person, "keep the amberlatch shut tight").await;
    let held = store.get(&person, &held_id).await.unwrap();
    // memory_get shows the held state.
    assert_eq!(held.status, Status::Held);
    assert!(held.trust().1.contains("held"), "{}", held.trust().1);
    assert_eq!(
        store.get(&person, &own_id).await.unwrap().status,
        Status::Active
    );
    assert!(
        !search_ids(store, &person, "quartzlatch")
            .await
            .contains(&held_id),
        "a held note is not in search"
    );
    assert!(
        search_ids(store, &person, "amberlatch")
            .await
            .contains(&own_id),
        "the developer's candidate stays in search"
    );
    let brief = store
        .brief(&person, &work, Some("next"), BriefBudget::Extended)
        .await
        .unwrap();
    assert!(!brief.text.contains("quartzlatch"), "{}", brief.text);
    let (recall, _) = store
        .prompt_recall(&person, "next", work.clone(), "quartzlatch", None)
        .await
        .unwrap();
    assert!(!recall.contains("quartzlatch"), "{recall}");
    let topic = store
        .topic(&person, "src/held/quartzlatch.rs", &work, Some("next"))
        .await
        .unwrap();
    assert!(
        topic.notes.iter().all(|note| note.id != held_id),
        "file topics skip the held note: {topic:?}"
    );
    assert!(!topic.card.unwrap_or_default().contains(&held_id));
    // An exact duplicate save promotes the held row, keeps the same id, and then it appears in search.
    let saved = store
        .save(
            &person,
            save_input(serde_json::json!({
                "kind": "decision",
                "title": held.title,
                "summary": held.summary,
                "reason": held.reason,
                "scope": "project",
            })),
            &work,
        )
        .await
        .unwrap();
    assert!(saved.deduplicated && saved.id == held_id, "{saved:?}");
    assert_eq!(
        store.get(&person, &held_id).await.unwrap().status,
        Status::Active
    );
    assert!(
        search_ids(store, &person, "quartzlatch")
            .await
            .contains(&held_id)
    );
    // Forget on a held row hides it and does not delete it.
    distill_phrase(
        store,
        &person,
        "worker-forget",
        "keep the forgottenlatch shut tight",
        &pid,
        Some("automation"),
    )
    .await;
    let forget_id = decision_id(store, &person, "keep the forgottenlatch shut tight").await;
    assert_eq!(
        store.get(&person, &forget_id).await.unwrap().status,
        Status::Held
    );
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM memories WHERE memory_id = $1")
        .bind(&forget_id)
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert!(store.forget(&person, &forget_id).await.unwrap());
    assert!(store.get(&person, &forget_id).await.is_err());
    let after: (i64, String) = sqlx::query_as(
        "SELECT count(*)::bigint, status FROM memories WHERE memory_id = $1 GROUP BY status",
    )
    .bind(&forget_id)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!((before, after), (1, (1, "forgotten".into())));
    db.finish().await;
}

/// Two overlapping sessions mean a pointer. Sequential sessions, and one session's own
/// checkpoints, do not.
#[tokio::test]
async fn a_handoff_points_at_another_sessions_overlapping_handoff() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("pointer").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/pointer", None)
        .await
        .unwrap();
    let pid = project.project_id.clone();
    let work = WorkContext {
        project_id: Some(pid.clone()),
        repository: Some("github.com/acme/one".into()),
        branch: Some("feat".into()),
        worktree: Some("wt-1".into()),
        ..WorkContext::default()
    };

    // Overlapping: B starts before A writes its handoff.
    handoff_prompt(
        store,
        &person,
        "over-a",
        "Prepare the quartz harbor notes",
        &pid,
    )
    .await;
    handoff_prompt(
        store,
        &person,
        "over-b",
        "Prepare the amber harbor notes",
        &pid,
    )
    .await;
    handoff_finish(store, &person, "over-a", "publish the quartz notes", &pid).await;
    handoff_finish(store, &person, "over-b", "publish the amber notes", &pid).await;
    let active = active_handoff(store, &person).await;
    let pointer = handoff_fields(&active);
    let older = store
        .get(&person, &pointer.replaced_handoff.id)
        .await
        .unwrap();
    assert!(
        older.summary.contains("quartz"),
        "the pointer opens the other handoff: {}",
        older.summary
    );
    assert!(
        active
            .detail
            .contains("Another session also left a handoff")
    );
    let found = last_handoffs(store, &person, &work).await;
    assert_eq!(found.results[0].id, active.id, "{found:?}");

    // Sequential: the replaced handoff is older than this session.
    handoff_prompt(
        store,
        &person,
        "seq-a",
        "Prepare the first harbor notes",
        &pid,
    )
    .await;
    handoff_finish(store, &person, "seq-a", "publish the first notes", &pid).await;
    handoff_prompt(
        store,
        &person,
        "seq-b",
        "Prepare the second harbor notes",
        &pid,
    )
    .await;
    handoff_finish(store, &person, "seq-b", "publish the second notes", &pid).await;
    let sequential = handoff_fields(&active_handoff(store, &person).await);
    assert!(
        sequential.replaced_handoff.id.is_empty(),
        "sequential sessions store no pointer: {}",
        sequential.replaced_handoff.id
    );

    // A session's own repeated checkpoints mean no pointer.
    let solo = db.person("solo").await;
    let (solo_project, _) = store
        .init_project(&solo, "github.com/acme/solo-pointer", None)
        .await
        .unwrap();
    let solo_pid = solo_project.project_id;
    handoff_prompt(
        store,
        &solo,
        "solo",
        "Prepare the solo harbor notes",
        &solo_pid,
    )
    .await;
    assert!(store.checkpoint_session(&solo, "solo").await.unwrap());
    handoff_finish(store, &solo, "solo", "publish the solo notes", &solo_pid).await;
    assert!(
        handoff_fields(&active_handoff(store, &solo).await)
            .replaced_handoff
            .id
            .is_empty(),
        "the first checkpoint handoff has no pointer"
    );
    let later = capture(
        "solo-later",
        "solo",
        "assistant",
        "Next: publish the later solo notes",
        None,
        Some(&solo_pid),
        None,
    );
    store.capture(&solo, later).await.unwrap();
    store.end_session(&solo, "solo").await.unwrap();
    assert!(store.distill_session(&solo, "solo").await.unwrap().handoff);
    let repeated = handoff_fields(&active_handoff(store, &solo).await);
    assert!(
        repeated.replaced_handoff.id.is_empty(),
        "a session does not point at its own handoff"
    );
    db.finish().await;
}

/// The same notes and the same handoff from an overlapping session dedupe. No new row, no pointer.
#[tokio::test]
async fn an_identical_handoff_from_an_overlapping_session_dedupes() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("same").await;
    let (project, _) = store
        .init_project(&person, "github.com/acme/same-handoff", None)
        .await
        .unwrap();
    let pid = project.project_id;
    handoff_prompt(
        store,
        &person,
        "same-a",
        "Prepare the same harbor notes",
        &pid,
    )
    .await;
    handoff_prompt(
        store,
        &person,
        "same-b",
        "Prepare the same harbor notes",
        &pid,
    )
    .await;
    handoff_finish(store, &person, "same-a", "publish the same notes", &pid).await;
    let assistant = capture(
        "same-b-assistant",
        "same-b",
        "assistant",
        "Next: publish the same notes",
        None,
        Some(&pid),
        None,
    );
    store.capture(&person, assistant).await.unwrap();
    let edit = capture(
        "same-b-edit",
        "same-b",
        "edit",
        "Edit src/handoff.rs\nx",
        None,
        Some(&pid),
        Some("src/handoff.rs"),
    );
    store.capture(&person, edit).await.unwrap();
    store.end_session(&person, "same-b").await.unwrap();
    let second = store.distill_session(&person, "same-b").await.unwrap();
    assert!(!second.handoff, "an exact duplicate writes no new handoff");
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM memories WHERE owner_id = $1 AND kind = 'handoff'",
    )
    .bind(&person)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(rows, 1, "the overlapping duplicate keeps the one handoff");
    let active = active_handoff(store, &person).await;
    assert!(
        handoff_fields(&active).replaced_handoff.id.is_empty(),
        "an exact duplicate stores no pointer"
    );
    assert!(
        !active
            .detail
            .contains("Another session also left a handoff"),
        "{}",
        active.detail
    );
    db.finish().await;
}

async fn handoff_prompt(
    store: &cairn_store::Store,
    person: &str,
    session: &str,
    task: &str,
    project: &str,
) {
    let input = capture(
        &format!("{session}-prompt"),
        session,
        "prompt",
        task,
        None,
        Some(project),
        Some("src/handoff.rs"),
    );
    store.capture(person, input).await.unwrap();
}

async fn handoff_finish(
    store: &cairn_store::Store,
    person: &str,
    session: &str,
    next: &str,
    project: &str,
) {
    let assistant = capture(
        &format!("{session}-assistant"),
        session,
        "assistant",
        &format!("Next: {next}"),
        None,
        Some(project),
        None,
    );
    store.capture(person, assistant).await.unwrap();
    let edit = capture(
        &format!("{session}-edit"),
        session,
        "edit",
        "Edit src/handoff.rs\nx",
        None,
        Some(project),
        Some("src/handoff.rs"),
    );
    store.capture(person, edit).await.unwrap();
    store.end_session(person, session).await.unwrap();
    assert!(
        store
            .distill_session(person, session)
            .await
            .unwrap()
            .handoff,
        "{session} wrote no handoff"
    );
}

async fn active_handoff(store: &cairn_store::Store, person: &str) -> cairn_core::memory::Memory {
    let id: String = sqlx::query_scalar(
        "SELECT memory_id FROM memories WHERE owner_id = $1 AND kind = 'handoff' AND status = 'active'",
    )
    .bind(person)
    .fetch_one(store.pool())
    .await
    .unwrap();
    store.get(person, &id).await.unwrap()
}

#[tokio::test]
async fn word_aware_handoff_deduplicates_a_stored_019_last_request() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("old-handoff").await;
    let (project, _) = store
        .init_project(
            &person,
            "github.com/acme/old-handoff",
            Some("E2E Old handoff"),
        )
        .await
        .unwrap();
    let pid = &project.project_id;
    let session = "same-request";
    let task = "Prepare the queue notes";
    let request = format!(
        "Please add coverage for queue retry logic and verify the entire path {}",
        "word".repeat(50)
    );
    handoff_prompt(store, &person, session, task, pid).await;
    for (event, kind, content) in [
        ("old-edit", "edit", "Changed the queue"),
        ("new-prompt", "prompt", request.as_str()),
    ] {
        store
            .capture(
                &person,
                capture(
                    event,
                    session,
                    kind,
                    content,
                    None,
                    Some(pid),
                    Some("src/handoff.rs"),
                ),
            )
            .await
            .unwrap();
    }
    let when: String = sqlx::query_scalar("SELECT to_char(max(captured_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD') FROM observations WHERE session_id = $1").bind(session).fetch_one(store.pool()).await.unwrap();
    // Recreate the 0.1.19 stored row from its 100-character request and 90-character summary part.
    let old_step = format!(
        "Last request: {}",
        request.chars().take(100).collect::<String>()
    );
    let old_summary = format!(
        "Task: {task}. {}. 0 open items. 1 project file. Last activity: {when}.",
        old_step.chars().take(90).collect::<String>()
    );
    let old = serde_json::from_value(serde_json::json!({
        "kind": "handoff", "title": "Handoff: feat", "summary": old_summary,
        "reason": "Derived from the captures of one session.", "scope": "personal",
        "fields": {"next_steps": [old_step], "open_questions": [], "files": ["src/handoff.rs"]}
    }))
    .unwrap();
    let work = WorkContext {
        project_id: Some(pid.to_owned()),
        repository: Some("github.com/acme/one".into()),
        branch: Some("feat".into()),
        worktree: Some("wt-1".into()),
        ..WorkContext::default()
    };
    let saved = store
        .save_system_with_embedding(&person, old, &work, None)
        .await
        .unwrap();
    assert_eq!(active_handoff(store, &person).await.id, saved.id);
    store.end_session(&person, session).await.unwrap();
    store.distill_session(&person, session).await.unwrap();
    assert_eq!(active_handoff(store, &person).await.id, saved.id);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM memories WHERE kind = 'handoff'")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);
    db.finish().await;
}

fn handoff_fields(memory: &cairn_core::memory::Memory) -> cairn_core::memory::fields::Handoff {
    let cairn_core::memory::Fields::Handoff(handoff) = &memory.fields else {
        panic!("active handoff {}", memory.id);
    };
    handoff.clone()
}

async fn decision_id(store: &cairn_store::Store, person: &str, title: &str) -> String {
    sqlx::query_scalar(
        "SELECT memory_id FROM memories WHERE owner_id = $1 AND title = $2 AND kind = 'decision'",
    )
    .bind(person)
    .bind(title)
    .fetch_one(store.pool())
    .await
    .unwrap()
}

async fn search_ids(store: &cairn_store::Store, person: &str, query: &str) -> Vec<String> {
    use cairn_core::retrieve::filter::Filter;
    store
        .search(person, query, None, 10, 4000, &Filter::default())
        .await
        .unwrap()
        .results
        .into_iter()
        .map(|card| card.id)
        .collect()
}

async fn distill_phrase(
    store: &cairn_store::Store,
    person: &str,
    session: &str,
    phrase: &str,
    project: &str,
    origin: Option<&str>,
) {
    let mut input = capture(
        &format!("{session}-p"),
        session,
        "prompt",
        &format!("Decision: {phrase}\nReason: the latch stops a second writer"),
        None,
        Some(project),
        Some(&format!(
            "src/held/{}.rs",
            phrase.split_whitespace().nth(2).unwrap_or("note")
        )),
    );
    input.context.origin = origin.map(str::to_owned);
    store.capture(person, input).await.unwrap();
    store.end_session(person, session).await.unwrap();
    let report = store.distill_session(person, session).await.unwrap();
    assert!(report.notes >= 1, "{session} wrote no note");
}

#[tokio::test]
async fn forgetting_a_handoff_brings_the_one_before_it_back() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("a").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/one", None)
        .await
        .unwrap();
    for (session, file) in [
        ("first", "src/alpha_parser.rs"),
        ("second", "src/bravo_queue.rs"),
        ("third", "src/charlie_index.rs"),
    ] {
        let (handoff, _) =
            distill_checkout(store, &me, session, file, &project.project_id, None).await;
        assert!(handoff);
    }
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT memory_id, status FROM memories WHERE kind = 'handoff' ORDER BY created_at",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    let ids: Vec<&str> = rows.iter().map(|(id, _)| id.as_str()).collect();
    let [first, second, third] = ids[..] else {
        panic!("{rows:?}");
    };
    assert_eq!(
        links(&db)
            .await
            .into_iter()
            .filter(|(source, ..)| source == third)
            .collect::<Vec<_>>(),
        [(
            third.to_owned(),
            second.to_owned(),
            "supersedes".to_owned(),
            "system".to_owned()
        )]
    );
    let statuses = async || -> Vec<String> {
        sqlx::query_scalar("SELECT status FROM memories WHERE kind = 'handoff' ORDER BY created_at")
            .fetch_all(store.pool())
            .await
            .unwrap()
    };
    let search = async |query: &str| -> Vec<String> {
        let filter = cairn_core::retrieve::filter::Filter {
            kind: Some(Kind::Handoff),
            context: Some(WorkContext {
                project_id: Some(project.project_id.clone()),
                repository: Some("github.com/acme/one".into()),
                branch: Some("feat".into()),
                worktree: Some("wt-1".into()),
                ..WorkContext::default()
            }),
            ..Default::default()
        };
        store
            .search(&me, query, None, 5, 4_000, &filter)
            .await
            .unwrap()
            .results
            .into_iter()
            .map(|card| card.id)
            .collect()
    };

    store.forget(&me, third).await.unwrap();
    assert_eq!(statuses().await, ["superseded", "active", "forgotten"]);
    assert_eq!(search("bravo_queue").await, [second]);
    assert_eq!(search("where did we stop").await, [second]);

    store.forget(&me, second).await.unwrap();
    assert_eq!(statuses().await, ["active", "forgotten", "forgotten"]);
    assert_eq!(search("alpha_parser").await, [first]);
    assert_eq!(search("where did we stop").await, [first]);
    let view = store
        .memory_views(&me, vec![store.get(&me, first).await.unwrap()])
        .await
        .unwrap();
    assert!(!view[0].can_restore);
    assert!(store.restore(&me, first).await.is_err());
    db.finish().await;
}

/// Enough files and open lines that each handoff list passes its own limit while the lists
/// together do not fit in one memory, plus a note with a reason over its limit.
async fn long_session(store: &cairn_store::Store, person: &str, session: &str) {
    let mut captures = Vec::new();
    for index in 0..20 {
        let file = format!("src/module{index:02}/{}.rs", "p".repeat(60));
        captures.push((
            "edit",
            format!("Edit {file}\nstep {index}"),
            Some(file.clone()),
        ));
        captures.push((
            "prompt",
            format!("todo: step {index:02} is blocked {}", "x".repeat(250)),
            None,
        ));
    }
    captures.push((
        "assistant",
        format!(
            "Decision: keep the queue in Postgres\nReason: {}\n\nDead end: retried the lock - it timed out",
            "one database is enough here. ".repeat(50)
        ),
        None,
    ));
    for (index, (kind, content, file)) in captures.iter().enumerate() {
        store
            .capture(
                person,
                capture(
                    &format!("{session}-{index}"),
                    session,
                    kind,
                    content,
                    None,
                    None,
                    file.as_deref(),
                ),
            )
            .await
            .unwrap();
    }
    store.end_session(person, session).await.unwrap();
}

#[tokio::test]
async fn a_stopped_job_of_a_long_session_succeeds_after_the_update() {
    use cairn_core::memory::validate::FIELDS_MAX_BYTES;
    use cairn_core::process::jobs::{JobEnd, JobKind};
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("p").await;
    long_session(store, &person, "long").await;
    let job = store
        .claim_jobs(JobKind::Distill, 1)
        .await
        .unwrap()
        .remove(0);
    // What the older server left behind.
    store
        .settle_job(
            &job.job_id,
            job.claim_id.as_deref().unwrap(),
            JobEnd::Quarantine("validation error: fields must be at most 4096 bytes".into()),
        )
        .await
        .unwrap();
    // Another session of the same checkout wrote a handoff in the meantime.
    store
        .capture(
            &person,
            capture(
                "other-e",
                "other",
                "edit",
                "Edit src/other.rs\nx",
                None,
                None,
                Some("src/other.rs"),
            ),
        )
        .await
        .unwrap();
    store.end_session(&person, "other").await.unwrap();
    store.distill_session(&person, "other").await.unwrap();

    store
        .retry_quarantined_after_upgrade("0.1.24")
        .await
        .unwrap();
    assert_eq!(
        store
            .retry_quarantined_after_upgrade("0.1.25")
            .await
            .unwrap(),
        1
    );
    let jobs = store.claim_jobs(JobKind::Distill, 10).await.unwrap();
    assert!(jobs.iter().any(|claimed| claimed.job_id == job.job_id));
    let report = store.distill_session(&person, "long").await.unwrap();
    assert!(report.handoff, "{report:?}");
    assert_eq!((report.notes, report.skipped), (1, 0), "{report:?}");

    let fields: serde_json::Value = sqlx::query_scalar(
        "SELECT fields FROM memories WHERE owner_id = $1 AND kind = 'handoff' AND status = 'active'",
    )
    .bind(&person)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert!(fields.to_string().len() <= FIELDS_MAX_BYTES, "{fields}");
    assert!(
        fields["replaced_handoff"]["id"].is_string(),
        "the pointer to the newer session still fits: {fields}"
    );
    for key in ["next_steps", "open_questions", "files", "dead_ends"] {
        assert!(
            fields[key].as_array().is_some_and(|list| !list.is_empty()),
            "{key}: {fields}"
        );
    }
    db.finish().await;
}

#[tokio::test]
async fn a_note_that_cannot_be_saved_is_skipped_and_counted() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("p").await;
    let twin = "Decision: keep the queue in Postgres\nReason: one database is enough here";
    let say = async |event: &str, session: &str, content: &str| {
        store
            .capture(
                &person,
                capture(event, session, "assistant", content, None, None, None),
            )
            .await
            .unwrap();
    };
    say("a", "first", twin).await;
    store.end_session(&person, "first").await.unwrap();
    assert_eq!(
        store.distill_session(&person, "first").await.unwrap().notes,
        1
    );
    // No size limit refuses what distill makes. A stored twin that cannot be read still does.
    for statement in [
        "ALTER TABLE memories DROP CONSTRAINT memories_origin_check",
        "UPDATE memories SET origin = 'unreadable' WHERE kind = 'decision'",
    ] {
        sqlx::query(statement).execute(store.pool()).await.unwrap();
    }

    say("b", "mixed", twin).await;
    say(
        "c",
        "mixed",
        "Decision: money is stored as integer cents\nReason: totals never drift that way",
    )
    .await;
    say("d", "only", twin).await;
    store
        .capture(
            &person,
            capture(
                "edit",
                "mixed",
                "edit",
                "Edit src/a.rs\nx",
                None,
                None,
                Some("src/a.rs"),
            ),
        )
        .await
        .unwrap();
    store.end_session(&person, "mixed").await.unwrap();
    let report = store.distill_session(&person, "mixed").await.unwrap();
    assert_eq!((report.notes, report.skipped), (1, 1), "{report:?}");
    assert!(report.handoff, "{report:?}");
    let events = store
        .list_audit(&person, &Default::default())
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.action == "session_distilled" && event.metadata["skipped"] == 1),
        "{events:?}"
    );

    store.end_session(&person, "only").await.unwrap();
    let report = store.distill_session(&person, "only").await.unwrap();
    assert_eq!((report.notes, report.skipped), (0, 1), "{report:?}");
    let reasons: Option<Vec<String>> = sqlx::query_scalar(
        "SELECT why_none FROM sessions WHERE person_id = $1 AND session_id = 'only'",
    )
    .bind(&person)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert!(
        reasons
            .as_ref()
            .is_some_and(|reasons| reasons.contains(&"all_skipped".to_owned())),
        "{reasons:?}"
    );
    db.finish().await;
}

/// The review case: the store accepts the id of a capture, and redaction makes it longer than
/// evidence may be.
#[tokio::test]
async fn an_event_id_too_long_to_store_costs_neither_the_handoff_nor_a_note() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("p").await;
    let grows = format!("{} token=x", "x".repeat(292));
    let long = "y".repeat(301);
    for (event, kind, content) in [
        (grows.as_str(), "prompt", "todo: verify the queue retry"),
        (
            long.as_str(),
            "assistant",
            "Decision: keep the queue in Postgres\nReason: one database is enough here",
        ),
        (
            "good",
            "assistant",
            "Decision: money is stored as integer cents\nReason: totals never drift that way",
        ),
    ] {
        store
            .capture(
                &person,
                capture(event, "s1", kind, content, None, None, None),
            )
            .await
            .unwrap();
    }
    store.end_session(&person, "s1").await.unwrap();
    let report = store.distill_session(&person, "s1").await.unwrap();
    assert!(report.handoff, "{report:?}");
    assert_eq!((report.notes, report.skipped), (2, 0), "{report:?}");
    // No stored id is a cut one.
    let evidence: Vec<String> = sqlx::query_scalar(
        "SELECT item FROM memories, unnest(evidence) AS item WHERE owner_id = $1 ORDER BY item",
    )
    .bind(&person)
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(evidence, ["good"]);
    db.finish().await;
}
