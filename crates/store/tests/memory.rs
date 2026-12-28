use cairn_core::capture::WorkContext;
use cairn_core::memory::{Kind, Relation, Scope, Status};
use cairn_core::retrieve::brief::BriefBudget;
use cairn_store::memory::{ListFilter, RewriteText, Vote};
use cairn_store::testing::{TestDb, rule, save_input};
use cairn_store::{Store, StoreError};

fn in_project(project_id: &str) -> WorkContext {
    WorkContext {
        project_id: Some(project_id.into()),
        ..WorkContext::default()
    }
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
async fn save_get_and_dedupe_on_identity() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext {
        repository: Some("github.com/acme/cairn".into()),
        branch: Some("main".into()),
        commit: Some("abc123".into()),
        ..WorkContext::default()
    };
    let input = save_input(serde_json::json!({
        "kind": "gotcha", "title": "Search path", "summary": "Set search_path per connection.",
        "reason": "Tests share one database; see crates/store/src/lib.rs for the pool.", "evidence": ["crates/store/src/lib.rs", "crates/store/src/lib.rs"],
        "fields": {"symptom": "relation not found", "cause": "wrong schema", "fix": "SET search_path"}
    }));
    let saved = db.store.save(&me, input.clone(), &work).await.unwrap();
    assert!(!saved.deduplicated);
    assert_eq!(saved.status, Status::Active);

    let memory = db.store.get(&me, &saved.id).await.unwrap();
    assert_eq!(
        (memory.kind, memory.scope),
        (Kind::Gotcha, Scope::Personal),
        "no project: personal"
    );
    assert_eq!(memory.title, "Search path");
    assert_eq!(memory.evidence, ["crates/store/src/lib.rs"]);
    assert_eq!(memory.evidence_count, 1);
    assert_eq!(memory.context.branch.as_deref(), Some("main"));
    assert_eq!(memory.fields.to_json()["fix"], "SET search_path");
    assert!(memory.expires_at.is_none());
    assert!(
        memory
            .entities
            .iter()
            .any(|e| e.name == "crates/store/src/lib.rs"),
        "entities are derived: {:?}",
        memory.entities
    );
    assert_eq!(memory.identity_hash.len(), 64);

    let again = db.store.save(&me, input, &work).await.unwrap();
    assert!(again.deduplicated);
    assert_eq!(again.id, saved.id);
    assert_eq!(
        db.store
            .list(&me, &ListFilter::default())
            .await
            .unwrap()
            .memories
            .len(),
        1
    );

    // Secrets never reach the row, and two saves that differ only in the secret collapse.
    let secret = save_input(
        serde_json::json!({"kind":"fact","title":"Key title for tests","summary":"token=abc123 is used","reason":"r and the test says why"}),
    );
    let other = save_input(
        serde_json::json!({"kind":"fact","title":"Key title for tests","summary":"token=zzz999 is used","reason":"r and the test says why"}),
    );
    let first = db.store.save(&me, secret, &work).await.unwrap();
    assert!(
        !db.store
            .get(&me, &first.id)
            .await
            .unwrap()
            .summary
            .contains("abc123")
    );
    assert!(db.store.save(&me, other, &work).await.unwrap().deduplicated);

    let note = db
        .store
        .save(
            &me,
            save_input(serde_json::json!({"kind":"note","title":"n title for tests","summary":"s is a summary of the test"})),
            &work,
        )
        .await
        .unwrap();
    assert!(
        db.store
            .get(&me, &note.id)
            .await
            .unwrap()
            .expires_at
            .is_none(),
        "notes do not expire"
    );
    assert!(
        db.store
            .save(
                &me,
                save_input(serde_json::json!({"kind":"decision","title":"d title for tests","summary":"s is a summary of the test"})),
                &work
            )
            .await
            .is_err()
    );
    db.finish().await;
}

#[tokio::test]
async fn project_scope_default_follows_membership() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let owner = db.person("owner").await;
    let (project, _) = db
        .store
        .init_project(&owner, "github.com/acme/cairn", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let saved = db
        .store
        .save(&owner, rule("Rule one"), &work)
        .await
        .unwrap();
    let memory = db.store.get(&owner, &saved.id).await.unwrap();
    assert_eq!(
        (memory.scope, memory.project_id.as_deref()),
        (Scope::Project, Some(project.project_id.as_str()))
    );

    let preference = save_input(
        serde_json::json!({"kind":"preference","title":"p title for tests","summary":"s is a summary of the test","reason":"r and the test says why"}),
    );
    let id = db.store.save(&owner, preference, &work).await.unwrap().id;
    assert_eq!(
        db.store.get(&owner, &id).await.unwrap().scope,
        Scope::Personal,
        "preference is always personal"
    );
    let bad = save_input(
        serde_json::json!({"kind":"preference","title":"p2 title for tests","summary":"s is a summary of the test","reason":"r and the test says why","scope":"project"}),
    );
    assert!(matches!(
        db.store.save(&owner, bad, &work).await,
        Err(StoreError::Validation(_))
    ));

    let unknown = in_project("proj_nope");
    let personal = db
        .store
        .save(&owner, rule("Rule two"), &unknown)
        .await
        .unwrap();
    assert_eq!(
        db.store.get(&owner, &personal.id).await.unwrap().scope,
        Scope::Personal
    );
    db.finish().await;
}

#[tokio::test]
async fn forget_blanks_the_row_and_a_resave_is_409() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let saved = db.store.save(&me, rule("Forget me"), &work).await.unwrap();
    db.store
        .upsert_embedding(
            &saved.id,
            &current_embedding_hash(&db.store, &saved.id).await,
            &unit(0),
        )
        .await
        .unwrap();
    db.store.forget(&me, &saved.id).await.unwrap();

    assert!(matches!(
        db.store.get(&me, &saved.id).await,
        Err(StoreError::NotFound(_))
    ));
    let (title, status, embeddings, entities): (String, String, i64, i64) = sqlx::query_as(
        "SELECT title, status, (SELECT count(embedding) FROM memories), (SELECT count(*) FROM entities) FROM memories WHERE memory_id = $1",
    )
    .bind(&saved.id)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(status.as_str(), "forgotten");
    assert!(!title.is_empty(), "forget keeps the title");
    assert_eq!(embeddings, 1, "forget keeps the embedding");
    assert_eq!(entities, 0);

    let error = db
        .store
        .save(&me, rule("Forget me"), &work)
        .await
        .expect_err("forgotten");
    assert!(
        matches!(&error, StoreError::Conflict(m) if m == "forgotten"),
        "{error}"
    );
    db.store
        .forget(&me, &saved.id)
        .await
        .expect("forget is idempotent");
    db.finish().await;
}

#[tokio::test]
async fn supersedes_and_contradicts_become_links_and_a_status_change() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let old = db
        .store
        .save(&me, rule("Old rule"), &work)
        .await
        .unwrap()
        .id;
    let disputed = db
        .store
        .save(&me, rule("Disputed rule"), &work)
        .await
        .unwrap()
        .id;

    let mut newer = rule("New rule");
    newer.supersedes = Some(old.clone());
    let new_id = db.store.save(&me, newer, &work).await.unwrap().id;
    let mut challenger = rule("Challenger");
    challenger.contradicts = Some(disputed.clone());
    let challenger_id = db.store.save(&me, challenger, &work).await.unwrap().id;

    let old_memory = db.store.get(&me, &old).await.unwrap();
    assert_eq!(
        old_memory.status,
        Status::Superseded,
        "history stays readable"
    );
    assert!(
        old_memory
            .links
            .iter()
            .any(|l| l.relation == Relation::Supersedes
                && l.source == new_id
                && l.target == old
                && !l.auto)
    );
    let disputed_memory = db.store.get(&me, &disputed).await.unwrap();
    assert_eq!(
        disputed_memory.status,
        Status::Active,
        "contradicts changes no status"
    );
    assert!(
        disputed_memory
            .links
            .iter()
            .any(|l| l.relation == Relation::Contradicts && l.source == challenger_id)
    );
    assert_eq!(db.store.get(&me, &new_id).await.unwrap().links.len(), 1);

    let mut unknown = rule("Dangling");
    unknown.supersedes = Some("mem_missing".into());
    assert!(matches!(
        db.store.save(&me, unknown, &work).await,
        Err(StoreError::NotFound(_))
    ));
    let other = db.person("other").await;
    let mut foreign = rule("Foreign");
    foreign.supersedes = Some(new_id.clone());
    assert!(
        db.store.save(&other, foreign, &work).await.is_err(),
        "cannot supersede what you cannot see"
    );

    // A ← B, forget B: A stays replaced, gone for an agent and there for the console.
    db.store.forget(&me, &new_id).await.unwrap();
    assert!(db.store.get(&me, &old).await.is_err());
    assert_eq!(
        db.store.get_visible(&me, &old, true).await.unwrap().status,
        Status::Superseded
    );

    db.finish().await;
}

#[tokio::test]
async fn forgetting_a_middle_version_keeps_the_older_one_replaced() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let a = db
        .store
        .save(&me, rule("Chain rule A"), &work)
        .await
        .unwrap()
        .id;
    let mut newer = rule("Chain rule B");
    newer.supersedes = Some(a.clone());
    let b = db.store.save(&me, newer, &work).await.unwrap().id;
    let mut newest = rule("Chain rule C");
    newest.supersedes = Some(b.clone());
    let c = db.store.save(&me, newest, &work).await.unwrap().id;

    // A ← B ← C. Forgetting B leaves A replaced while C is current.
    db.store.forget(&me, &b).await.unwrap();
    assert_eq!(memory_status(&db.store, &a).await, "superseded");
    assert_eq!(memory_status(&db.store, &b).await, "forgotten");
    assert_eq!(memory_status(&db.store, &c).await, "active");

    // Forgetting C, with B already forgotten, leaves A replaced too.
    db.store.forget(&me, &c).await.unwrap();
    assert_eq!(memory_status(&db.store, &a).await, "superseded");
    assert_eq!(memory_status(&db.store, &b).await, "forgotten");
    assert_eq!(memory_status(&db.store, &c).await, "forgotten");
    let links: i64 = sqlx::query_scalar("SELECT count(*) FROM links WHERE relation = 'supersedes'")
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    assert_eq!(links, 2, "forget keeps the chain links");
    db.finish().await;
}

#[tokio::test]
async fn forgetting_one_of_two_superseders_leaves_the_older_one_replaced() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let a = db
        .store
        .save(&me, rule("Fork rule A"), &work)
        .await
        .unwrap()
        .id;
    let mut left = rule("Fork rule B");
    left.supersedes = Some(a.clone());
    let b = db.store.save(&me, left, &work).await.unwrap().id;
    let d = db
        .store
        .save(&me, rule("Fork rule D"), &work)
        .await
        .unwrap()
        .id;
    sqlx::query(
        "INSERT INTO links (source_id, target_id, relation, origin) VALUES ($1, $2, 'supersedes', 'agent')",
    )
    .bind(&d)
    .bind(&a)
    .execute(db.store.pool())
    .await
    .unwrap();

    // A is replaced by both B and D. Forgetting B leaves A replaced.
    db.store.forget(&me, &b).await.unwrap();
    assert_eq!(memory_status(&db.store, &a).await, "superseded");
    assert_eq!(memory_status(&db.store, &b).await, "forgotten");
    assert_eq!(memory_status(&db.store, &d).await, "active");
    db.finish().await;
}

#[tokio::test]
async fn a_supersedes_cycle_does_not_loop_on_forget() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let a = db
        .store
        .save(&me, rule("Cycle rule A"), &work)
        .await
        .unwrap()
        .id;
    let mut newer = rule("Cycle rule B");
    newer.supersedes = Some(a.clone());
    let b = db.store.save(&me, newer, &work).await.unwrap().id;
    sqlx::query(
        "INSERT INTO links (source_id, target_id, relation, origin) VALUES ($1, $2, 'supersedes', 'agent')",
    )
    .bind(&a)
    .bind(&b)
    .execute(db.store.pool())
    .await
    .unwrap();
    // A bad cycle must finish, and must not make both rows active.
    db.store.forget(&me, &b).await.unwrap();
    assert_eq!(memory_status(&db.store, &b).await, "forgotten");
    assert_ne!(memory_status(&db.store, &a).await, "active");
    db.finish().await;
}

#[tokio::test]
async fn forgetting_keeps_older_versions_away_until_the_owner_brings_one_back() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let other = db.person("other").await;
    let work = WorkContext::default();
    let old = db
        .store
        .save(&me, rule("Deploy window is Friday"), &work)
        .await
        .unwrap()
        .id;
    let mut newer = rule("Deploy window is Tuesday");
    newer.supersedes = Some(old.clone());
    let new = db.store.save(&me, newer, &work).await.unwrap().id;
    let found = async || {
        db.store
            .search(&me, "deploy window", None, 10, 4_000, &Default::default())
            .await
            .unwrap()
            .results
            .into_iter()
            .map(|card| card.id)
            .collect::<Vec<_>>()
    };
    let can_restore = async |id: &str| {
        let memory = db.store.get_visible(&me, id, true).await.unwrap();
        db.store.memory_views(&me, vec![memory]).await.unwrap()[0].can_restore
    };
    assert_eq!(found().await, std::slice::from_ref(&new));
    assert!(!can_restore(&old).await);
    // A current newer version stands in the way.
    assert!(matches!(
        db.store.restore(&me, &old).await,
        Err(StoreError::Conflict(_))
    ));

    db.store.forget(&me, &new).await.unwrap();
    assert_eq!(found().await, Vec::<String>::new(), "no search result");
    let brief = db
        .store
        .brief(&me, &work, Some("after-forget"), BriefBudget::Extended)
        .await
        .unwrap();
    assert!(!brief.text.contains(&old), "{}", brief.text);
    assert!(can_restore(&old).await);
    assert!(db.store.restore(&other, &old).await.is_err(), "owner only");

    db.store.restore(&me, &old).await.unwrap();
    assert_eq!(memory_status(&db.store, &old).await, "active");
    assert_eq!(found().await, std::slice::from_ref(&old));
    assert!(!can_restore(&old).await);

    // Three versions, the newest forgotten: whichever of the two is brought back last is the
    // only current one, whatever the order.
    let mut middle = rule("Deploy window is Monday");
    middle.supersedes = Some(old.clone());
    let middle = db.store.save(&me, middle, &work).await.unwrap().id;
    let mut last = rule("Deploy window is Sunday");
    last.supersedes = Some(middle.clone());
    let last = db.store.save(&me, last, &work).await.unwrap().id;
    db.store.forget(&me, &last).await.unwrap();
    db.store.restore(&me, &old).await.unwrap();
    db.store.restore(&me, &middle).await.unwrap();
    assert_eq!(memory_status(&db.store, &middle).await, "active");
    assert_eq!(memory_status(&db.store, &old).await, "superseded");
    assert_eq!(found().await, [middle]);
    db.finish().await;
}

async fn visible_titles(store: &Store, person: &str) -> Vec<String> {
    let mut titles: Vec<String> = store
        .visible_memories(person, false)
        .await
        .unwrap()
        .into_iter()
        .map(|m| m.title)
        .collect();
    titles.sort();
    titles
}

#[tokio::test]
async fn visibility_matrix() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let owner = db.person("owner").await;
    let member = db.person("member").await;
    let stranger = db.person("stranger").await;
    let (project, _) = store
        .init_project(&owner, "github.com/acme/cairn", None)
        .await
        .unwrap();
    store
        .join_project(&member, &project.project_id, None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);

    store
        .save(&owner, rule("project rule"), &work)
        .await
        .unwrap();
    let mut private = rule("private rule");
    private.scope = Some(Scope::Personal);
    store.save(&owner, private, &work).await.unwrap();
    let mut global = rule("global rule");
    global.scope = Some(Scope::Global);
    store.save(&owner, global, &work).await.unwrap();
    let gone = store
        .save(&owner, rule("forgotten rule"), &work)
        .await
        .unwrap();
    store.forget(&owner, &gone.id).await.unwrap();
    let expiring = store
        .save(
            &owner,
            save_input(serde_json::json!({"kind":"note","title":"expiring note","summary":"s is a summary of the test"})),
            &work,
        )
        .await
        .unwrap();

    assert_eq!(
        visible_titles(store, &owner).await,
        [
            "expiring note",
            "global rule",
            "private rule",
            "project rule"
        ]
    );
    assert_eq!(
        visible_titles(store, &member).await,
        ["global rule", "project rule"]
    );
    assert_eq!(visible_titles(store, &stranger).await, ["global rule"]);
    assert!(store.get(&stranger, &expiring.id).await.is_err());

    sqlx::query(
        "UPDATE memories SET expires_at = now() - interval '1 second' WHERE memory_id = $1",
    )
    .bind(&expiring.id)
    .execute(store.pool())
    .await
    .unwrap();
    assert_eq!(
        visible_titles(store, &owner).await,
        [
            "expiring note",
            "global rule",
            "private rule",
            "project rule"
        ],
        "an old expires_at does not hide the row"
    );
    assert!(store.get(&owner, &expiring.id).await.is_ok());

    // Links never reveal a memory the reader cannot see.
    let mut pointer = rule("member note");
    pointer.scope = Some(Scope::Personal);
    let project_rule = store
        .visible_memories(&member, false)
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.title == "project rule")
        .unwrap();
    pointer.contradicts = Some(project_rule.id.clone());
    let pointer_id = store.save(&member, pointer, &work).await.unwrap().id;
    let seen_by_owner = store.get(&owner, &project_rule.id).await.unwrap();
    assert!(
        seen_by_owner.links.iter().all(|l| l.source != pointer_id),
        "private memory stays hidden"
    );
    assert_eq!(
        store
            .get(&member, &project_rule.id)
            .await
            .unwrap()
            .links
            .len(),
        1
    );
    db.finish().await;
}

#[tokio::test]
async fn list_is_paged_newest_first() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    for n in 0..5 {
        db.store
            .save(&me, rule(&format!("rule {n}")), &work)
            .await
            .unwrap();
    }
    let mut filter = ListFilter {
        limit: Some(2),
        ..ListFilter::default()
    };
    let mut titles = Vec::new();
    let mut pages = 0;
    loop {
        let page = db.store.list(&me, &filter).await.unwrap();
        pages += 1;
        titles.extend(page.memories.iter().map(|m| m.title.clone()));
        match page.next_cursor {
            Some(cursor) => filter.cursor = Some(cursor),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(
        titles,
        [
            "rule 4 (test rule)",
            "rule 3 (test rule)",
            "rule 2 (test rule)",
            "rule 1 (test rule)",
            "rule 0 (test rule)"
        ]
    );
    let only_notes = ListFilter {
        kind: Some(Kind::Note),
        ..ListFilter::default()
    };
    assert!(
        db.store
            .list(&me, &only_notes)
            .await
            .unwrap()
            .memories
            .is_empty()
    );
    assert!(
        db.store
            .list(
                &me,
                &ListFilter {
                    cursor: Some("garbage".into()),
                    ..ListFilter::default()
                }
            )
            .await
            .is_err()
    );
    db.finish().await;
}

#[tokio::test]
async fn a_near_identical_save_is_deduplicated_and_changed_text_is_not() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let save = |title: &str, summary: &str, reason: &str| {
        let input = save_input(
            serde_json::json!({"kind":"fact","title":title,"summary":summary,"reason":reason}),
        );
        let (store, me) = (db.store.clone(), me.clone());
        async move {
            store
                .save(&me, input, &WorkContext::default())
                .await
                .unwrap()
        }
    };
    let first = save(
        "Deploys run from the main branch",
        "Every deploy is cut from main after the checks pass.",
        "Agreed in the release review and written down here.",
    )
    .await;
    assert!(!first.deduplicated);
    // Same kind, title and summary: another reason, case or spacing is still the same memory.
    let again = save(
        "deploys  run from the Main branch",
        "Every deploy is cut from main after the checks pass.",
        "A different reason, written the second time this was saved.",
    )
    .await;
    assert_eq!(
        (again.deduplicated, again.id.as_str()),
        (true, first.id.as_str())
    );
    // Changed text is a new memory.
    let changed = save(
        "Deploys run from the main branch",
        "Every deploy is cut from main after the checks and a manual approval.",
        "Agreed in the release review and written down here.",
    )
    .await;
    assert!(!changed.deduplicated);
    assert_ne!(changed.id, first.id);
    db.finish().await;
}

#[tokio::test]
async fn a_helpful_vote_takes_back_the_same_persons_wrong_vote() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let owner = db.person("owner").await;
    let id = db
        .store
        .save(&owner, rule("rule flipped"), &WorkContext::default())
        .await
        .unwrap()
        .id;
    assert_eq!(
        db.store.feedback(&owner, &id, Vote::Wrong).await.unwrap(),
        (Status::Active, Some("feedback".into()))
    );
    // The owner changes their mind: one vote per person, so the wrong is gone and the label clears.
    assert_eq!(
        db.store.feedback(&owner, &id, Vote::Helpful).await.unwrap(),
        (Status::Active, None)
    );
    let memory = db.store.get(&owner, &id).await.unwrap();
    assert_eq!(
        (
            memory.status,
            memory.stale_cause,
            memory.usage.helpful,
            memory.usage.wrong
        ),
        (Status::Active, None, 1, 0)
    );
    // A memory labelled missing is not changed by a vote.
    sqlx::query(
        "UPDATE memories SET status = 'active', stale_cause = 'missing' WHERE memory_id = $1",
    )
    .bind(&id)
    .execute(db.store.pool())
    .await
    .unwrap();
    assert_eq!(
        db.store.feedback(&owner, &id, Vote::Helpful).await.unwrap(),
        (Status::Active, Some("missing".into()))
    );
    db.finish().await;
}

#[tokio::test]
async fn feedback_moves_status_and_usage() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let owner = db.person("owner").await;
    let member = db.person("member").await;
    let (project, _) = db
        .store
        .init_project(&owner, "github.com/acme/cairn", None)
        .await
        .unwrap();
    db.store
        .join_project(&member, &project.project_id, None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let a = db
        .store
        .save(&owner, rule("rule a"), &work)
        .await
        .unwrap()
        .id;
    let b = db
        .store
        .save(&owner, rule("rule b"), &work)
        .await
        .unwrap()
        .id;
    let c = db
        .store
        .save(&owner, rule("rule c"), &work)
        .await
        .unwrap()
        .id;

    assert_eq!(
        db.store.feedback(&member, &a, Vote::Helpful).await.unwrap(),
        (Status::Active, None)
    );
    assert_eq!(db.store.get(&owner, &a).await.unwrap().usage.helpful, 1);
    // Votes count distinct voters: a member repeating a vote changes nothing, a second member's
    // `wrong` flips it.
    for _ in 0..3 {
        assert_eq!(
            db.store.feedback(&member, &a, Vote::Helpful).await.unwrap(),
            (Status::Active, None)
        );
        assert_eq!(
            db.store.feedback(&member, &b, Vote::Wrong).await.unwrap(),
            (Status::Active, None)
        );
    }
    let usage = db.store.get(&owner, &b).await.unwrap().usage;
    assert_eq!(usage.wrong, 1, "one voter, one wrong");
    assert_eq!(db.store.get(&owner, &a).await.unwrap().usage.helpful, 1);
    let second = db.person("second").await;
    db.store
        .join_project(&second, &project.project_id, None)
        .await
        .unwrap();
    assert_eq!(
        db.store.feedback(&second, &b, Vote::Wrong).await.unwrap(),
        (Status::Active, Some("feedback".into()))
    );
    assert_eq!(db.store.get(&owner, &b).await.unwrap().usage.wrong, 2);
    // One `wrong` from the owner is enough.
    assert_eq!(
        db.store.feedback(&owner, &c, Vote::Wrong).await.unwrap(),
        (Status::Active, Some("feedback".into()))
    );
    let labelled = db.store.get(&owner, &c).await.unwrap();
    assert_eq!(
        (labelled.status, labelled.stale_cause.as_deref()),
        (Status::Active, Some("feedback"))
    );
    assert!(
        db.store
            .feedback(&db.person("stranger").await, &c, Vote::Wrong)
            .await
            .is_err()
    );

    db.store
        .mark_fetched(std::slice::from_ref(&a))
        .await
        .unwrap();
    assert_eq!(db.store.get(&owner, &a).await.unwrap().usage.fetched, 1);
    assert!(db.store.forget(&member, &a).await.is_err(), "owner only");
    db.finish().await;
}

fn unit(index: usize) -> Vec<f32> {
    let mut v = vec![0.0; 384];
    v[index] = 1.0;
    v
}

#[tokio::test]
async fn legacy_note_with_past_expiry_stays_readable_across_duplicate_save() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let note = save_input(serde_json::json!({
        "kind": "note", "title": "Session note", "summary": "Looked at the pool. is a summary of the test", "reason": "context and the test says why"
    }));
    let work = WorkContext::default();
    let first = db.store.save(&me, note.clone(), &work).await.unwrap();
    sqlx::query("UPDATE memories SET expires_at = now() - interval '1 day' WHERE memory_id = $1")
        .bind(&first.id)
        .execute(db.store.pool())
        .await
        .unwrap();
    assert!(db.store.get(&me, &first.id).await.is_ok());
    let again = db.store.save(&me, note, &work).await.unwrap();
    assert!(again.deduplicated, "the same note stays one row");
    let memory = db.store.get(&me, &again.id).await.expect("still readable");
    assert!(memory.expires_at.unwrap() < cairn_core::id::now_seconds());
    assert_eq!(
        db.store
            .list(&me, &ListFilter::default())
            .await
            .unwrap()
            .memories
            .len(),
        1
    );
    db.finish().await;
}

#[tokio::test]
async fn a_duplicate_save_still_adds_its_links() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let old = db
        .store
        .save(&me, rule("old rule"), &work)
        .await
        .unwrap()
        .id;
    let new = db.store.save(&me, rule("new rule"), &work).await.unwrap();
    let mut again = rule("new rule");
    again.supersedes = Some(old.clone());
    let saved = db.store.save(&me, again, &work).await.unwrap();
    assert!(saved.deduplicated);
    assert_eq!(saved.id, new.id);
    assert_eq!(
        db.store.get(&me, &old).await.unwrap().status,
        Status::Superseded
    );
    let links = db.store.get(&me, &new.id).await.unwrap().links;
    assert!(
        links
            .iter()
            .any(|l| l.relation == Relation::Supersedes && l.target == old)
    );
    db.finish().await;
}

#[tokio::test]
async fn a_correction_that_only_changes_the_reason_creates_a_new_version() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let old = db.store.save(&me, rule("same rule"), &work).await.unwrap();
    let mut again = rule("same rule");
    again.reason = "the first reason was wrong".into();
    again.supersedes = Some(old.id.clone());
    let saved = db.store.save(&me, again, &work).await.unwrap();
    assert!(!saved.deduplicated);
    assert_ne!(saved.id, old.id);
    let successor = db.store.get(&me, &saved.id).await.unwrap();
    assert_eq!(successor.status, Status::Active);
    assert_eq!(successor.reason, "the first reason was wrong");
    let old_memory = db.store.get(&me, &old.id).await.unwrap();
    assert_eq!(old_memory.status, Status::Superseded);
    assert_eq!(old_memory.reason, "because the test needs one");
    assert_eq!(supersedes_links(&db, &saved.id, &old.id).await, 1);
    db.finish().await;
}

#[tokio::test]
async fn a_correction_of_a_replaced_version_is_refused() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let old = db.store.save(&me, rule("same rule"), &work).await.unwrap();
    let mut again = rule("same rule");
    again.reason = "the first reason was wrong".into();
    again.supersedes = Some(old.id.clone());
    let saved = db.store.save(&me, again, &work).await.unwrap();
    let mut third = rule("same rule");
    third.reason = "a later reason that must not replace it".into();
    third.supersedes = Some(old.id.clone());
    let err = db.store.save(&me, third, &work).await.unwrap_err();
    let StoreError::Conflict(message) = err else {
        panic!("expected a conflict, got {err}");
    };
    assert_eq!(
        message,
        format!(
            "{} is no longer the current version; get its current version and save again with supersedes set to it.",
            old.id
        )
    );
    assert!(!message.contains(&saved.id), "{message}");
    let head = db.store.get(&me, &saved.id).await.unwrap();
    assert_eq!(head.status, Status::Active);
    assert_eq!(head.reason, "the first reason was wrong");
    db.finish().await;
}

#[tokio::test]
async fn a_reason_only_correction_keeps_the_detail() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let mut first = rule("same rule");
    first.detail = Some("the stored longer note".into());
    let old = db.store.save(&me, first, &work).await.unwrap();
    let mut again = rule("same rule");
    again.reason = "the first reason was wrong".into();
    again.supersedes = Some(old.id.clone());
    let saved = db.store.save(&me, again, &work).await.unwrap();
    assert!(!saved.deduplicated);
    assert_ne!(saved.id, old.id);
    let successor = db.store.get(&me, &saved.id).await.unwrap();
    assert_eq!(successor.detail, "the stored longer note");
    db.finish().await;
}

#[tokio::test]
async fn a_teammates_reason_only_correction_keeps_the_detail() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let member_a = db.person("alice").await;
    let member_b = db.person("bob").await;
    let (project, _) = db
        .store
        .init_project(&member_a, "github.com/acme/cairn", None)
        .await
        .unwrap();
    db.store
        .join_project(&member_b, &project.project_id, None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let mut first = decision(
        "Keep the stored detail",
        "A reason-only correction keeps the longer note.",
    );
    first.scope = Some(Scope::Project);
    first.detail = Some("the stored longer note".into());
    let old = db.store.save(&member_a, first, &work).await.unwrap();
    let mut again = decision(
        "Keep the stored detail",
        "A reason-only correction keeps the longer note.",
    );
    again.scope = Some(Scope::Project);
    again.reason = "the first reason was wrong".into();
    again.supersedes = Some(old.id.clone());
    let saved = db.store.save(&member_b, again, &work).await.unwrap();
    assert!(!saved.deduplicated);
    assert_ne!(saved.id, old.id);
    let successor = db.store.get(&member_b, &saved.id).await.unwrap();
    assert_eq!(successor.detail, "the stored longer note");
    db.finish().await;
}

#[tokio::test]
async fn a_correction_that_only_changes_the_detail_creates_a_new_version() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let old = db.store.save(&me, rule("same rule"), &work).await.unwrap();
    let mut again = rule("same rule");
    again.detail = Some("the longer note is new".into());
    again.supersedes = Some(old.id.clone());
    let saved = db.store.save(&me, again, &work).await.unwrap();
    assert!(!saved.deduplicated);
    assert_ne!(saved.id, old.id);
    let successor = db.store.get(&me, &saved.id).await.unwrap();
    assert_eq!(successor.status, Status::Active);
    assert_eq!(successor.detail, "the longer note is new");
    assert_eq!(successor.reason, "because the test needs one");
    let old_memory = db.store.get(&me, &old.id).await.unwrap();
    assert_eq!(old_memory.status, Status::Superseded);
    assert_eq!(old_memory.detail, "");
    assert_eq!(old_memory.reason, "because the test needs one");
    assert_eq!(supersedes_links(&db, &saved.id, &old.id).await, 1);
    db.finish().await;
}

#[tokio::test]
async fn a_supersede_with_unchanged_reason_and_detail_stays_one_row() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let old = db.store.save(&me, rule("same rule"), &work).await.unwrap();
    let mut again = rule("same rule");
    again.supersedes = Some(old.id.clone());
    let saved = db.store.save(&me, again, &work).await.unwrap();
    assert!(saved.deduplicated);
    assert_eq!(saved.id, old.id);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM memories")
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    assert_eq!(rows, 1);
    let memory = db.store.get(&me, &old.id).await.unwrap();
    assert_eq!(memory.status, Status::Active);
    assert!(memory.links.is_empty());
    db.finish().await;
}

#[tokio::test]
async fn a_supersedes_cycle_is_refused() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let first = db
        .store
        .save(&me, rule("rule a text"), &work)
        .await
        .unwrap();
    let mut next = rule("rule b text");
    next.supersedes = Some(first.id.clone());
    let second = db.store.save(&me, next, &work).await.unwrap();
    let mut again = rule("rule a text");
    again.supersedes = Some(second.id.clone());
    let err = db.store.save(&me, again, &work).await.unwrap_err();
    let StoreError::Validation(message) = err else {
        panic!("expected validation, got {err}");
    };
    assert!(
        message.contains("older version that was already replaced"),
        "{message}"
    );
    assert_eq!(
        db.store.get(&me, &second.id).await.unwrap().status,
        Status::Active
    );
    assert_eq!(
        db.store.get(&me, &first.id).await.unwrap().status,
        Status::Superseded
    );
    db.finish().await;
}

#[tokio::test]
async fn a_widening_correction_does_not_carry_private_detail() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let mut first = save_input(serde_json::json!({
        "kind": "fact",
        "title": "Payroll stays in the private note",
        "summary": "The short claim is safe to share and names no file.",
        "reason": "The guard checks this text before a global save is stored.",
        "detail": "Payroll evidence: src/private/payroll.rs:12"
    }));
    let old = db.store.save(&me, first.clone(), &work).await.unwrap();
    first.detail = None;
    first.scope = Some(Scope::Global);
    first.supersedes = Some(old.id);
    let saved = db.store.save(&me, first, &work).await.unwrap();
    let global = db.store.get(&me, &saved.id).await.unwrap();
    assert_eq!(global.scope, Scope::Global);
    assert_eq!(global.detail, "");
    db.finish().await;
}

#[tokio::test]
async fn another_accounts_replaced_memory_is_not_found() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let account_x = db.person("account-x").await;
    let account_y = db.person("account-y").await;
    let work = WorkContext::default();
    let old = db
        .store
        .save(&account_x, rule("account x rule"), &work)
        .await
        .unwrap();
    let mut successor = rule("account x successor");
    successor.supersedes = Some(old.id.clone());
    let saved = db.store.save(&account_x, successor, &work).await.unwrap();
    let mut foreign = rule("account y attempt");
    foreign.supersedes = Some(old.id.clone());
    let err = db.store.save(&account_y, foreign, &work).await.unwrap_err();
    let StoreError::NotFound(message) = err else {
        panic!("expected not found, got {err}");
    };
    assert_eq!(message, format!("memory {}", old.id));
    assert!(!message.contains(&saved.id), "{message}");
    let owned: i64 = sqlx::query_scalar("SELECT count(*) FROM memories WHERE owner_id = $1")
        .bind(&account_y)
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    assert_eq!(owned, 0);
    db.finish().await;
}

#[tokio::test]
async fn returning_to_a_replaced_text_is_refused() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let first = db
        .store
        .save(&me, rule("rule a text"), &work)
        .await
        .unwrap();
    let mut next = rule("rule b text");
    next.supersedes = Some(first.id.clone());
    let second = db.store.save(&me, next, &work).await.unwrap();
    let mut third = rule("rule c text");
    third.supersedes = Some(second.id.clone());
    let current = db.store.save(&me, third, &work).await.unwrap();
    let mut back = rule("rule a text");
    back.supersedes = Some(current.id.clone());
    let err = db.store.save(&me, back, &work).await.unwrap_err();
    let StoreError::Validation(message) = err else {
        panic!("expected validation, got {err}");
    };
    assert!(
        message.contains("older version that was already replaced"),
        "{message}"
    );
    assert_eq!(
        db.store.get(&me, &current.id).await.unwrap().status,
        Status::Active
    );
    db.finish().await;
}

#[tokio::test]
async fn a_new_text_cannot_supersede_a_replaced_version() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let old = db
        .store
        .save(&me, rule("original rule"), &work)
        .await
        .unwrap();
    let mut successor = rule("replacement rule");
    successor.supersedes = Some(old.id.clone());
    let saved = db.store.save(&me, successor, &work).await.unwrap();
    let mut third = rule("a third title");
    third.supersedes = Some(old.id.clone());
    let err = db.store.save(&me, third, &work).await.unwrap_err();
    let StoreError::Conflict(message) = err else {
        panic!("expected a conflict, got {err}");
    };
    assert_eq!(
        message,
        format!(
            "{} is no longer the current version; get its current version and save again with supersedes set to it.",
            old.id
        )
    );
    assert!(!message.contains(&saved.id), "{message}");
    assert_eq!(rows(&db.store).await, 2);
    assert_eq!(
        db.store.get(&me, &saved.id).await.unwrap().status,
        Status::Active
    );
    db.finish().await;
}

#[tokio::test]
async fn a_teammate_cannot_supersede_a_replaced_version() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let member_a = db.person("alice").await;
    let member_b = db.person("bob").await;
    let (project, _) = db
        .store
        .init_project(&member_a, "github.com/acme/cairn", None)
        .await
        .unwrap();
    db.store
        .join_project(&member_b, &project.project_id, None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let old = db
        .store
        .save(&member_a, rule("shared rule title"), &work)
        .await
        .unwrap();
    let mut successor = rule("shared rule successor");
    successor.supersedes = Some(old.id.clone());
    let saved = db.store.save(&member_a, successor, &work).await.unwrap();
    let mut same = rule("shared rule title");
    same.supersedes = Some(old.id.clone());
    let err = db.store.save(&member_b, same, &work).await.unwrap_err();
    let StoreError::Conflict(message) = err else {
        panic!("expected a conflict, got {err}");
    };
    assert_eq!(
        message,
        format!(
            "{} is no longer the current version; get its current version and save again with supersedes set to it.",
            old.id
        )
    );
    assert!(!message.contains(&saved.id), "{message}");
    assert_eq!(rows(&db.store).await, 2);
    assert_eq!(
        db.store.get(&member_a, &saved.id).await.unwrap().status,
        Status::Active
    );
    db.finish().await;
}

async fn supersedes_links(db: &TestDb, source: &str, target: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM links WHERE relation = 'supersedes' AND source_id = $1 AND target_id = $2",
    )
    .bind(source)
    .bind(target)
    .fetch_one(db.store.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn other_peoples_worktree_paths_are_not_returned() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let owner = db.person("owner").await;
    let member = db.person("member").await;
    let (project, _) = db
        .store
        .init_project(&owner, "github.com/acme/cairn", None)
        .await
        .unwrap();
    db.store
        .join_project(&member, &project.project_id, None)
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project.project_id.clone()),
        worktree: Some("/Users/owner/code/cairn".into()),
        ..WorkContext::default()
    };
    let id = db
        .store
        .save(&owner, rule("shared"), &work)
        .await
        .unwrap()
        .id;
    let mine = db.store.get(&owner, &id).await.unwrap();
    assert_eq!(
        mine.context.worktree.as_deref(),
        Some("/Users/owner/code/cairn")
    );
    assert!(
        db.store
            .get(&member, &id)
            .await
            .unwrap()
            .context
            .worktree
            .is_none()
    );
    let listed = db
        .store
        .list(&member, &ListFilter::default())
        .await
        .unwrap();
    assert!(listed.memories[0].context.worktree.is_none());
    db.finish().await;
}

#[tokio::test]
async fn a_malformed_cursor_is_a_validation_error() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    for cursor in ["not a time|mem_1", "2026-13-45T00:00:00Z|mem_1", "|"] {
        let result = db
            .store
            .list(
                &me,
                &ListFilter {
                    cursor: Some(cursor.into()),
                    ..ListFilter::default()
                },
            )
            .await;
        assert!(
            matches!(result, Err(StoreError::Validation(_))),
            "{cursor}: {result:?}"
        );
    }
    db.finish().await;
}

fn alias_input(title: &str, aliases: serde_json::Value) -> cairn_core::memory::SaveInput {
    serde_json::from_value(serde_json::json!({
        "kind": "fact",
        "title": title,
        "summary": "A summary long enough to pass the quality rule.",
        "reason": "because the test needs one",
        "aliases": aliases,
    }))
    .expect("aliases field")
}

/// Six aliases, or one of 121 characters, is rejected. Five valid ones are stored as agent rows.
/// A supersede does not copy the old memory's aliases.
#[tokio::test]
async fn alias_limits() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let six = alias_input(
        "Six aliases rejected",
        serde_json::json!(["a", "b", "c", "d", "e", "f"]),
    );
    let err = db.store.save(&me, six, &work).await.unwrap_err();
    assert!(
        matches!(err, StoreError::Validation(ref m) if m.contains("aliases")),
        "{err}"
    );
    let long = alias_input("Long alias rejected", serde_json::json!(["x".repeat(121)]));
    let err = db.store.save(&me, long, &work).await.unwrap_err();
    assert!(
        matches!(err, StoreError::Validation(ref m) if m.contains("alias")),
        "{err}"
    );
    let empty = alias_input("Empty alias rejected", serde_json::json!([""]));
    let err = db.store.save(&me, empty, &work).await.unwrap_err();
    assert!(matches!(err, StoreError::Validation(_)), "{err}");

    let aliases = vec![
        "one way to ask".to_owned(),
        "two way to ask".to_owned(),
        "three way to ask".to_owned(),
        "four way to ask".to_owned(),
        "y".repeat(120),
    ];
    let saved = db
        .store
        .save(
            &me,
            alias_input("Five aliases stored", serde_json::json!(aliases)),
            &work,
        )
        .await
        .unwrap();
    let rows: Vec<(i16, String, String)> = sqlx::query_as(
        "SELECT ord, source, text FROM memory_aliases WHERE memory_id = $1 ORDER BY ord",
    )
    .bind(&saved.id)
    .fetch_all(db.store.pool())
    .await
    .unwrap();
    assert_eq!(rows.len(), 5);
    assert!(rows.iter().all(|(_, source, _)| source == "agent"));
    assert_eq!(
        rows.iter().map(|(ord, _, _)| *ord).collect::<Vec<_>>(),
        [0, 1, 2, 3, 4]
    );
    assert_eq!(rows[4].2.chars().count(), 120);

    let newer = db
        .store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "fact",
                "title": "Replacement without aliases",
                "summary": "A new memory that does not copy the old aliases.",
                "reason": "because the test needs one",
                "supersedes": saved.id,
            })),
            &work,
        )
        .await
        .unwrap();
    let copied: i64 =
        sqlx::query_scalar("SELECT count(*) FROM memory_aliases WHERE memory_id = $1")
            .bind(&newer.id)
            .fetch_one(db.store.pool())
            .await
            .unwrap();
    assert_eq!(copied, 0, "a supersede copies nothing");
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM memory_aliases WHERE memory_id = $1")
        .bind(&saved.id)
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    assert_eq!(kept, 5);
    db.finish().await;
}

fn basis() -> Vec<f32> {
    let mut vector = vec![0.0; 384];
    vector[0] = 1.0;
    vector
}

/// Unit vector whose cosine with `basis()` is `cosine`.
fn near(cosine: f32) -> Vec<f32> {
    let mut vector = vec![0.0; 384];
    vector[0] = cosine;
    vector[1] = (1.0 - cosine * cosine).sqrt();
    vector
}

fn note(title: &str, summary: &str, evidence: &str) -> cairn_core::memory::SaveInput {
    save_input(serde_json::json!({
        "kind": "rule",
        "title": title,
        "summary": summary,
        "reason": "Agreed in the release review and written down here.",
        "evidence": [evidence],
    }))
}

async fn save_near(
    store: &Store,
    person: &str,
    input: cairn_core::memory::SaveInput,
    work: &WorkContext,
    vector: Option<Vec<f32>>,
) -> cairn_store::memory::Saved {
    store
        .save_from_session_with_embedding(person, input, work, None, None, None, vector)
        .await
        .unwrap()
}

async fn embed(store: &Store, id: &str, vector: &[f32]) {
    store
        .upsert_embedding(id, &current_embedding_hash(store, id).await, vector)
        .await
        .unwrap();
}

async fn rows(store: &Store) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM memories")
        .fetch_one(store.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_personal_paraphrase_inserts_with_a_similar_hint() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let first = save_near(
        &db.store,
        &me,
        note(
            "Deploy from the main branch",
            "Every deploy is cut from main after the checks pass.",
            "docs/release.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &first.id, &basis()).await;
    let again = save_near(
        &db.store,
        &me,
        note(
            "Ship releases off main",
            "Deploys are cut from the main branch once checks pass.",
            "docs/runbook.md",
        ),
        &work,
        Some(near(0.90)),
    )
    .await;
    assert_ne!(again.id, first.id);
    assert!(!again.deduplicated);
    let id = &first.id;
    assert_eq!(
        again.hints,
        [format!(
            "Similar to {id} 'Deploy from the main branch': if this is the same lesson, save again with supersedes={id}; otherwise keep both."
        )]
    );
    assert_eq!(rows(&db.store).await, 2);
    let got = db.store.get(&me, id).await.unwrap();
    assert_eq!(got.proof_count, 1);
    assert_eq!(got.evidence, ["docs/release.md"]);
    assert_eq!(rank(&db.store, &again.id).await, "normal");
    db.finish().await;
}

#[tokio::test]
async fn a_personal_decision_in_another_project_gets_no_similar_hint() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project_a, _) = db
        .store
        .init_project(&me, "github.com/acme/decision-a", None)
        .await
        .unwrap();
    let (project_b, _) = db
        .store
        .init_project(&me, "github.com/acme/decision-b", None)
        .await
        .unwrap();
    let personal = |title: &str, summary: &str| {
        let mut input = decision(title, summary);
        input.scope = Some(Scope::Personal);
        input
    };
    let first = save_near(
        &db.store,
        &me,
        personal(
            "Deploy from the main branch",
            "Every deploy is cut from main after the checks pass.",
        ),
        &in_project(&project_a.project_id),
        None,
    )
    .await;
    embed(&db.store, &first.id, &basis()).await;
    let again = save_near(
        &db.store,
        &me,
        personal(
            "Ship releases off main",
            "Deploys are cut from the main branch once checks pass.",
        ),
        &in_project(&project_b.project_id),
        Some(near(0.90)),
    )
    .await;
    assert_ne!(again.id, first.id);
    assert!(!again.deduplicated);
    assert!(
        again
            .hints
            .iter()
            .all(|hint| !hint.starts_with("Similar to "))
    );
    assert_eq!(rows(&db.store).await, 2);
    db.finish().await;
}

#[tokio::test]
async fn a_personal_rule_gets_a_similar_hint_across_projects() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project_a, _) = db
        .store
        .init_project(&me, "github.com/acme/rule-a", None)
        .await
        .unwrap();
    let (project_b, _) = db
        .store
        .init_project(&me, "github.com/acme/rule-b", None)
        .await
        .unwrap();
    let personal = |title: &str, summary: &str, evidence: &str| {
        let mut input = note(title, summary, evidence);
        input.scope = Some(Scope::Personal);
        input
    };
    let first = save_near(
        &db.store,
        &me,
        personal(
            "Deploy from the main branch",
            "Every deploy is cut from main after the checks pass.",
            "docs/release.md",
        ),
        &in_project(&project_a.project_id),
        None,
    )
    .await;
    embed(&db.store, &first.id, &basis()).await;
    let again = save_near(
        &db.store,
        &me,
        personal(
            "Ship releases off main",
            "Deploys are cut from the main branch once checks pass.",
            "docs/runbook.md",
        ),
        &in_project(&project_b.project_id),
        Some(near(0.90)),
    )
    .await;
    assert_ne!(again.id, first.id);
    assert!(!again.deduplicated);
    assert!(
        again
            .hints
            .iter()
            .any(|hint| hint.starts_with(&format!("Similar to {} ", first.id)))
    );
    assert_eq!(db.store.get(&me, &first.id).await.unwrap().proof_count, 1);
    db.finish().await;
}

#[tokio::test]
async fn a_project_paraphrase_gets_a_similar_hint_across_members() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let owner = db.person("owner").await;
    let member = db.person("member").await;
    let (project, _) = db
        .store
        .init_project(&owner, "github.com/acme/similar", None)
        .await
        .unwrap();
    db.store
        .join_project(&member, &project.project_id, None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let first = save_near(
        &db.store,
        &owner,
        note(
            "Queue claims use leases",
            "A worker holds a claim only until the lease expires.",
            "src/jobs/queue.rs",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &first.id, &basis()).await;
    let again = save_near(
        &db.store,
        &member,
        note(
            "Workers lease queue claims",
            "Claims last only as long as the worker's lease.",
            "docs/queue.md",
        ),
        &work,
        Some(near(0.90)),
    )
    .await;
    assert_ne!(again.id, first.id);
    assert!(!again.deduplicated);
    assert!(
        again
            .hints
            .iter()
            .any(|hint| hint.starts_with(&format!("Similar to {} ", first.id)))
    );
    assert_eq!(rows(&db.store).await, 2);
    let got = db.store.get(&owner, &first.id).await.unwrap();
    assert_eq!(got.proof_count, 1);
    db.finish().await;
}

#[tokio::test]
async fn a_different_kind_gets_no_similar_hint() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let first = save_near(
        &db.store,
        &me,
        note(
            "Deploy from the main branch",
            "Every deploy is cut from main after the checks pass.",
            "docs/release.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &first.id, &basis()).await;
    let fact = save_near(
        &db.store,
        &me,
        save_input(serde_json::json!({
            "kind": "fact",
            "title": "Ship releases off main",
            "summary": "Deploys are cut from the main branch once checks pass.",
            "reason": "Agreed in the release review and written down here.",
            "fields": {"source": "the release notes"},
        })),
        &work,
        Some(near(0.99)),
    )
    .await;
    assert!(!fact.deduplicated);
    assert!(
        fact.hints
            .iter()
            .all(|hint| !hint.starts_with("Similar to "))
    );
    assert_ne!(fact.id, first.id);
    assert_eq!(rows(&db.store).await, 2);
    db.finish().await;
}

#[tokio::test]
async fn personal_gets_no_similar_hint_from_a_project_or_another_chat() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/scopes", None)
        .await
        .unwrap();
    let personal = save_near(
        &db.store,
        &me,
        note(
            "Deploy from the main branch",
            "Every deploy is cut from main after the checks pass.",
            "docs/release.md",
        ),
        &WorkContext::default(),
        None,
    )
    .await;
    embed(&db.store, &personal.id, &basis()).await;
    let project_save = save_near(
        &db.store,
        &me,
        note(
            "Ship releases off main",
            "Deploys are cut from the main branch once checks pass.",
            "docs/runbook.md",
        ),
        &in_project(&project.project_id),
        Some(near(0.90)),
    )
    .await;
    assert!(!project_save.deduplicated);
    assert!(
        project_save
            .hints
            .iter()
            .all(|hint| !hint.starts_with("Similar to "))
    );
    assert_ne!(project_save.id, personal.id);
    let chat: cairn_core::capture::ChatContext = serde_json::from_value(serde_json::json!({
        "platform": "telegram",
        "kind": "dm",
        "chat_id_hash": "b".repeat(64),
    }))
    .unwrap();
    let tagged = save_near(
        &db.store,
        &me,
        note(
            "Chat releases stay on main",
            "This chat cuts deploys from main after the checks pass.",
            "docs/chat.md",
        ),
        &WorkContext {
            chat: Some(chat),
            ..WorkContext::default()
        },
        Some(near(0.90)),
    )
    .await;
    assert!(!tagged.deduplicated);
    assert!(
        tagged
            .hints
            .iter()
            .all(|hint| !hint.starts_with("Similar to "))
    );
    assert_ne!(tagged.id, personal.id);
    assert_eq!(rows(&db.store).await, 3);
    db.finish().await;
}

#[tokio::test]
async fn a_save_with_supersedes_gets_no_similar_hint() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let first = save_near(
        &db.store,
        &me,
        note(
            "Deploy from the main branch",
            "Every deploy is cut from main after the checks pass.",
            "docs/release.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &first.id, &basis()).await;
    let mut next = note(
        "Ship releases off main",
        "Deploys are cut from the main branch once checks pass.",
        "docs/runbook.md",
    );
    next.supersedes = Some(first.id.clone());
    let saved = save_near(&db.store, &me, next, &work, Some(near(0.90))).await;
    assert!(!saved.deduplicated);
    assert!(
        saved
            .hints
            .iter()
            .all(|hint| !hint.starts_with("Similar to "))
    );
    assert_ne!(saved.id, first.id);
    assert_eq!(rows(&db.store).await, 2);
    db.finish().await;
}

#[tokio::test]
async fn a_save_with_contradicts_gets_no_similar_hint() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let first = save_near(
        &db.store,
        &me,
        note(
            "Deploy from the main branch",
            "Every deploy is cut from main after the checks pass.",
            "docs/release.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &first.id, &basis()).await;
    let mut next = note(
        "Ship releases off main",
        "Deploys are cut from the main branch once checks pass.",
        "docs/runbook.md",
    );
    next.contradicts = Some(first.id.clone());
    let saved = save_near(&db.store, &me, next, &work, Some(near(0.90))).await;
    assert!(!saved.deduplicated);
    assert!(
        saved
            .hints
            .iter()
            .all(|hint| !hint.starts_with("Similar to "))
    );
    assert_ne!(saved.id, first.id);
    assert_eq!(rows(&db.store).await, 2);
    let links: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM links WHERE relation = 'contradicts' AND source_id = $1 AND target_id = $2",
    )
    .bind(&saved.id)
    .bind(&first.id)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(links, 1);
    db.finish().await;
}

#[tokio::test]
async fn a_distant_memory_inserts_a_new_row() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let first = save_near(
        &db.store,
        &me,
        note(
            "Deploy from the main branch",
            "Every deploy is cut from main after the checks pass.",
            "docs/release.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &first.id, &basis()).await;
    let other = save_near(
        &db.store,
        &me,
        note(
            "Backup the database nightly",
            "A fresh dump is taken every night and kept for a week.",
            "docs/backup.md",
        ),
        &work,
        Some(near(0.80)),
    )
    .await;
    assert!(!other.deduplicated);
    assert!(
        other
            .hints
            .iter()
            .all(|hint| !hint.starts_with("Similar to "))
    );
    assert_ne!(other.id, first.id);
    assert_eq!(rows(&db.store).await, 2);
    assert_eq!(db.store.get(&me, &first.id).await.unwrap().proof_count, 1);
    db.finish().await;
}

fn decision(title: &str, summary: &str) -> cairn_core::memory::SaveInput {
    save_input(serde_json::json!({
        "kind": "decision",
        "title": title,
        "summary": summary,
        "reason": "Chosen in the release review after comparing the options.",
        "fields": {"context": "The release review compared the two options."},
    }))
}

async fn rank(store: &Store, id: &str) -> String {
    sqlx::query_scalar("SELECT rank FROM memories WHERE memory_id = $1")
        .bind(id)
        .fetch_one(store.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_close_project_rule_is_related_and_a_distant_one_is_not() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/related", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let title = "Renew queue claim leases before they expire during the nightly deploy window";
    assert!(title.chars().count() > 60);
    let close = save_near(
        &db.store,
        &me,
        note(
            title,
            "A worker renews its queue claim before the lease runs out.",
            "src/jobs/queue.rs",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &close.id, &near(0.70)).await;
    let far = save_near(
        &db.store,
        &me,
        note(
            "Keep local notes out of the shared project",
            "A personal note stays with its owner and is not a project rule.",
            "docs/notes.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &far.id, &near(0.40)).await;
    let saved = save_near(
        &db.store,
        &me,
        decision(
            "Record the release owner in the runbook",
            "The runbook names one owner for each release before it ships.",
        ),
        &work,
        Some(basis()),
    )
    .await;
    assert!(!saved.deduplicated);
    assert_eq!(saved.status, Status::Active);
    assert_eq!(
        db.store.get(&me, &saved.id).await.unwrap().scope,
        Scope::Project
    );
    assert_eq!(
        db.store.get(&me, &close.id).await.unwrap().scope,
        Scope::Project
    );
    assert!(saved.hints.is_empty(), "{:?}", saved.hints);
    assert_eq!(rank(&db.store, &saved.id).await, "normal");
    assert_eq!(saved.related.len(), 1, "{:?}", saved.related);
    let line = &saved.related[0];
    assert!(
        line.starts_with(&format!("Related rule {} '", close.id)),
        "{line}"
    );
    let quoted = line.split('\'').nth(1).unwrap();
    assert_eq!(quoted.chars().count(), 60);
    assert!(title.starts_with(quoted));
    assert!(line.ends_with("': check it still agrees."), "{line}");
    assert!(!line.contains(&far.id), "{line}");
    assert_eq!(rows(&db.store).await, 3);
    db.finish().await;
}

#[tokio::test]
async fn a_personal_decision_from_another_project_is_not_related() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project_a, _) = db
        .store
        .init_project(&me, "github.com/acme/place-a", None)
        .await
        .unwrap();
    let (project_b, _) = db
        .store
        .init_project(&me, "github.com/acme/place-b", None)
        .await
        .unwrap();
    let mut personal = decision(
        "Record the release owner in the runbook",
        "The runbook names one owner for each release before it ships.",
    );
    personal.scope = Some(Scope::Personal);
    let decision = save_near(
        &db.store,
        &me,
        personal,
        &in_project(&project_a.project_id),
        None,
    )
    .await;
    let applies: bool =
        sqlx::query_scalar("SELECT applies_here FROM memories WHERE memory_id = $1")
            .bind(&decision.id)
            .fetch_one(db.store.pool())
            .await
            .unwrap();
    assert!(applies, "the personal decision applies only in project A");
    embed(&db.store, &decision.id, &near(0.90)).await;
    let fact = |title: &str| {
        save_input(serde_json::json!({
            "kind": "fact",
            "title": title,
            "summary": "Each release names one owner before the deploy starts.",
            "reason": "Chosen in the release review after comparing the options.",
            "fields": {"source": "the release notes"},
        }))
    };
    let elsewhere = save_near(
        &db.store,
        &me,
        fact("Name the release owner from project B"),
        &in_project(&project_b.project_id),
        Some(basis()),
    )
    .await;
    assert!(elsewhere.related.is_empty(), "{:?}", elsewhere.related);
    let here = save_near(
        &db.store,
        &me,
        fact("Name the release owner from project A"),
        &in_project(&project_a.project_id),
        Some(basis()),
    )
    .await;
    assert!(
        here.related.iter().any(|line| line.contains(&decision.id)),
        "{:?}",
        here.related
    );
    db.finish().await;
}

#[tokio::test]
async fn related_lists_the_two_closest_rules_or_decisions() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let near_rule = save_near(
        &db.store,
        &me,
        note(
            "Ship releases off the main branch",
            "Deploys are cut from main once the checks have passed.",
            "docs/release.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &near_rule.id, &near(0.90)).await;
    let mid = save_near(
        &db.store,
        &me,
        decision(
            "Keep the nightly backup window",
            "Backups stay in the nightly window so deploys do not overlap them.",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &mid.id, &near(0.75)).await;
    let low = save_near(
        &db.store,
        &me,
        note(
            "Page the on-call after two failures",
            "Two failed deploys page the on-call instead of retrying again.",
            "docs/oncall.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &low.id, &near(0.65)).await;
    let saved = save_near(
        &db.store,
        &me,
        decision(
            "Name one owner for each release",
            "Each release names one owner before the deploy starts.",
        ),
        &work,
        Some(basis()),
    )
    .await;
    assert!(!saved.deduplicated);
    assert_eq!(saved.related.len(), 2, "{:?}", saved.related);
    assert!(
        saved.related[0].starts_with(&format!("Related rule {} '", near_rule.id)),
        "{:?}",
        saved.related
    );
    assert!(
        saved.related[1].starts_with(&format!("Related decision {} '", mid.id)),
        "{:?}",
        saved.related
    );
    assert!(
        saved.related.iter().all(|line| !line.contains(&low.id)),
        "{:?}",
        saved.related
    );
    db.finish().await;
}

#[tokio::test]
async fn a_chat_save_lists_no_related() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let rule = save_near(
        &db.store,
        &me,
        note(
            "Ship releases off the main branch",
            "Deploys are cut from main once the checks have passed.",
            "docs/release.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &rule.id, &near(0.90)).await;
    let chat: cairn_core::capture::ChatContext = serde_json::from_value(serde_json::json!({
        "platform": "telegram",
        "kind": "dm",
        "chat_id_hash": "b".repeat(64),
    }))
    .unwrap();
    let saved = save_near(
        &db.store,
        &me,
        save_input(serde_json::json!({
            "kind": "fact",
            "title": "Name one owner for each release",
            "summary": "Each release names one owner before the deploy starts.",
            "reason": "Chosen in the release review after comparing the options.",
            "fields": {"source": "the release notes"},
        })),
        &WorkContext {
            chat: Some(chat),
            ..WorkContext::default()
        },
        Some(basis()),
    )
    .await;
    assert!(saved.related.is_empty(), "{:?}", saved.related);
    db.finish().await;
}

#[tokio::test]
async fn a_chat_project_share_lists_no_related() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/chat-share", None)
        .await
        .unwrap();
    let rule = save_near(
        &db.store,
        &me,
        note(
            "Ship releases off the main branch",
            "Deploys are cut from main once the checks have passed.",
            "docs/release.md",
        ),
        &WorkContext::default(),
        None,
    )
    .await;
    embed(&db.store, &rule.id, &near(0.90)).await;
    let chat: cairn_core::capture::ChatContext = serde_json::from_value(serde_json::json!({
        "platform": "telegram",
        "kind": "dm",
        "chat_id_hash": "d".repeat(64),
    }))
    .unwrap();
    let saved = save_near(
        &db.store,
        &me,
        save_input(serde_json::json!({
            "kind": "fact",
            "title": "Name one owner for each release",
            "summary": "Each release names one owner before the deploy starts.",
            "reason": "Chosen in the release review after comparing the options.",
            "fields": {"source": "the release notes"},
        })),
        &WorkContext {
            chat: Some(chat),
            project_id: Some(project.project_id.clone()),
            ..WorkContext::default()
        },
        Some(basis()),
    )
    .await;
    let memory = db.store.get(&me, &saved.id).await.unwrap();
    assert_eq!(memory.scope, Scope::Project);
    assert!(memory.chat_id_hash.is_none());
    assert!(saved.related.is_empty(), "{:?}", saved.related);
    db.finish().await;
}

#[tokio::test]
async fn a_coding_save_never_lists_a_chat_rule() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let chat: cairn_core::capture::ChatContext = serde_json::from_value(serde_json::json!({
        "platform": "telegram",
        "kind": "dm",
        "chat_id_hash": "b".repeat(64),
    }))
    .unwrap();
    let rule = save_near(
        &db.store,
        &me,
        note(
            "Ship releases off the main branch",
            "Deploys are cut from main once the checks have passed.",
            "docs/release.md",
        ),
        &WorkContext {
            chat: Some(chat),
            ..WorkContext::default()
        },
        None,
    )
    .await;
    embed(&db.store, &rule.id, &near(0.90)).await;
    let saved = save_near(
        &db.store,
        &me,
        save_input(serde_json::json!({
            "kind": "fact",
            "scope": "personal",
            "title": "Name one owner for each release",
            "summary": "Each release names one owner before the deploy starts.",
            "reason": "Chosen in the release review after comparing the options.",
            "fields": {"source": "the release notes"},
        })),
        &WorkContext::default(),
        Some(basis()),
    )
    .await;
    assert!(saved.related.is_empty(), "{:?}", saved.related);
    db.finish().await;
}

#[tokio::test]
async fn system_and_handoff_saves_have_no_related() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let rule = save_near(
        &db.store,
        &me,
        note(
            "Deploy from the main branch",
            "Every deploy is cut from main after the checks pass.",
            "docs/release.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &rule.id, &basis()).await;
    let system = db
        .store
        .save_system_with_embedding(
            &me,
            decision(
                "Keep money as integer cents",
                "Invoice totals stay exact when money is integer cents.",
            ),
            &work,
            Some(basis()),
        )
        .await
        .unwrap();
    assert!(!system.deduplicated);
    assert!(system.related.is_empty(), "{:?}", system.related);
    let handoff = db
        .store
        .save_system_with_embedding(
            &me,
            save_input(serde_json::json!({
                "kind": "handoff",
                "title": "Stop after the related check",
                "summary": "The session stopped after checking the related rule.",
                "reason": "The distill job writes the handoff for this checkout.",
                "fields": {"next_steps": ["Check the related rule"]},
            })),
            &work,
            Some(basis()),
        )
        .await
        .unwrap();
    assert!(!handoff.deduplicated);
    assert!(handoff.related.is_empty(), "{:?}", handoff.related);
    db.finish().await;
}

#[tokio::test]
async fn a_save_without_a_vector_has_no_related() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let rule = save_near(
        &db.store,
        &me,
        note(
            "Deploy from the main branch",
            "Every deploy is cut from main after the checks pass.",
            "docs/release.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &rule.id, &basis()).await;
    let saved = save_near(
        &db.store,
        &me,
        decision(
            "Name one owner for each release",
            "Each release names one owner before the deploy starts.",
        ),
        &work,
        None,
    )
    .await;
    assert!(!saved.deduplicated);
    assert_ne!(saved.id, rule.id);
    assert!(saved.related.is_empty(), "{:?}", saved.related);
    db.finish().await;
}

#[tokio::test]
async fn an_exact_duplicate_has_no_similar_hint() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let original = || {
        note(
            "Deploy from the main branch",
            "Every deploy is cut from main after the checks pass.",
            "docs/release.md",
        )
    };
    let first = save_near(&db.store, &me, original(), &work, None).await;
    let other = save_near(
        &db.store,
        &me,
        note(
            "Ship releases off main",
            "Deploys are cut from the main branch once checks pass.",
            "docs/runbook.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &other.id, &basis()).await;
    let duplicate = save_near(&db.store, &me, original(), &work, Some(near(0.90))).await;
    assert!(duplicate.deduplicated);
    assert_eq!(duplicate.id, first.id);
    assert!(duplicate.hints.is_empty(), "{:?}", duplicate.hints);
    assert_eq!(rows(&db.store).await, 2);
    assert_eq!(db.store.get(&me, &first.id).await.unwrap().proof_count, 2);
    db.finish().await;
}

fn status(title: &str, summary: &str, scope: &str) -> cairn_core::memory::SaveInput {
    save_input(serde_json::json!({
        "kind": "status",
        "scope": scope,
        "title": title,
        "summary": summary,
        "reason": "The plan changed after the design review this morning.",
    }))
}

async fn memory_status(store: &Store, id: &str) -> String {
    sqlx::query_scalar("SELECT status FROM memories WHERE memory_id = $1")
        .bind(id)
        .fetch_one(store.pool())
        .await
        .unwrap()
}

async fn supersedes_link(store: &Store, source: &str, target: &str) -> (String, String) {
    sqlx::query_as("SELECT relation, origin FROM links WHERE source_id = $1 AND target_id = $2")
        .bind(source)
        .bind(target)
        .fetch_one(store.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_newer_project_status_supersedes_the_older_one() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/status", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let older = db
        .store
        .save(
            &me,
            status(
                "Alpha plan for this project",
                "The alpha plan is the current project status.",
                "project",
            ),
            &work,
        )
        .await
        .unwrap();
    let newer = db
        .store
        .save(
            &me,
            status(
                "Beta plan for this project",
                "The beta plan replaced the alpha project status.",
                "project",
            ),
            &work,
        )
        .await
        .unwrap();
    assert!(!newer.deduplicated);
    assert_ne!(newer.id, older.id);
    assert_eq!(memory_status(&db.store, &newer.id).await, "active");
    assert_eq!(memory_status(&db.store, &older.id).await, "superseded");
    assert_eq!(
        supersedes_link(&db.store, &newer.id, &older.id).await,
        ("supersedes".to_owned(), "system".to_owned())
    );
    db.finish().await;
}

#[tokio::test]
async fn a_labelled_status_is_superseded_and_its_cause_cleared() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/labelled-status", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let older = db
        .store
        .save(
            &me,
            status(
                "Alpha plan still labelled",
                "The alpha plan is the current project status.",
                "project",
            ),
            &work,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE memories SET stale_cause = 'missing' WHERE memory_id = $1")
        .bind(&older.id)
        .execute(db.store.pool())
        .await
        .unwrap();
    let newer = db
        .store
        .save(
            &me,
            status(
                "Beta plan replaces the label",
                "The beta plan replaced the labelled alpha status.",
                "project",
            ),
            &work,
        )
        .await
        .unwrap();
    assert!(!newer.deduplicated);
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM memories
          WHERE project_id = $1 AND kind = 'status' AND status = 'active'",
    )
    .bind(&project.project_id)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(active, 1);
    assert_eq!(memory_status(&db.store, &newer.id).await, "active");
    let prior: (String, Option<String>) =
        sqlx::query_as("SELECT status, stale_cause FROM memories WHERE memory_id = $1")
            .bind(&older.id)
            .fetch_one(db.store.pool())
            .await
            .unwrap();
    assert_eq!(prior, ("superseded".into(), None));
    assert_eq!(
        supersedes_link(&db.store, &newer.id, &older.id).await,
        ("supersedes".to_owned(), "system".to_owned())
    );
    db.finish().await;
}

/// Poll `pg_stat_activity` until `blocker` is holding a waiter whose `query` matches, or panic.
/// The 10-second bound is the observer in `crates/store/tests/fixes.rs`.
async fn observe_blocked(pool: &sqlx::PgPool, blocker: i32, query: &str, what: &str) -> i32 {
    match tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let pid: Option<i32> = sqlx::query_scalar(query)
                .bind(blocker)
                .fetch_optional(pool)
                .await
                .unwrap();
            if let Some(pid) = pid {
                break pid;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    {
        Ok(pid) => pid,
        Err(_) => panic!("{what}"),
    }
}

/// Hold `SHARE` on `usage` so a save blocks at its usage insert, after it has taken earlier locks.
async fn usage_gate(store: &Store) -> (sqlx::Transaction<'static, sqlx::Postgres>, i32) {
    let mut gate = store.pool().begin().await.unwrap();
    sqlx::query("LOCK TABLE usage IN SHARE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    (gate, pid)
}

#[tokio::test]
async fn two_concurrent_first_statuses_leave_one_active() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/status", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let (gate, gate_pid) = usage_gate(&db.store).await;
    let store_a = db.store.clone();
    let me_a = me.clone();
    let work_a = work.clone();
    let save_a = tokio::spawn(async move {
        store_a
            .save(
                &me_a,
                status(
                    "Alpha plan for this project",
                    "The alpha plan is the current project status.",
                    "project",
                ),
                &work_a,
            )
            .await
    });
    let a_pid = observe_blocked(
        db.store.pool(),
        gate_pid,
        "SELECT pid FROM pg_stat_activity \
          WHERE $1 = ANY(pg_blocking_pids(pid)) \
            AND query LIKE '%INSERT INTO usage (memory_id) VALUES%' \
          LIMIT 1",
        "save A did not reach the usage insert while holding the status lock",
    )
    .await;
    let store_b = db.store.clone();
    let me_b = me.clone();
    let work_b = work.clone();
    let save_b = tokio::spawn(async move {
        store_b
            .save(
                &me_b,
                status(
                    "Beta plan for this project",
                    "The beta plan replaced the alpha project status.",
                    "project",
                ),
                &work_b,
            )
            .await
    });
    observe_blocked(
        db.store.pool(),
        a_pid,
        "SELECT pid FROM pg_stat_activity \
          WHERE wait_event_type = 'Lock' AND wait_event = 'advisory' \
            AND $1 = ANY(pg_blocking_pids(pid)) \
          LIMIT 1",
        "save B did not wait on A's status advisory lock",
    )
    .await;
    gate.rollback().await.unwrap();
    let a = save_a.await.unwrap().unwrap();
    let b = save_b.await.unwrap().unwrap();
    assert_eq!(memory_status(&db.store, &b.id).await, "active");
    assert_eq!(memory_status(&db.store, &a.id).await, "superseded");
    assert_eq!(
        supersedes_link(&db.store, &b.id, &a.id).await,
        ("supersedes".to_owned(), "system".to_owned())
    );
    let edges: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM links WHERE relation = 'supersedes' AND origin = 'system'",
    )
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(edges, 1);
    db.finish().await;
}

#[tokio::test]
async fn concurrent_exact_duplicates_return_one_id() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let fact = || {
        save_input(serde_json::json!({
            "kind": "fact",
            "title": "One shared fact title",
            "summary": "Both saves name the same personal fact.",
            "reason": "the overlap test checks one row"
        }))
    };
    let (gate, gate_pid) = usage_gate(&db.store).await;
    let store_a = db.store.clone();
    let me_a = me.clone();
    let work_a = work.clone();
    let fact_a = fact();
    let save_a = tokio::spawn(async move { store_a.save(&me_a, fact_a, &work_a).await });
    let a_pid = observe_blocked(
        db.store.pool(),
        gate_pid,
        "SELECT pid FROM pg_stat_activity \
          WHERE $1 = ANY(pg_blocking_pids(pid)) \
            AND query LIKE '%INSERT INTO usage (memory_id) VALUES%' \
          LIMIT 1",
        "save A did not reach the usage insert",
    )
    .await;
    let store_b = db.store.clone();
    let me_b = me.clone();
    let work_b = work.clone();
    let fact_b = fact();
    let save_b = tokio::spawn(async move { store_b.save(&me_b, fact_b, &work_b).await });
    observe_blocked(
        db.store.pool(),
        a_pid,
        "SELECT pid FROM pg_stat_activity \
          WHERE $1 = ANY(pg_blocking_pids(pid)) \
            AND query LIKE '%INSERT INTO memories%' \
            AND query LIKE '%ON CONFLICT%' \
          LIMIT 1",
        "save B did not wait on A's transaction at INSERT ON CONFLICT",
    )
    .await;
    gate.rollback().await.unwrap();
    let a = save_a.await.unwrap().unwrap();
    let b = save_b.await.unwrap().unwrap();
    assert_eq!(a.id, b.id);
    assert!(
        !a.deduplicated && b.deduplicated,
        "the gated insert is new and the waiter is the duplicate: {a:?} {b:?}"
    );
    assert_eq!(rows(&db.store).await, 1);
    let usage: i64 = sqlx::query_scalar("SELECT count(*) FROM usage WHERE memory_id = $1")
        .bind(&a.id)
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    assert_eq!(usage, 1);
    let embed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = 'embed' AND job_key = $1")
            .bind(&a.id)
            .fetch_one(db.store.pool())
            .await
            .unwrap();
    assert_eq!(embed, 1);
    db.finish().await;
}

#[tokio::test]
async fn rejected_correction_rolls_back() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let first = db
        .store
        .save(&me, rule("rule a text"), &work)
        .await
        .unwrap();
    let mut next = rule("rule b text");
    next.supersedes = Some(first.id.clone());
    let second = db.store.save(&me, next, &work).await.unwrap();
    let before_rows: Vec<(String, String, String)> =
        sqlx::query_as("SELECT memory_id, status, identity_hash FROM memories ORDER BY memory_id")
            .fetch_all(db.store.pool())
            .await
            .unwrap();
    let before_links: i64 = sqlx::query_scalar("SELECT count(*) FROM links")
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    let before_jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs")
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    let mut back = rule("rule a text");
    back.supersedes = Some(second.id.clone());
    let err = db.store.save(&me, back, &work).await.unwrap_err();
    let StoreError::Validation(message) = err else {
        panic!("expected validation, got {err}");
    };
    assert!(
        message.contains("older version that was already replaced"),
        "{message}"
    );
    let after_rows: Vec<(String, String, String)> =
        sqlx::query_as("SELECT memory_id, status, identity_hash FROM memories ORDER BY memory_id")
            .fetch_all(db.store.pool())
            .await
            .unwrap();
    let after_links: i64 = sqlx::query_scalar("SELECT count(*) FROM links")
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    let after_jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs")
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    assert_eq!(after_rows, before_rows);
    assert_eq!(after_links, before_links);
    assert_eq!(after_jobs, before_jobs);
    db.finish().await;
}

#[tokio::test]
async fn unchanged_correction_returns_original_and_changed_detail_creates_successor() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let mut first = rule("same rule");
    first.detail = Some("the stored longer note".into());
    let old = db.store.save(&me, first, &work).await.unwrap();
    let mut same = rule("same rule");
    same.detail = Some("the stored longer note".into());
    same.supersedes = Some(old.id.clone());
    let unchanged = db.store.save(&me, same, &work).await.unwrap();
    assert!(unchanged.deduplicated);
    assert_eq!(unchanged.id, old.id);
    assert_eq!(rows(&db.store).await, 1);
    let kept = db.store.get(&me, &old.id).await.unwrap();
    assert_eq!(kept.status, Status::Active);
    assert_eq!(kept.detail, "the stored longer note");
    assert!(kept.links.is_empty());

    let mut changed = rule("same rule");
    changed.detail = Some("the longer note is new".into());
    changed.supersedes = Some(old.id.clone());
    let successor = db.store.save(&me, changed, &work).await.unwrap();
    assert!(!successor.deduplicated);
    assert_ne!(successor.id, old.id);
    let new_row = db.store.get(&me, &successor.id).await.unwrap();
    assert_eq!(new_row.status, Status::Active);
    assert_eq!(new_row.detail, "the longer note is new");
    let retired = db.store.get(&me, &old.id).await.unwrap();
    assert_eq!(retired.status, Status::Superseded);
    assert_eq!(retired.detail, "the stored longer note");
    assert_eq!(supersedes_links(&db, &successor.id, &old.id).await, 1);

    let mut other = rule("other rule");
    other.detail = Some("detail that was omitted".into());
    let kept_detail = db.store.save(&me, other, &work).await.unwrap();
    let mut reason_only = rule("other rule");
    reason_only.reason = "the first reason was wrong".into();
    reason_only.supersedes = Some(kept_detail.id.clone());
    let omitted = db.store.save(&me, reason_only, &work).await.unwrap();
    assert!(!omitted.deduplicated);
    assert_ne!(omitted.id, kept_detail.id);
    assert_eq!(
        db.store.get(&me, &omitted.id).await.unwrap().detail,
        "detail that was omitted"
    );
    assert_eq!(
        db.store.get(&me, &kept_detail.id).await.unwrap().detail,
        "detail that was omitted"
    );
    db.finish().await;
}

#[tokio::test]
async fn a_similar_hint_is_advisory_only() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let first = save_near(
        &db.store,
        &me,
        note(
            "Deploy from the main branch",
            "Every deploy is cut from main after the checks pass.",
            "docs/release.md",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &first.id, &basis()).await;
    let rank_before = rank(&db.store, &first.id).await;
    let proof_before = db.store.get(&me, &first.id).await.unwrap().proof_count;
    let again = save_near(
        &db.store,
        &me,
        note(
            "Ship releases off main",
            "Deploys are cut from the main branch once checks pass.",
            "docs/runbook.md",
        ),
        &work,
        Some(near(0.90)),
    )
    .await;
    assert_ne!(again.id, first.id);
    assert!(!again.deduplicated);
    let id = &first.id;
    assert_eq!(
        again.hints,
        [format!(
            "Similar to {id} 'Deploy from the main branch': if this is the same lesson, save again with supersedes={id}; otherwise keep both."
        )]
    );
    assert_eq!(rows(&db.store).await, 2);
    assert_eq!(memory_status(&db.store, &first.id).await, "active");
    assert_eq!(memory_status(&db.store, &again.id).await, "active");
    assert_eq!(rank(&db.store, &first.id).await, rank_before);
    assert_eq!(rank(&db.store, &again.id).await, "normal");
    assert_eq!(
        db.store.get(&me, &first.id).await.unwrap().proof_count,
        proof_before
    );
    let linked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM links WHERE relation = 'supersedes' AND source_id = ANY($1) AND target_id = ANY($1)",
    )
    .bind(vec![first.id.clone(), again.id.clone()])
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(linked, 0);
    db.finish().await;
}

fn is_stale_version(error: &StoreError) -> bool {
    matches!(
        error,
        StoreError::Conflict(message) if message.contains("no longer the current version")
    )
}

fn is_rewrite_conflict(error: &StoreError) -> bool {
    match error {
        StoreError::Conflict(message) => {
            message.contains("no longer the current version")
                || message == "this memory changed at the same time; rewrite it again"
                || message == "rewrite the current version"
        }
        _ => false,
    }
}

#[tokio::test]
async fn a_status_correction_and_a_status_save_do_not_deadlock() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let mut both = 0;
    let mut save_only = 0;
    for n in 0..20 {
        let (project, _) = db
            .store
            .init_project(&me, &format!("github.com/acme/status-n1-{n}"), None)
            .await
            .unwrap();
        let work = in_project(&project.project_id);
        let older = db
            .store
            .save(
                &me,
                status(
                    "Alpha plan for this project",
                    "The alpha plan is the current project status.",
                    "project",
                ),
                &work,
            )
            .await
            .unwrap();
        let mut correction = status(
            "Gamma plan for this project",
            "The gamma plan replaced the alpha project status.",
            "project",
        );
        correction.supersedes = Some(older.id);
        let (plain, corrected) = tokio::join!(
            db.store.save(
                &me,
                status(
                    "Beta plan for this project",
                    "The beta plan replaced the alpha project status.",
                    "project",
                ),
                &work,
            ),
            db.store.save(&me, correction, &work),
        );
        assert!(plain.is_ok(), "status save must succeed: {plain:?}");
        match &corrected {
            Ok(_) => both += 1,
            Err(error) if is_stale_version(error) => save_only += 1,
            Err(error) => panic!("status correction: {error}"),
        }
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM memories
              WHERE project_id = $1 AND kind = 'status' AND status = 'active'",
        )
        .bind(&project.project_id)
        .fetch_one(db.store.pool())
        .await
        .unwrap();
        assert_eq!(active, 1, "iteration {n}");
    }
    eprintln!("n1 winners over 20 runs: both={both} save_only={save_only}");
    assert_eq!(both + save_only, 20);
    db.finish().await;
}

#[tokio::test]
async fn an_admin_rewrite_and_a_status_correction_do_not_deadlock() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let mut both = 0;
    let mut rewrite_only = 0;
    let mut correction_only = 0;
    for n in 0..20 {
        let (project, _) = db
            .store
            .init_project(&me, &format!("github.com/acme/status-n4-{n}"), None)
            .await
            .unwrap();
        let work = in_project(&project.project_id);
        let older = db
            .store
            .save(
                &me,
                status(
                    "Alpha plan for this project",
                    "The alpha plan is the current project status.",
                    "project",
                ),
                &work,
            )
            .await
            .unwrap();
        let mut correction = status(
            "Gamma plan for this project",
            "The gamma plan replaced the alpha project status.",
            "project",
        );
        correction.supersedes = Some(older.id.clone());
        let (rewritten, corrected) = tokio::join!(
            db.store.rewrite_memory(
                &me,
                &older.id,
                RewriteText {
                    title: "Beta plan rewritten by an admin".into(),
                    summary: "The admin rewrite replaced the alpha project status.".into(),
                    reason: "The plan changed after the design review this morning.".into(),
                    fields: None,
                    detail: None,
                },
            ),
            db.store.save(&me, correction, &work),
        );
        match (&rewritten, &corrected) {
            (Ok(_), Ok(_)) => both += 1,
            (Ok(_), Err(error)) if is_rewrite_conflict(error) => rewrite_only += 1,
            (Err(error), Ok(_)) if is_rewrite_conflict(error) => correction_only += 1,
            _ => panic!("iteration {n}: rewrite={rewritten:?} correction={corrected:?}"),
        }
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM memories
              WHERE project_id = $1 AND kind = 'status' AND status = 'active'",
        )
        .bind(&project.project_id)
        .fetch_one(db.store.pool())
        .await
        .unwrap();
        assert_eq!(active, 1, "iteration {n}");
    }
    eprintln!(
        "n4 winners over 20 runs: both={both} rewrite_only={rewrite_only} correction_only={correction_only}"
    );
    assert_eq!(both + rewrite_only + correction_only, 20);
    db.finish().await;
}

#[tokio::test]
async fn an_old_version_rewrite_and_a_correction_of_its_head_do_not_deadlock() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let mut both = 0;
    let mut rewrite_only = 0;
    let mut correction_only = 0;
    for n in 0..20 {
        let (project, _) = db
            .store
            .init_project(&me, &format!("github.com/acme/status-n4-old-{n}"), None)
            .await
            .unwrap();
        let personal_title = format!("Private plan {n} for this person");
        let personal_summary = format!("The private plan {n} is this person's own status.");
        let personal = db
            .store
            .save(
                &me,
                status(&personal_title, &personal_summary, "personal"),
                &WorkContext::default(),
            )
            .await
            .unwrap();
        let (personal_scope, personal_project): (String, Option<String>) =
            sqlx::query_as("SELECT scope, project_id FROM memories WHERE memory_id = $1")
                .bind(&personal.id)
                .fetch_one(db.store.pool())
                .await
                .unwrap();
        assert_eq!(personal_scope, "personal");
        assert!(personal_project.is_none(), "iteration {n}: P has a project");
        let shared_title = format!("Shared plan {n} for this project");
        let shared_summary = format!("The shared plan {n} replaced the private status.");
        let mut successor = status(&shared_title, &shared_summary, "project");
        successor.supersedes = Some(personal.id.clone());
        let work = in_project(&project.project_id);
        let head = db
            .store
            .save(&me, successor, &work)
            .await
            .expect("a project status may supersede the owner's personal status");
        assert!(!head.deduplicated);
        assert_eq!(memory_status(&db.store, &personal.id).await, "superseded");
        assert_eq!(memory_status(&db.store, &head.id).await, "active");
        let (head_scope, head_project): (String, Option<String>) =
            sqlx::query_as("SELECT scope, project_id FROM memories WHERE memory_id = $1")
                .bind(&head.id)
                .fetch_one(db.store.pool())
                .await
                .unwrap();
        assert_eq!(head_scope, "project");
        assert_eq!(head_project.as_deref(), Some(project.project_id.as_str()));
        let mut correction = status(
            &format!("Gamma plan {n} for this project"),
            &format!("The gamma plan {n} replaced the shared project status."),
            "project",
        );
        correction.supersedes = Some(head.id.clone());
        let (rewritten, corrected) = tokio::join!(
            db.store.rewrite_memory(
                &me,
                &personal.id,
                RewriteText {
                    title: format!("Beta plan {n} rewritten by an admin"),
                    summary: format!("The admin rewrite {n} replaced the shared project status."),
                    reason: "The plan changed after the design review this morning.".into(),
                    fields: None,
                    detail: None,
                },
            ),
            db.store.save(&me, correction, &work),
        );
        match (&rewritten, &corrected) {
            (Ok(_), Ok(_)) => both += 1,
            (Ok(_), Err(error)) if is_rewrite_conflict(error) => rewrite_only += 1,
            (Err(error), Ok(_)) if is_rewrite_conflict(error) => correction_only += 1,
            _ => panic!("iteration {n}: rewrite={rewritten:?} correction={corrected:?}"),
        }
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM memories
              WHERE project_id = $1 AND scope = 'project' AND kind = 'status' AND status = 'active'
                AND chat_id_hash IS NULL",
        )
        .bind(&project.project_id)
        .fetch_one(db.store.pool())
        .await
        .unwrap();
        assert_eq!(active, 1, "iteration {n}");
    }
    eprintln!(
        "old-version n4 winners over 20 runs: both={both} rewrite_only={rewrite_only} correction_only={correction_only}"
    );
    assert_eq!(both + rewrite_only + correction_only, 20);
    db.finish().await;
}

#[tokio::test]
async fn a_cross_scope_correction_and_an_archive_do_not_deadlock() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let mut saved_ok = 0;
    let mut archived_conflict = 0;
    let mut not_found = 0;
    let mut handoff_forgotten = 0;
    let mut handoff_superseded = 0;
    for n in 0..20 {
        let name = format!("E2E Cross scope {n}");
        let (project, _) = db
            .store
            .init_project(&me, &format!("github.com/acme/e2e-cross-{n}"), Some(&name))
            .await
            .unwrap();
        assert!(project.is_test, "{}", project.name);
        let work = in_project(&project.project_id);
        let handoff = db
            .store
            .save_system_with_embedding(
                &me,
                save_input(serde_json::json!({
                    "kind": "handoff",
                    "scope": "project",
                    "title": "Stop after the archive check",
                    "summary": "The session stopped after writing the project handoff.",
                    "reason": "The distill job writes the handoff for this checkout.",
                    "fields": {"next_steps": ["Archive the test project"]},
                })),
                &work,
                None,
            )
            .await
            .unwrap();
        let mut personal = save_input(serde_json::json!({
            "kind": "fact",
            "scope": "personal",
            "title": "The handoff moved to a personal fact",
            "summary": "The owner kept the handoff text as a personal fact.",
            "reason": "The project is about to be archived after this session.",
        }));
        personal.supersedes = Some(handoff.id.clone());
        let (saved, archived) = tokio::join!(
            db.store.save(&me, personal, &work),
            db.store
                .set_project_archived(&me, false, &project.project_id, true),
        );
        assert!(archived.is_ok(), "archive must succeed: {archived:?}");
        match &saved {
            Ok(_) => saved_ok += 1,
            Err(StoreError::Conflict(message)) if message.contains("is archived") => {
                archived_conflict += 1;
            }
            Err(StoreError::NotFound(message)) if message == &format!("memory {}", handoff.id) => {
                not_found += 1;
            }
            Err(error) => panic!("personal correction: {error}"),
        }
        let project_archived: bool = sqlx::query_scalar(
            "SELECT archived_at IS NOT NULL FROM projects WHERE project_id = $1",
        )
        .bind(&project.project_id)
        .fetch_one(db.store.pool())
        .await
        .unwrap();
        assert!(project_archived, "iteration {n}");
        match memory_status(&db.store, &handoff.id).await.as_str() {
            "forgotten" => handoff_forgotten += 1,
            "superseded" => handoff_superseded += 1,
            other => panic!("iteration {n}: handoff status {other}"),
        }
    }
    eprintln!(
        "n2 winners over 20 runs: saved_ok={saved_ok} archived_conflict={archived_conflict} not_found={not_found} handoff_forgotten={handoff_forgotten} handoff_superseded={handoff_superseded}"
    );
    assert_eq!(saved_ok + archived_conflict + not_found, 20);
    assert_eq!(handoff_forgotten + handoff_superseded, 20);
    db.finish().await;
}

#[tokio::test]
async fn personal_and_project_status_do_not_supersede_each_other() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/status", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let project_status = db
        .store
        .save(
            &me,
            status(
                "Shared plan for this project",
                "The shared plan is the project status for everyone.",
                "project",
            ),
            &work,
        )
        .await
        .unwrap();
    let personal_status = db
        .store
        .save(
            &me,
            status(
                "Private plan for this person",
                "The private plan is this person's own status.",
                "personal",
            ),
            &work,
        )
        .await
        .unwrap();
    assert_eq!(
        memory_status(&db.store, &project_status.id).await,
        "active",
        "a personal status does not supersede the project status"
    );
    assert_eq!(
        memory_status(&db.store, &personal_status.id).await,
        "active"
    );
    let newer_project = db
        .store
        .save(
            &me,
            status(
                "Updated shared plan for this project",
                "The shared plan moved ahead for the whole project.",
                "project",
            ),
            &work,
        )
        .await
        .unwrap();
    assert_eq!(memory_status(&db.store, &newer_project.id).await, "active");
    assert_eq!(
        memory_status(&db.store, &project_status.id).await,
        "superseded"
    );
    assert_eq!(
        memory_status(&db.store, &personal_status.id).await,
        "active",
        "a project status does not supersede the personal status"
    );
    db.finish().await;
}

#[tokio::test]
async fn personal_statuses_of_different_people_do_not_supersede() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let ann = db.person("ann").await;
    let bo = db.person("bo").await;
    let (project, _) = db
        .store
        .init_project(&ann, "github.com/acme/status", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let ann_status = db
        .store
        .save(
            &ann,
            status(
                "Ann plan for this project",
                "Ann keeps a personal plan beside the project.",
                "personal",
            ),
            &work,
        )
        .await
        .unwrap();
    let bo_status = db
        .store
        .save(
            &bo,
            status(
                "Bo plan for this project",
                "Bo keeps a different personal plan beside the project.",
                "personal",
            ),
            &work,
        )
        .await
        .unwrap();
    assert_eq!(memory_status(&db.store, &ann_status.id).await, "active");
    assert_eq!(memory_status(&db.store, &bo_status.id).await, "active");
    db.finish().await;
}

#[tokio::test]
async fn a_near_project_status_inserts_a_new_row_and_supersedes() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/status", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let first = save_near(
        &db.store,
        &me,
        status(
            "Vector plan for this project",
            "The first plan is stored with a hand-made vector.",
            "project",
        ),
        &work,
        None,
    )
    .await;
    embed(&db.store, &first.id, &basis()).await;
    let second = save_near(
        &db.store,
        &me,
        status(
            "Revised vector plan for this project",
            "The second plan is close in meaning and still a new row.",
            "project",
        ),
        &work,
        Some(near(0.95)),
    )
    .await;
    assert!(!second.deduplicated);
    assert_ne!(second.id, first.id);
    assert_eq!(rows(&db.store).await, 2);
    assert_eq!(memory_status(&db.store, &second.id).await, "active");
    assert_eq!(memory_status(&db.store, &first.id).await, "superseded");
    assert_eq!(
        supersedes_link(&db.store, &second.id, &first.id).await,
        ("supersedes".to_owned(), "system".to_owned())
    );
    db.finish().await;
}

#[tokio::test]
async fn applies_here_is_true_only_for_a_personal_gotcha_saved_in_a_project() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("applies-save").await;
    let (project, _) = db
        .store
        .init_project(&me, "local:applies-save", Some("Applies"))
        .await
        .unwrap();
    let gotcha = |title: &str| {
        save_input(serde_json::json!({
            "kind": "gotcha",
            "scope": "personal",
            "title": title,
            "summary": "The row records whether this personal gotcha applies only here.",
            "reason": "because the test needs one",
            "fields": {
                "symptom": "the flag is wrong",
                "cause": "the save did not set applies_here",
                "fix": "Set applies_here from the scope, project and kind."
            }
        }))
    };
    let saved = db
        .store
        .save(
            &me,
            gotcha("Personal gotcha saved in a project"),
            &in_project(&project.project_id),
        )
        .await
        .unwrap();
    let rule = db
        .store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "rule",
                "scope": "personal",
                "title": "Personal rule saved in a project",
                "summary": "A personal rule saved in a project still applies everywhere.",
                "reason": "because the test needs one"
            })),
            &in_project(&project.project_id),
        )
        .await
        .unwrap();
    let unscoped = db
        .store
        .save(
            &me,
            gotcha("Personal gotcha saved with no project"),
            &WorkContext::default(),
        )
        .await
        .unwrap();
    let applies = async |id| {
        sqlx::query_scalar::<_, bool>("SELECT applies_here FROM memories WHERE memory_id = $1")
            .bind(id)
            .fetch_one(db.store.pool())
            .await
            .unwrap()
    };
    assert!(applies(saved.id).await);
    assert!(!applies(rule.id).await);
    assert!(!applies(unscoped.id).await);
    db.finish().await;
}

fn library(title: &str, summary: &str) -> cairn_core::memory::SaveInput {
    let mut input = save_input(serde_json::json!({
        "kind": "fact",
        "title": title,
        "summary": summary,
        "reason": "The guard checks this text before a global save is stored."
    }));
    input.scope = Some(Scope::Global);
    input
}

#[tokio::test]
async fn an_agent_global_save_cannot_name_a_path_or_a_project() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("library").await;
    let work = WorkContext::default();
    let message = |error: StoreError| match error {
        StoreError::Validation(message) => message,
        other => panic!("expected validation, got {other}"),
    };
    let path = db
        .store
        .save(
            &me,
            library(
                "Run the store memory test",
                "Run crates/store/tests/memory.rs first",
            ),
            &work,
        )
        .await
        .unwrap_err();
    let path = message(path);
    assert!(path.contains("Library entries must not name"), "{path}");

    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/widgets", Some("Widget Bench"))
        .await
        .unwrap();
    assert_eq!(project.name, "Widget Bench");
    let named = db
        .store
        .save(
            &me,
            library(
                "Widget Bench keeps claims short",
                "A short claim lease is enough for this queue.",
            ),
            &work,
        )
        .await
        .unwrap_err();
    let named = message(named);
    assert!(named.contains("Library entries must not name"), "{named}");

    let saved = db
        .store
        .save(
            &me,
            library(
                "Prefer SKIP LOCKED for job queues",
                "Workers claim queued jobs without waiting on a locked row.",
            ),
            &work,
        )
        .await
        .unwrap();
    assert!(!saved.deduplicated);
    let memory = db.store.get(&me, &saved.id).await.unwrap();
    assert_eq!(memory.scope, Scope::Global);
    assert_eq!(memory.trust().0.as_str(), "new");
    assert_eq!(rank(&db.store, &saved.id).await, "candidate");

    let other = db.person("other").await;
    let (secret, _) = db
        .store
        .init_project(
            &other,
            "github.com/acme/secret",
            Some("Secret Acquisition Plan"),
        )
        .await
        .unwrap();
    assert_eq!(secret.name, "Secret Acquisition Plan");
    let named_by_other = db
        .store
        .save(
            &me,
            library(
                "Keep acquisition notes short",
                "Secret Acquisition Plan is a phrase this caller may store.",
            ),
            &work,
        )
        .await
        .unwrap();
    assert!(!named_by_other.deduplicated);
    db.finish().await;
}

#[tokio::test]
async fn a_library_save_rejects_a_repo_file_in_evidence() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("library-evidence").await;
    let mut input = library(
        "Prefer SKIP LOCKED for job queues",
        "Workers claim queued jobs without waiting on a locked row.",
    );
    input.evidence = vec!["src/private/payroll.rs:12".into()];
    let error = db
        .store
        .save(&me, input, &WorkContext::default())
        .await
        .unwrap_err();
    let message = match error {
        StoreError::Validation(message) => message,
        other => panic!("expected validation, got {other}"),
    };
    assert!(
        message.contains("Library entries must not name"),
        "{message}"
    );
    db.finish().await;
}

#[tokio::test]
async fn a_library_save_drops_the_checkout() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("library-checkout").await;
    let work = WorkContext {
        repository: Some("github.com/acme/private-payroll".into()),
        branch: Some("secret-comp".into()),
        worktree: Some("/Users/me/src/private/payroll.rs".into()),
        commit: Some("abc123dead".into()),
        ..WorkContext::default()
    };
    let saved = db
        .store
        .save(
            &me,
            library(
                "Prefer SKIP LOCKED for job queues",
                "Workers claim queued jobs without waiting on a locked row.",
            ),
            &work,
        )
        .await
        .unwrap();
    let checkout: (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT repo, repo_branch, repo_worktree, repo_commit FROM memories WHERE memory_id = $1",
    )
    .bind(&saved.id)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(checkout, (None, None, None, None));
    let leaked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM entities WHERE memory_id = $1 AND kind IN ('file', 'repo')",
    )
    .bind(&saved.id)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(leaked, 0);
    db.finish().await;
}

#[tokio::test]
async fn a_new_save_suggests_sharing_only_for_a_general_agent_fact() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("suggest").await;
    let work = WorkContext::default();
    let fact = |title: &str, summary: &str| {
        save_input(serde_json::json!({
            "kind": "fact",
            "title": title,
            "summary": summary,
            "reason": "The suggestion is checked on this new personal fact."
        }))
    };
    let saved = db
        .store
        .save(
            &me,
            fact(
                "Prefer SKIP LOCKED for job queues",
                "Workers claim queued jobs without waiting on a locked row.",
            ),
            &work,
        )
        .await
        .unwrap();
    let suggest = saved.suggest.as_deref().expect("a general fact suggests");
    assert!(
        suggest.contains(&format!("scope global and supersedes={}", saved.id)),
        "{suggest}"
    );

    let path = db
        .store
        .save(
            &me,
            fact(
                "Repo file in a personal fact",
                "Edit crates/store/src/memory.rs to fix it before sharing.",
            ),
            &work,
        )
        .await
        .unwrap();
    assert!(path.suggest.is_none(), "{:?}", path.suggest);

    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/widgets", Some("Widget Bench"))
        .await
        .unwrap();
    let mut project_fact = fact(
        "Claim queued jobs with SKIP LOCKED",
        "A project fact stays with the project that already holds it.",
    );
    project_fact.scope = Some(Scope::Project);
    let project_saved = db
        .store
        .save(&me, project_fact, &in_project(&project.project_id))
        .await
        .unwrap();
    assert!(
        project_saved.suggest.is_none(),
        "{:?}",
        project_saved.suggest
    );

    let rule = db
        .store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "rule",
                "scope": "personal",
                "title": "Keep personal rules with the person",
                "summary": "A personal rule is not offered to the Library.",
                "reason": "The suggestion is only for a gotcha, fact or procedure."
            })),
            &work,
        )
        .await
        .unwrap();
    assert!(rule.suggest.is_none(), "{:?}", rule.suggest);

    let system = db
        .store
        .save_system_with_embedding(
            &me,
            fact(
                "Prefer advisory locks for schedulers",
                "A scheduler claims work with an advisory lock instead of a row lock.",
            ),
            &work,
            None,
        )
        .await
        .unwrap();
    assert!(system.suggest.is_none(), "{:?}", system.suggest);

    let chat: cairn_core::capture::ChatContext = serde_json::from_value(serde_json::json!({
        "platform": "telegram",
        "kind": "dm",
        "chat_id_hash": "c".repeat(64),
    }))
    .unwrap();
    let chat_saved = db
        .store
        .save(
            &me,
            fact(
                "Widget Bench claims jobs with SKIP LOCKED",
                "Workers on Widget Bench claim queued jobs without waiting on a locked row.",
            ),
            &WorkContext {
                chat: Some(chat),
                ..WorkContext::default()
            },
        )
        .await
        .unwrap();
    assert!(chat_saved.suggest.is_none(), "{:?}", chat_saved.suggest);
    db.finish().await;
}

#[tokio::test]
async fn another_teams_project_name_does_not_change_the_share_suggestion() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("suggest-own").await;
    let other = db.person("suggest-other").await;
    db.store
        .init_project(
            &other,
            "github.com/rival/secret-plan",
            Some("Secret Acquisition Plan"),
        )
        .await
        .unwrap();
    let saved = db
        .store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "fact",
                "title": "Secret Acquisition Plan meetings run on Fridays",
                "summary": "Meetings named Secret Acquisition Plan are held on Fridays.",
                "reason": "Another team's project name must not change this reply."
            })),
            &WorkContext::default(),
        )
        .await
        .unwrap();
    // Not a member of that project, so its name is not checked and the offer stays.
    assert!(saved.suggest.is_some(), "{:?}", saved.suggest);
    db.finish().await;
}

/// A gotcha with no fields and a rule with a short reason are advice only: normal rank, so a file
/// topic push and the session brief carry them.
#[tokio::test]
async fn advice_hints_do_not_hide_a_note_from_the_file_topic_or_the_brief() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("advice").await;
    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/advice", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let gotcha = db
        .store
        .save_from(
            &me,
            save_input(serde_json::json!({
                "kind": "gotcha", "title": "Queue workers stall on a full disk",
                "summary": "Workers stop claiming jobs once the disk is full.",
                "reason": "Seen twice in production before the alert existed.",
                "evidence": ["src/queue.py"],
            })),
            &work,
            None,
        )
        .await
        .unwrap();
    let rule = db
        .store
        .save_from(
            &me,
            save_input(serde_json::json!({
                "kind": "rule", "title": "Never retry a billing webhook inline",
                "summary": "Billing webhooks are retried by the queue, not by the handler.",
                "reason": "User asked.",
            })),
            &work,
            None,
        )
        .await
        .unwrap();
    assert!(!gotcha.hints.is_empty() && !rule.hints.is_empty());
    assert!(gotcha.not_shown.is_none() && rule.not_shown.is_none());
    assert_eq!(rank(&db.store, &gotcha.id).await, "normal");
    assert_eq!(rank(&db.store, &rule.id).await, "normal");
    let topic = db
        .store
        .topic_in(&me, "src/queue.py", &work, Some("advice-topic"), None)
        .await
        .unwrap();
    assert_eq!(topic.memory_ids, std::slice::from_ref(&gotcha.id));
    let brief = db
        .store
        .brief(
            &me,
            &work,
            Some("advice-brief"),
            cairn_core::retrieve::brief::BriefBudget::Extended,
        )
        .await
        .unwrap();
    assert!(brief.memory_ids.contains(&rule.id), "{}", brief.text);
    db.finish().await;
}

#[tokio::test]
async fn brief_orders_same_second_rules_by_their_full_update_time() {
    use cairn_core::retrieve::brief::BriefBudget;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let owner = db.person("same-second-rules").await;
    let work = WorkContext::default();
    let mut ids = Vec::new();
    for (title, summary) in [
        (
            "Walk through the restore drill",
            "Restore from an isolated copy of the backup each week.",
        ),
        (
            "File invoices by customer",
            "Sort invoices into the customer folder before closing.",
        ),
        (
            "Label crates by arrival date",
            "Write the date on every crate at the loading dock.",
        ),
    ] {
        let saved = db
            .store
            .save(
                &owner,
                save_input(serde_json::json!({
                    "kind": "rule", "scope": "personal", "title": title, "summary": summary,
                    "reason": "The owner confirmed this procedure during an audit.",
                })),
                &work,
            )
            .await
            .unwrap();
        ids.push(saved.id);
    }
    ids.sort();
    for (offset, id) in ids.iter().enumerate() {
        sqlx::query(
            "UPDATE memories SET updated_at = TIMESTAMPTZ '2026-12-01 12:00:00+00'
                + $2 * interval '1 microsecond' WHERE memory_id = $1",
        )
        .bind(id)
        .bind(offset as i32)
        .execute(db.store.pool())
        .await
        .unwrap();
    }
    ids.reverse();
    for budget in [BriefBudget::Extended, BriefBudget::RulesSpace] {
        let brief = db.store.brief(&owner, &work, None, budget).await.unwrap();
        assert_eq!(brief.memory_ids, ids, "{}", brief.text);
    }
    db.finish().await;
}

/// A historical project save without a chat marker can be proven non-chat if it predates chat support.
#[tokio::test]
async fn the_recheck_does_not_guess_from_the_devices_latest_agent() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("recheck-hermes").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/recheck-hermes", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    for (device, agent) in [("hermes-dev", "hermes"), ("claude-dev", "claude")] {
        sqlx::query(
            "INSERT INTO devices (device_id,person_id,name,token_hash,agent) VALUES ($1,$2,$1,$1,$3)",
        )
        .bind(device)
        .bind(&me)
        .bind(agent)
        .execute(store.pool())
        .await
        .unwrap();
    }
    let mut ids = Vec::new();
    for (device, title) in [
        ("hermes-dev", "Never retry a billing webhook inline"),
        ("claude-dev", "Never retry a refund webhook inline"),
    ] {
        let id = store
            .save_from(
                &me,
                save_input(serde_json::json!({
                    "kind": "rule", "title": title,
                    "summary": "Webhooks are retried by the queue, not by the handler.",
                    "reason": "User asked.",
                })),
                &work,
                Some(device),
            )
            .await
            .unwrap()
            .id;
        // What 0.1.19 did: any hint made the note a candidate.
        sqlx::query("UPDATE memories SET rank = 'candidate' WHERE memory_id = $1")
            .bind(&id)
            .execute(store.pool())
            .await
            .unwrap();
        ids.push(id);
    }
    sqlx::query(
        "UPDATE memories SET created_at = (SELECT applied_at - interval '1 second'
           FROM schema_version WHERE version = '0023_hermes_chat') WHERE memory_id = $1",
    )
    .bind(&ids[0])
    .execute(store.pool())
    .await
    .unwrap();
    // The pre-chat note is eligible even though the last request from its device used Hermes.
    assert_eq!(
        store.recheck_hidden_agent_notes().await.unwrap(),
        Some((1, 1, 1))
    );
    assert_eq!(rank(store, &ids[0]).await, "normal");
    assert_eq!(rank(store, &ids[1]).await, "candidate");
    db.finish().await;
}

/// Recorded origin decides which project candidates to check on a shared device.
#[tokio::test]
async fn the_recheck_uses_the_saved_chat_kind_on_a_shared_device() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("recheck-group").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/recheck-group", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    for (device, agent) in [("shared-dev", "hermes"), ("plain-dev", "claude")] {
        sqlx::query(
            "INSERT INTO devices (device_id,person_id,name,token_hash,agent) VALUES ($1,$2,$1,$1,$3)",
        )
        .bind(device)
        .bind(&me)
        .bind(agent)
        .execute(store.pool())
        .await
        .unwrap();
    }
    let chat: cairn_core::capture::ChatContext = serde_json::from_value(serde_json::json!({
        "platform": "telegram", "kind": "group", "chat_id_hash": "d".repeat(64),
    }))
    .unwrap();
    // A Hermes group-chat save in the project: a candidate with no chat marker.
    let group_note = store
        .save_from(
            &me,
            save_input(serde_json::json!({
                "kind": "rule", "title": "Never retry a billing webhook inline",
                "summary": "Billing webhooks are retried by the queue, not by the handler.",
                "reason": "User asked.",
            })),
            &WorkContext {
                chat: Some(chat.clone()),
                project_id: Some(project.project_id.clone()),
                ..WorkContext::default()
            },
            Some("shared-dev"),
        )
        .await
        .unwrap()
        .id;
    // Its chat captures come from the same device, with no project.
    store
        .capture_from(
            &me,
            serde_json::from_value(serde_json::json!({
                "event_id": "g1", "session_id": format!("hchat_{}", "1".repeat(32)),
                "content": "hello", "kind": "assistant",
                "context": {"chat": chat},
            }))
            .unwrap(),
            Some("shared-dev"),
        )
        .await
        .unwrap();
    // The same token later reports another agent: `devices.agent` follows the latest client.
    sqlx::query("UPDATE devices SET agent = 'claude' WHERE device_id = 'shared-dev'")
        .execute(store.pool())
        .await
        .unwrap();
    let save = |device: &'static str, title: &'static str, summary: &'static str| {
        let (me, work) = (me.clone(), work.clone());
        async move {
            let id = store
                .save_from(
                    &me,
                    save_input(serde_json::json!({
                        "kind": "fact", "title": title, "summary": summary,
                        "reason": "Seen twice in production before the alert existed.",
                    })),
                    &work,
                    Some(device),
                )
                .await
                .unwrap()
                .id;
            // What 0.1.19 did: any hint made the note a candidate.
            sqlx::query("UPDATE memories SET rank = 'candidate' WHERE memory_id = $1")
                .bind(&id)
                .execute(store.pool())
                .await
                .unwrap();
            id
        }
    };
    let claude_on_shared = save(
        "shared-dev",
        "Retries drain the queue first",
        "Retries wait for the queue to drain before the handler runs again.",
    )
    .await;
    let plain = save(
        "plain-dev",
        "Handlers wait for a drained queue",
        "A handler starts only once the queue behind it is empty.",
    )
    .await;
    let hermes_without_chat_kind = save(
        "shared-dev",
        "Batch invoices before printing",
        "Bundle related customer invoices into one print job each morning.",
    )
    .await;
    let unknown_without_chat_kind = save(
        "shared-dev",
        "Archive delivery receipts monthly",
        "Gather all the signed delivery receipts into one archive each month.",
    )
    .await;
    assert_eq!(rank(store, &group_note).await, "candidate");

    sqlx::query(
        "UPDATE memories SET save_agent = 'claude', save_chat_kind = 'none' WHERE memory_id = $1",
    )
    .bind(&claude_on_shared)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE memories SET save_chat_kind = 'group' WHERE memory_id = $1")
        .bind(&group_note)
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE memories SET save_agent = 'hermes', save_chat_kind = 'none' WHERE memory_id = $1",
    )
    .bind(&hermes_without_chat_kind)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE memories SET save_agent = NULL, save_chat_kind = 'none' WHERE memory_id = $1",
    )
    .bind(&unknown_without_chat_kind)
    .execute(store.pool())
    .await
    .unwrap();
    assert_eq!(
        store.recheck_hidden_agent_notes().await.unwrap(),
        Some((1, 1, 3))
    );
    assert_eq!(
        rank(store, &group_note).await,
        "candidate",
        "the group note"
    );
    assert_eq!(
        rank(store, &claude_on_shared).await,
        "normal",
        "a proven coding note on a device that had a group chat"
    );
    assert_eq!(rank(store, &plain).await, "candidate");
    assert_eq!(rank(store, &hermes_without_chat_kind).await, "candidate");
    assert_eq!(rank(store, &unknown_without_chat_kind).await, "candidate");
    db.finish().await;
}

/// The one-time re-check promotes only the agent notes that hints alone hid, and runs once.
#[tokio::test]
async fn the_recheck_promotes_notes_hidden_only_by_advice_and_runs_once() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("recheck").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/recheck", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    // A project note with no device is left alone, so these notes come from a device.
    sqlx::query(
        "INSERT INTO devices (device_id,person_id,name,token_hash,agent) VALUES ('recheck-dev',$1,'recheck-dev','recheck-dev','claude')",
    )
    .bind(&me)
    .execute(store.pool())
    .await
    .unwrap();
    let save = |value: serde_json::Value| {
        let (me, work) = (me.clone(), work.clone());
        async move {
            store
                .save_from(&me, save_input(value), &work, Some("recheck-dev"))
                .await
                .unwrap()
                .id
        }
    };
    let hide = |id: String| async move {
        sqlx::query(
            "UPDATE memories SET rank = 'candidate', save_agent = 'claude', save_chat_kind = 'none'
             WHERE memory_id = $1",
        )
        .bind(&id)
        .execute(store.pool())
        .await
        .unwrap();
        id
    };
    let advice = hide(
        save(serde_json::json!({
            "kind": "rule", "title": "Never retry a billing webhook inline",
            "summary": "Billing webhooks are retried by the queue, not by the handler.",
            "reason": "User asked.",
        }))
        .await,
    )
    .await;
    let weak_title = hide(
        save(serde_json::json!({
            "kind": "fact", "title": "Queue retries",
            "summary": "Retries wait for the queue to drain first.",
            "reason": "Seen twice in production before the alert existed.",
        }))
        .await,
    )
    .await;
    let original = save(serde_json::json!({
        "kind": "fact", "title": "Webhook handlers suppress repeat deliveries",
        "summary": "An event ID table prevents double billing.",
        "reason": "Providers may retry after timing out.",
    }))
    .await;
    let twin = hide(
        save(serde_json::json!({
            "kind": "fact", "title": "Webhook handlers suppress repeat deliveries",
            "summary": "The event ID table prevents double billing.",
            "reason": "Providers may retry after timing out.",
        }))
        .await,
    )
    .await;
    // Left alone: a system note, a group chat note, a Library entry, a held note, a replaced note.
    let system = hide(
        save(serde_json::json!({
            "kind": "fact", "title": "Retry budgets are counted per tenant",
            "summary": "Each tenant has its own retry budget in the queue.",
            "reason": "Seen twice in production before the alert existed.",
        }))
        .await,
    )
    .await;
    sqlx::query("UPDATE memories SET origin = 'system' WHERE memory_id = $1")
        .bind(&system)
        .execute(store.pool())
        .await
        .unwrap();
    let chat = hide(
        save(serde_json::json!({
            "kind": "fact", "title": "Chat retries are limited to three",
            "summary": "A chat bot retries a failed reply three times at most.",
            "reason": "Seen twice in production before the alert existed.", "scope": "personal",
        }))
        .await,
    )
    .await;
    sqlx::query("UPDATE memories SET chat_id_hash = repeat('a', 64) WHERE memory_id = $1")
        .bind(&chat)
        .execute(store.pool())
        .await
        .unwrap();
    let library = save(serde_json::json!({
        "kind": "fact", "scope": "global", "title": "Retries need a backoff and a cap",
        "summary": "A retry loop without a cap hammers the service it waits for.",
        "reason": "Seen in more than one outage of unrelated services.",
    }))
    .await;
    let held = hide(
        save(serde_json::json!({
            "kind": "fact", "title": "Held notes wait for an agent save",
            "summary": "A distilled note stays held until an agent saves it.",
            "reason": "Seen twice in production before the alert existed.",
        }))
        .await,
    )
    .await;
    sqlx::query("UPDATE memories SET status = 'held' WHERE memory_id = $1")
        .bind(&held)
        .execute(store.pool())
        .await
        .unwrap();
    let replaced = hide(
        save(serde_json::json!({
            "kind": "fact", "title": "Replaced notes keep their text",
            "summary": "A replaced note stays stored with its old text.",
            "reason": "Seen twice in production before the alert existed.",
        }))
        .await,
    )
    .await;
    sqlx::query("UPDATE memories SET status = 'superseded' WHERE memory_id = $1")
        .bind(&replaced)
        .execute(store.pool())
        .await
        .unwrap();
    let before: Vec<(String, String, String)> =
        sqlx::query_as("SELECT memory_id, rank, status FROM memories ORDER BY memory_id")
            .fetch_all(store.pool())
            .await
            .unwrap();

    // advice, weak_title and twin are checked; only the advice-only note passes.
    sqlx::query(
        "INSERT INTO server_state (key, value) VALUES ('recheck_hidden_agent_notes', 'done')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let (a, b) = tokio::join!(
        store.recheck_hidden_agent_notes(),
        store.recheck_hidden_agent_notes()
    );
    let mut runs = [a.unwrap(), b.unwrap()];
    runs.sort_unstable();
    assert_eq!(runs, [None, Some((3, 1, 0))]);
    let after: Vec<(String, String, String)> =
        sqlx::query_as("SELECT memory_id, rank, status FROM memories ORDER BY memory_id")
            .fetch_all(store.pool())
            .await
            .unwrap();
    for ((id, was, status), (_, now, status_now)) in before.iter().zip(&after) {
        assert_eq!(status, status_now, "{id}: only the rank may change");
        let expected = if *id == advice {
            "normal"
        } else {
            was.as_str()
        };
        assert_eq!(now, expected, "{id}");
    }
    for id in [
        &weak_title,
        &twin,
        &system,
        &chat,
        &library,
        &held,
        &replaced,
    ] {
        assert_eq!(rank(store, id).await, "candidate", "{id}");
    }
    assert_eq!(rank(store, &original).await, "normal");

    // A restart does not run it again: a note hidden afterwards stays hidden.
    hide(advice.clone()).await;
    assert_eq!(store.recheck_hidden_agent_notes().await.unwrap(), None);
    assert_eq!(rank(store, &advice).await, "candidate");
    db.finish().await;
}

#[tokio::test]
async fn unspaced_rule_is_saved_at_normal_rank_and_reaches_the_brief() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let owner = db.person("script-coaching").await;
    let (project, _) = db
        .store
        .init_project(
            &owner,
            "local:e2e-script-coaching",
            Some("E2E script coaching"),
        )
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let saved = db
        .store
        .save_from(
            &owner,
            save_input(serde_json::json!({
                "kind": "rule", "title": "データベース移行の手順を確認する",
                "summary": "本番環境では復元テストを先に完了する",
                "reason": "A restore drill protects the production cutover.",
            })),
            &work,
            None,
        )
        .await
        .unwrap();
    assert_eq!(rank(&db.store, &saved.id).await, "normal");
    assert!(saved.not_shown.is_none(), "{:?}", saved.hints);
    let brief = db
        .store
        .brief(
            &owner,
            &work,
            Some("script-brief"),
            cairn_core::retrieve::brief::BriefBudget::Extended,
        )
        .await
        .unwrap();
    assert!(brief.memory_ids.contains(&saved.id), "{}", brief.text);
    db.finish().await;
}

#[tokio::test]
async fn script_recheck_changes_only_provable_legacy_candidates_once() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let owner = db.person("script-recheck").await;
    let (project, _) = store
        .init_project(
            &owner,
            "local:e2e-script-recheck",
            Some("E2E script recheck"),
        )
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let seed = async |title: &str, scope: &str, summary: &str, reason: &str| {
        let id = store.save_from(&owner, save_input(serde_json::json!({
            "kind": "rule", "scope": scope, "title": title, "summary": summary, "reason": reason,
        })), &work, None).await.unwrap().id;
        sqlx::query("UPDATE memories SET rank = 'candidate' WHERE memory_id = $1")
            .bind(&id)
            .execute(store.pool())
            .await
            .unwrap();
        id
    };
    let reason = "A restore drill protects the production cutover.";
    let good = seed(
        "データベース移行手順",
        "personal",
        "本番切替前に復元を試験する",
        reason,
    )
    .await;
    let ambiguous = seed(
        "数据库恢复顺序",
        "personal",
        "first second third fourth fifth",
        reason,
    )
    .await;
    let project = seed(
        "ตรวจสอบการย้ายฐานข้อมูล",
        "project",
        "ทดสอบการกู้คืนข้อมูลก่อนเปลี่ยนระบบจริง",
        reason,
    )
    .await;
    let advice = seed(
        "데이터베이스이전절차",
        "personal",
        "운영환경전환전에복구를검증한다",
        "User asked.",
    )
    .await;
    let weak = seed("🚀🚀🚀", "personal", "本番切替前に復元を試験する", reason).await;
    let chat = seed(
        "生产数据库迁移检查",
        "personal",
        "切换之前测试恢复流程",
        reason,
    )
    .await;
    let hermes_without_chat_kind = seed(
        "数据迁移验证步骤",
        "personal",
        "切换系统之前尝试备份还原",
        reason,
    )
    .await;
    let unknown_without_chat_kind = seed(
        "障害発生時の復旧手順",
        "personal",
        "本番切替前に復元を試験する",
        reason,
    )
    .await;
    sqlx::query(
        "UPDATE memories SET save_agent = 'hermes', save_chat_kind = 'none' WHERE memory_id = $1",
    )
    .bind(&hermes_without_chat_kind)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE memories SET save_agent = NULL, save_chat_kind = 'none' WHERE memory_id = $1",
    )
    .bind(&unknown_without_chat_kind)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE memories SET chat_id_hash = repeat('a', 64) WHERE memory_id = $1")
        .bind(&chat)
        .execute(store.pool())
        .await
        .unwrap();
    let edited = seed(
        "運用環境の移行手順",
        "personal",
        "本番切替前に復元を試験する",
        reason,
    )
    .await;
    sqlx::query(
        "UPDATE memories SET updated_at = updated_at + interval '1 second' WHERE memory_id = $1",
    )
    .bind(&edited)
    .execute(store.pool())
    .await
    .unwrap();
    let unchanged = [
        &ambiguous,
        &project,
        &advice,
        &weak,
        &chat,
        &edited,
        &hermes_without_chat_kind,
        &unknown_without_chat_kind,
    ];
    let before: Vec<(String, String, String, String, i64)> = sqlx::query_as(
        "SELECT memory_id, title, summary, status, extract(epoch FROM updated_at)::bigint FROM memories ORDER BY memory_id"
    ).fetch_all(store.pool()).await.unwrap();

    let (first, second) = tokio::join!(
        store.recheck_script_coaching_candidates(),
        store.recheck_script_coaching_candidates()
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(
        (first.or(second), first.and(second)),
        (Some((3, 1, 2)), None)
    );
    assert_eq!(rank(store, &good).await, "normal");
    for id in unchanged {
        assert_eq!(rank(store, id).await, "candidate", "{id}");
    }
    assert_eq!(
        store.recheck_script_coaching_candidates().await.unwrap(),
        None
    );
    let after: Vec<(String, String, String, String, i64)> = sqlx::query_as(
        "SELECT memory_id, title, summary, status, extract(epoch FROM updated_at)::bigint FROM memories ORDER BY memory_id"
    ).fetch_all(store.pool()).await.unwrap();
    assert_eq!(before, after);
    db.finish().await;
}

/// Saves `title` as the correction of `older`.
async fn correct(
    db: &TestDb,
    person: &str,
    work: &WorkContext,
    title: &str,
    older: &str,
) -> String {
    let mut newer = rule(title);
    newer.supersedes = Some(older.into());
    db.store.save(person, newer, work).await.unwrap().id
}

/// Whether the console offers to bring `id` back.
async fn can_restore(db: &TestDb, person: &str, id: &str) -> bool {
    let memory = db.store.get_visible(person, id, true).await.unwrap();
    db.store.memory_views(person, vec![memory]).await.unwrap()[0].can_restore
}

/// The ids an agent's search for `query` returns, sorted.
async fn found(
    db: &TestDb,
    person: &str,
    query: &str,
    filter: cairn_core::retrieve::filter::Filter,
) -> Vec<String> {
    let mut ids: Vec<String> = db
        .store
        .search(person, query, None, 10, 4_000, &filter)
        .await
        .unwrap()
        .results
        .into_iter()
        .map(|card| card.id)
        .collect();
    ids.sort();
    ids
}

/// The ids a person's list shows, sorted: the console's, or a device's.
async fn listed(db: &TestDb, person: &str, agent: bool, status: &str) -> Vec<String> {
    let filter = ListFilter {
        statuses: if status.is_empty() {
            Vec::new()
        } else {
            vec![status.parse().unwrap()]
        },
        agent,
        see_forgotten: status == "forgotten",
        ..ListFilter::default()
    };
    let mut ids: Vec<String> = db
        .store
        .list(person, &filter)
        .await
        .unwrap()
        .memories
        .into_iter()
        .map(|memory| memory.id)
        .collect();
    ids.sort();
    ids
}

fn sorted(ids: &[&String]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(|id| (*id).clone()).collect();
    ids.sort();
    ids
}

fn link_ends(memory: &cairn_core::memory::Memory) -> Vec<String> {
    let mut ends: Vec<String> = memory
        .links
        .iter()
        .map(|link| {
            if link.source == memory.id {
                link.target.clone()
            } else {
                link.source.clone()
            }
        })
        .collect();
    ends.sort();
    ends
}

#[tokio::test]
async fn a_replaced_version_of_a_forgotten_memory_is_forgotten_for_every_agent_read() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let a = db
        .store
        .save(&me, rule("Deploy window is Friday"), &work)
        .await
        .unwrap()
        .id;
    let b = correct(&db, &me, &work, "Deploy window is Tuesday", &a).await;
    let mut third = rule("Deploy window is Monday");
    third.supersedes = Some(b.clone());
    let c = db.store.save(&me, third, &work).await.unwrap().id;
    let mut other = rule("Deploy notes live in the runbook");
    other.contradicts = Some(a.clone());
    let d = db.store.save(&me, other, &work).await.unwrap().id;
    let by_date = cairn_core::retrieve::filter::Filter {
        recorded_to: Some(cairn_core::id::now_seconds() + 60),
        ..Default::default()
    };

    // A forgotten middle version changes nothing while a newer one is current.
    db.store.forget(&me, &b).await.unwrap();
    assert!(db.store.get(&me, &a).await.is_ok());
    assert!(!can_restore(&db, &me, &a).await);
    assert!(link_ends(&db.store.get(&me, &d).await.unwrap()).contains(&a));

    db.store.forget(&me, &c).await.unwrap();
    for query in [Default::default(), by_date] {
        assert_eq!(found(&db, &me, "window", query).await, Vec::<String>::new());
    }
    assert!(db.store.get(&me, &a).await.is_err(), "get by id");
    let ids = [a.clone(), b.clone(), c.clone(), d.clone()];
    let read: Vec<String> = db
        .store
        .memories_by_ids(&me, &ids)
        .await
        .unwrap()
        .into_iter()
        .map(|memory| memory.id)
        .collect();
    assert_eq!(
        read,
        std::slice::from_ref(&d),
        "the agent's get and timeline"
    );
    assert_eq!(
        listed(&db, &me, true, "").await,
        std::slice::from_ref(&d),
        "a device's list"
    );
    assert_eq!(
        listed(&db, &me, true, "superseded").await,
        Vec::<String>::new()
    );
    assert_eq!(
        listed(&db, &me, true, "forgotten").await,
        sorted(&[&a, &b, &c]),
        "an admin's device finds it where it finds forgotten ones"
    );
    assert_eq!(
        listed(&db, &me, false, "").await,
        sorted(&[&a, &d]),
        "the console keeps it"
    );
    let links = link_ends(&db.store.get(&me, &d).await.unwrap());
    assert!(links.is_empty(), "no link from an agent's read: {links:?}");
    assert!(
        link_ends(&db.store.get_visible(&me, &d, true).await.unwrap()).contains(&a),
        "the console keeps the link"
    );
    let graph = db
        .store
        .graph(&me, &Default::default(), None, true)
        .await
        .unwrap();
    assert!(!graph.nodes.iter().any(|node| node.memory_id == a));

    // Every write an agent can aim at it answers as for a forgotten memory.
    assert!(matches!(
        db.store.save(&me, rule("Deploy window is Friday"), &work).await,
        Err(StoreError::Conflict(message)) if message == "forgotten"
    ));
    let mut onto = rule("Deploy window is Thursday");
    onto.supersedes = Some(a.clone());
    assert!(matches!(
        db.store.save(&me, onto, &work).await,
        Err(StoreError::NotFound(_))
    ));
    let mut against = rule("Deploy window is never");
    against.contradicts = Some(a.clone());
    assert!(matches!(
        db.store.save(&me, against, &work).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        db.store.feedback(&me, &a, Vote::Helpful).await,
        Err(StoreError::NotFound(_))
    ));
    db.finish().await;
}

#[tokio::test]
async fn two_memories_merged_into_one_both_come_back() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let a = db
        .store
        .save(&me, rule("Backups run at midnight"), &work)
        .await
        .unwrap()
        .id;
    let b = db
        .store
        .save(&me, rule("Restores are tested monthly"), &work)
        .await
        .unwrap()
        .id;
    let merged = correct(&db, &me, &work, "Backups run at night and are tested", &a).await;
    sqlx::query("INSERT INTO links (source_id, target_id, relation, origin) VALUES ($1, $2, 'supersedes', 'auto')")
        .bind(&merged)
        .bind(&b)
        .execute(db.store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE memories SET status = 'superseded' WHERE memory_id = $1")
        .bind(&b)
        .execute(db.store.pool())
        .await
        .unwrap();
    db.store.forget(&me, &merged).await.unwrap();

    for id in [&a, &b] {
        assert!(can_restore(&db, &me, id).await);
        db.store.restore(&me, id).await.unwrap();
    }
    for id in [&a, &b] {
        assert_eq!(memory_status(&db.store, id).await, "active");
    }
    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE action = 'memory_restored' AND person_id = $1",
    )
    .bind(&me)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(audits, 2);
    db.finish().await;
}

#[tokio::test]
async fn a_fork_has_one_current_version() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let a = db
        .store
        .save(&me, rule("Releases ship on Monday"), &work)
        .await
        .unwrap()
        .id;
    let b = correct(&db, &me, &work, "Releases ship on Tuesday", &a).await;
    let c = correct(&db, &me, &work, "Releases ship on Wednesday", &b).await;
    db.store.forget(&me, &c).await.unwrap();
    db.store.restore(&me, &a).await.unwrap();
    // A is older than B, so bringing B back would replace it: allowed.
    assert!(can_restore(&db, &me, &b).await);
    // A second correction of A is beside B: both would be current.
    let d = correct(&db, &me, &work, "Releases ship on Thursday", &a).await;
    assert!(!can_restore(&db, &me, &b).await);
    assert!(matches!(
        db.store.restore(&me, &b).await,
        Err(StoreError::Conflict(_))
    ));
    assert_eq!(memory_status(&db.store, &d).await, "active");
    assert_eq!(memory_status(&db.store, &b).await, "superseded");

    // With the fork's newer side forgotten too, either may come back.
    db.store.forget(&me, &d).await.unwrap();
    assert!(can_restore(&db, &me, &b).await);
    db.store.restore(&me, &b).await.unwrap();
    assert_eq!(memory_status(&db.store, &a).await, "superseded");
    db.finish().await;
}

#[tokio::test]
async fn a_restore_touches_only_the_rows_of_the_person() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let alice = db.person("alice").await;
    let bob = db.person("bob").await;
    let (project, _) = db
        .store
        .init_project(&alice, "github.com/acme/shared", None)
        .await
        .unwrap();
    db.store
        .join_project(&bob, &project.project_id, None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let shared = |title: &str| {
        let mut input = rule(title);
        input.scope = Some(Scope::Project);
        input
    };
    let a = db
        .store
        .save(&alice, shared("Staging resets on Sunday"), &work)
        .await
        .unwrap()
        .id;
    let mut second = shared("Staging resets on Monday");
    second.supersedes = Some(a.clone());
    let b = db.store.save(&bob, second, &work).await.unwrap().id;
    let mut third = rule("Staging resets on Tuesday");
    third.scope = Some(Scope::Personal);
    third.supersedes = Some(b.clone());
    let c = db.store.save(&bob, third, &work).await.unwrap().id;

    // Bob's versions are above Alice's: neither before nor after he forgets one may she act.
    assert!(!can_restore(&db, &alice, &a).await);
    db.store.forget(&bob, &c).await.unwrap();
    assert!(!can_restore(&db, &alice, &a).await);
    let refused = db.store.restore(&alice, &a).await.unwrap_err().to_string();
    assert!(!refused.contains("Bob") && !refused.contains(&b) && !refused.contains(&c));

    // An old store can hold Alice's version current under Bob's. Bob may not replace it.
    assert!(can_restore(&db, &bob, &b).await);
    sqlx::query("UPDATE memories SET status = 'active' WHERE memory_id = $1")
        .bind(&a)
        .execute(db.store.pool())
        .await
        .unwrap();
    assert!(!can_restore(&db, &bob, &b).await);
    assert!(matches!(
        db.store.restore(&bob, &b).await,
        Err(StoreError::Conflict(_))
    ));
    assert_eq!(memory_status(&db.store, &a).await, "active");
    db.finish().await;
}

#[tokio::test]
async fn a_restore_needs_membership_and_an_open_project() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let owner = db.person("owner").await;
    let member = db.person("member").await;
    let (project, _) = db
        .store
        .init_project(&owner, "github.com/acme/leaving", None)
        .await
        .unwrap();
    db.store
        .join_project(&member, &project.project_id, None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let mut first = rule("Cache keys carry the region");
    first.scope = Some(Scope::Project);
    let a = db.store.save(&member, first, &work).await.unwrap().id;
    let mut second = rule("Cache keys carry the tenant");
    second.scope = Some(Scope::Project);
    second.supersedes = Some(a.clone());
    let b = db.store.save(&member, second, &work).await.unwrap().id;
    db.store.forget(&member, &b).await.unwrap();
    assert!(can_restore(&db, &member, &a).await);

    sqlx::query("DELETE FROM project_members WHERE project_id = $1 AND person_id = $2")
        .bind(&project.project_id)
        .bind(&member)
        .execute(db.store.pool())
        .await
        .unwrap();
    assert!(!can_restore(&db, &member, &a).await, "left the project");
    assert!(db.store.restore(&member, &a).await.is_err());
    db.store
        .join_project(&member, &project.project_id, None)
        .await
        .unwrap();
    assert!(can_restore(&db, &member, &a).await);

    sqlx::query("UPDATE projects SET archived_at = now() WHERE project_id = $1")
        .bind(&project.project_id)
        .execute(db.store.pool())
        .await
        .unwrap();
    assert!(!can_restore(&db, &member, &a).await, "archived");
    assert!(db.store.restore(&member, &a).await.is_err());
    assert_eq!(memory_status(&db.store, &a).await, "superseded");
    db.finish().await;
}

#[tokio::test]
async fn a_restored_version_can_be_saved_again() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let claim = |reason: &str| {
        let mut input = rule("Logs are kept for a week");
        input.reason = reason.into();
        input
    };
    let a = db
        .store
        .save(&me, claim("the first reason"), &work)
        .await
        .unwrap()
        .id;
    // The same claim with another reason takes the identity of the text.
    let mut again = claim("a better reason");
    again.supersedes = Some(a.clone());
    let b = db.store.save(&me, again, &work).await.unwrap().id;
    assert_ne!(a, b);
    db.store.forget(&me, &b).await.unwrap();
    db.store.restore(&me, &a).await.unwrap();

    let saved = db
        .store
        .save(&me, claim("the first reason"), &work)
        .await
        .unwrap();
    assert_eq!(saved.id, a);
    assert!(saved.deduplicated);
    db.finish().await;
}

/// Lock the audit table: a restore stops at its audit row, with its memory rows locked.
async fn audit_gate(store: &Store) -> (sqlx::Transaction<'static, sqlx::Postgres>, i32) {
    let mut gate = store.pool().begin().await.unwrap();
    sqlx::query("LOCK TABLE audit_events IN SHARE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    (gate, pid)
}

const BLOCKED_BY: &str =
    "SELECT pid FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)) LIMIT 1";

/// A ← B ← C with C forgotten: A and B may each come back, but not both.
async fn forgotten_chain(db: &TestDb, me: &str) -> (String, String) {
    let work = WorkContext::default();
    let a = db
        .store
        .save(me, rule("Reports go out at nine"), &work)
        .await
        .unwrap()
        .id;
    let b = correct(db, me, &work, "Reports go out at ten", &a).await;
    let c = correct(db, me, &work, "Reports go out at noon", &b).await;
    db.store.forget(me, &c).await.unwrap();
    (a, b)
}

#[tokio::test]
async fn two_restores_at_once_leave_one_current_version() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (a, b) = forgotten_chain(&db, &me).await;
    let (gate, gate_pid) = audit_gate(&db.store).await;
    let restore = |id: String| {
        let (store, me) = (db.store.clone(), me.clone());
        tokio::spawn(async move { store.restore(&me, &id).await })
    };
    let first = restore(b.clone());
    let first_pid = observe_blocked(db.store.pool(), gate_pid, BLOCKED_BY, "first").await;
    let second = restore(a.clone());
    observe_blocked(
        db.store.pool(),
        first_pid,
        BLOCKED_BY,
        "second did not wait",
    )
    .await;
    gate.rollback().await.unwrap();
    first.await.unwrap().unwrap();
    assert!(matches!(
        second.await.unwrap(),
        Err(StoreError::Conflict(_))
    ));
    assert_eq!(memory_status(&db.store, &b).await, "active");
    assert_eq!(memory_status(&db.store, &a).await, "superseded");
    db.finish().await;
}

#[tokio::test]
async fn a_restore_and_a_replacing_save_at_once_leave_one_current_version() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let work = WorkContext::default();
    for (name, restore_first) in [("restore-first", true), ("save-first", false)] {
        // A is current again; a correction of A races bringing B back over it.
        let me = db.person(name).await;
        let (a, b) = forgotten_chain(&db, &me).await;
        db.store.restore(&me, &a).await.unwrap();
        let restore = || {
            let (store, me, b) = (db.store.clone(), me.clone(), b.clone());
            tokio::spawn(async move { store.restore(&me, &b).await })
        };
        let save = || {
            let (store, me, a, work) = (db.store.clone(), me.clone(), a.clone(), work.clone());
            tokio::spawn(async move {
                let mut newer = rule("Reports go out at one");
                newer.supersedes = Some(a);
                store.save(&me, newer, &work).await
            })
        };
        // The first one stops at its last write, with its memory rows locked.
        let (restored, saved) = if restore_first {
            let (gate, gate_pid) = audit_gate(&db.store).await;
            let first = restore();
            let pid = observe_blocked(db.store.pool(), gate_pid, BLOCKED_BY, "restore").await;
            let second = save();
            observe_blocked(db.store.pool(), pid, BLOCKED_BY, "save did not wait").await;
            gate.rollback().await.unwrap();
            (first.await.unwrap(), second.await.unwrap())
        } else {
            let (gate, gate_pid) = usage_gate(&db.store).await;
            let first = save();
            let pid = observe_blocked(db.store.pool(), gate_pid, BLOCKED_BY, "save").await;
            let second = restore();
            observe_blocked(db.store.pool(), pid, BLOCKED_BY, "restore did not wait").await;
            gate.rollback().await.unwrap();
            (second.await.unwrap(), first.await.unwrap())
        };
        assert_eq!(restored.is_ok(), restore_first, "{restored:?}");
        assert_eq!(saved.is_ok(), !restore_first, "{saved:?}");
        let current: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM memories WHERE owner_id = $1 AND status = 'active'",
        )
        .bind(&me)
        .fetch_one(db.store.pool())
        .await
        .unwrap();
        assert_eq!(current, 1, "restore first: {restore_first}");
    }
    db.finish().await;
}

#[tokio::test]
async fn an_old_status_does_not_come_back_beside_a_newer_one() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/statuses", None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let save = async |title: &str, scope: &str| {
        let input = status(title, "This is the current status of the work.", scope);
        db.store.save(&me, input, &work).await.unwrap().id
    };
    let first = save("Alpha plan for this project", "project").await;
    let second = save("Beta plan for this project", "project").await;
    db.store.forget(&me, &second).await.unwrap();
    // A status of another place is not in the way.
    save("My own notes for this week", "personal").await;
    assert!(can_restore(&db, &me, &first).await);

    // Nothing links the next status to the hidden one.
    let third = save("Gamma plan for this project", "project").await;
    assert!(!can_restore(&db, &me, &first).await);
    assert!(matches!(
        db.store.restore(&me, &first).await,
        Err(StoreError::Conflict(_))
    ));
    assert_eq!(memory_status(&db.store, &third).await, "active");
    assert_eq!(memory_status(&db.store, &first).await, "superseded");

    db.store.forget(&me, &third).await.unwrap();
    db.store.restore(&me, &first).await.unwrap();
    assert_eq!(memory_status(&db.store, &first).await, "active");

    // A current status that is an older version of the one asked for is replaced by it.
    let fourth = save("Delta plan for this project", "project").await;
    let fifth = save("Epsilon plan for this project", "project").await;
    db.store.forget(&me, &fifth).await.unwrap();
    db.store.restore(&me, &first).await.unwrap();
    assert!(can_restore(&db, &me, &fourth).await);
    db.store.restore(&me, &fourth).await.unwrap();
    assert_eq!(memory_status(&db.store, &first).await, "superseded");
    db.finish().await;
}

#[tokio::test]
async fn a_restore_and_a_new_status_at_once_leave_one_current_status() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let work = WorkContext::default();
    let plan = |title: &str| status(title, "This is the current status of the work.", "personal");
    for (name, restore_first) in [("restore-first", true), ("save-first", false)] {
        let me = db.person(name).await;
        let first = plan("Alpha plan for this week");
        let first = db.store.save(&me, first, &work).await.unwrap().id;
        let second = plan("Beta plan for this week");
        let second = db.store.save(&me, second, &work).await.unwrap().id;
        db.store.forget(&me, &second).await.unwrap();
        let restore = || {
            let (store, me, first) = (db.store.clone(), me.clone(), first.clone());
            tokio::spawn(async move { store.restore(&me, &first).await })
        };
        let save = || {
            let (store, me, work) = (db.store.clone(), me.clone(), work.clone());
            let third = plan("Gamma plan for this week");
            tokio::spawn(async move { store.save(&me, third, &work).await })
        };
        // The first one stops at its last write, holding the lock of the status place.
        let (restored, saved) = if restore_first {
            let (gate, gate_pid) = audit_gate(&db.store).await;
            let leader = restore();
            let pid = observe_blocked(db.store.pool(), gate_pid, BLOCKED_BY, "restore").await;
            let follower = save();
            observe_blocked(db.store.pool(), pid, BLOCKED_BY, "save did not wait").await;
            gate.rollback().await.unwrap();
            (leader.await.unwrap(), follower.await.unwrap())
        } else {
            let (gate, gate_pid) = usage_gate(&db.store).await;
            let leader = save();
            let pid = observe_blocked(db.store.pool(), gate_pid, BLOCKED_BY, "save").await;
            let follower = restore();
            observe_blocked(db.store.pool(), pid, BLOCKED_BY, "restore did not wait").await;
            gate.rollback().await.unwrap();
            (follower.await.unwrap(), leader.await.unwrap())
        };
        assert_eq!(restored.is_ok(), restore_first, "{restored:?}");
        let third = saved.unwrap().id;
        let current: Vec<String> = sqlx::query_scalar(
            "SELECT memory_id FROM memories WHERE owner_id = $1 AND status = 'active'",
        )
        .bind(&me)
        .fetch_all(db.store.pool())
        .await
        .unwrap();
        assert_eq!(current, [third], "restore first: {restore_first}");
    }
    db.finish().await;
}

#[tokio::test]
async fn a_members_forgotten_project_version_does_not_lock_mine_away() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let alice = db.person("alice").await;
    let bob = db.person("bob").await;
    let (project, _) = db
        .store
        .init_project(&alice, "github.com/acme/team", None)
        .await
        .unwrap();
    db.store
        .join_project(&bob, &project.project_id, None)
        .await
        .unwrap();
    let work = in_project(&project.project_id);
    let shared = |title: &str| {
        let mut input = rule(title);
        input.scope = Some(Scope::Project);
        input
    };

    // A correction by another member.
    let mine = db
        .store
        .save(&alice, shared("Releases wait for two approvals"), &work)
        .await
        .unwrap()
        .id;
    let mut correction = shared("Releases wait for one approval");
    correction.supersedes = Some(mine.clone());
    let theirs = db.store.save(&bob, correction, &work).await.unwrap().id;
    db.store.forget(&bob, &theirs).await.unwrap();
    assert!(db.store.get(&alice, &mine).await.is_err());
    assert!(!can_restore(&db, &bob, &mine).await, "not Bob's to change");
    assert!(can_restore(&db, &alice, &mine).await);
    db.store.restore(&alice, &mine).await.unwrap();
    assert!(db.store.get(&alice, &mine).await.is_ok());

    // A project status replaces the status of any member.
    let plan = |title: &str| status(title, "This is the current status of the work.", "project");
    let first = plan("Alpha plan for the team");
    let first = db.store.save(&alice, first, &work).await.unwrap().id;
    let next = plan("Beta plan for the team");
    let next = db.store.save(&bob, next, &work).await.unwrap().id;
    db.store.forget(&bob, &next).await.unwrap();
    assert!(can_restore(&db, &alice, &first).await);
    db.store.restore(&alice, &first).await.unwrap();
    assert_eq!(memory_status(&db.store, &first).await, "active");
    db.finish().await;
}
