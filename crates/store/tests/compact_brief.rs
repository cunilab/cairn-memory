//! Compact re-inject: the brief carries this session's card, including when no handoff was saved.

use cairn_core::capture::WorkContext;
use cairn_core::process::distill::{COMPACTION_CARD_MAX_BYTES, RESTORED_LABEL};
use cairn_core::retrieve::brief::{BriefBudget, SESSION_BRIEF_MAX_BYTES};

fn capture(
    event: &str,
    session: &str,
    kind: &str,
    content: &str,
    ok: Option<bool>,
    file: Option<&str>,
    origin: Option<&str>,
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
    if let Some(origin) = origin {
        context["origin"] = serde_json::json!(origin);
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

fn work() -> WorkContext {
    WorkContext {
        repository: Some("github.com/acme/one".into()),
        branch: Some("feat".into()),
        worktree: Some("wt-1".into()),
        ..WorkContext::default()
    }
}

async fn session(store: &cairn_store::Store, person: &str, session: &str, origin: Option<&str>) {
    let prompt = format!("{session}-p");
    let edit = format!("{session}-e");
    let failed = format!("{session}-f");
    let passed = format!("{session}-ok");
    let next = format!("{session}-a");
    store
        .capture(
            person,
            capture(
                &prompt,
                session,
                "prompt",
                "Prepare the release notes for the latch",
                None,
                None,
                origin,
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            person,
            capture(
                &edit,
                session,
                "edit",
                "Edit src/latch.rs\nx",
                None,
                Some("src/latch.rs"),
                origin,
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            person,
            capture(
                &failed,
                session,
                "command",
                "cargo test\nexit 101: error[E0308]: mismatched types",
                Some(false),
                None,
                origin,
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            person,
            capture(
                &passed,
                session,
                "command",
                "cargo test",
                Some(true),
                None,
                origin,
            ),
        )
        .await
        .unwrap();
    store
        .capture(
            person,
            capture(
                &next,
                session,
                "assistant",
                "Next: publish the latch notes",
                None,
                None,
                origin,
            ),
        )
        .await
        .unwrap();
}

fn assert_card(text: &str) {
    assert!(text.starts_with(RESTORED_LABEL), "{text}");
    assert!(
        text.contains("Task: Prepare the release notes for the latch"),
        "{text}"
    );
    assert!(text.contains("Next: publish the latch notes"), "{text}");
    assert!(text.contains("passed"), "{text}");
    assert!(text.contains("Files: src/latch.rs"), "{text}");
    assert!(
        text.len() <= SESSION_BRIEF_MAX_BYTES + COMPACTION_CARD_MAX_BYTES,
        "{}",
        text.len()
    );
}

#[tokio::test]
async fn compact_brief_restores_cards_without_counting_them_twice() {
    let Some(db) = cairn_store::testing::TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("me").await;
    let mut context = work();
    let (project, _) = store
        .init_project(
            &person,
            context.repository.as_deref().unwrap(),
            Some("E2E Compact brief"),
        )
        .await
        .unwrap();
    context.project_id = Some(project.project_id);
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary,
                               evidence_hash, identity_hash, repo, repo_branch, repo_worktree)
         SELECT id, $1, $2, scope, kind, title, 'Context for the compact brief test',
                'fixture', id, $3, $4, $5
           FROM (VALUES ('pin', 'project', 'rule', 'Pinned identity for the brief'),
                        ('rule', 'project', 'rule', 'Keep all release notes together'),
                        ('preference', 'personal', 'preference', 'Prefer short release notes'),
                        ('status', 'project', 'status', 'Draft ready for review'),
                        ('handoff', 'project', 'handoff', 'Handoff from a previous session'))
             AS fixture(id, scope, kind, title)",
    )
    .bind(&person)
    .bind(&context.project_id)
    .bind(&context.repository)
    .bind(&context.branch)
    .bind(&context.worktree)
    .execute(store.pool())
    .await
    .unwrap();
    store.set_pinned(&person, "pin", true).await.unwrap();
    session(store, &person, "s1", None).await;

    let budget = BriefBudget::RulesSpace;
    let first = store
        .brief(&person, &context, Some("s1"), budget)
        .await
        .unwrap();
    for id in ["pin", "rule", "preference", "status", "handoff"] {
        assert!(
            first.memory_ids.iter().any(|shown| shown == id),
            "{}",
            first.text
        );
    }
    let data: serde_json::Value = serde_json::from_str(
        first
            .text
            .split_once("```json\n")
            .unwrap()
            .1
            .strip_suffix("\n```")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(data["Rules"][0]["id"], "rule");

    let ledger = || {
        sqlx::query_as::<_, (String, i32, i32)>(
            "SELECT s.memory_id, u.shown, p.pushed FROM session_shown s
               JOIN usage u USING (memory_id)
               JOIN push_usage p ON p.memory_id = s.memory_id AND p.person_id = s.person_id
              WHERE s.session_id = 's1' AND s.source = 'brief' ORDER BY s.memory_id",
        )
        .fetch_all(store.pool())
    };
    let before = ledger().await.unwrap();
    assert_eq!(before.len(), 5);
    assert!(
        before
            .iter()
            .all(|(_, shown, pushed)| (*shown, *pushed) == (1, 1))
    );

    let restored = store
        .brief_for(&person, &context, Some("s1"), budget, true)
        .await
        .unwrap();
    assert_eq!(restored.memory_ids, first.memory_ids, "{}", restored.text);
    assert!(restored.text.starts_with(RESTORED_LABEL));
    assert!(restored.text.ends_with(&first.text), "{}", restored.text);
    assert!(restored.text.len() <= budget.max_bytes() + COMPACTION_CARD_MAX_BYTES);
    assert_eq!(ledger().await.unwrap(), before);

    let repeat = store
        .brief(&person, &context, Some("s1"), budget)
        .await
        .unwrap();
    assert!(repeat.text.is_empty(), "{}", repeat.text);
    assert_eq!(ledger().await.unwrap(), before);
    db.finish().await;
}

#[tokio::test]
async fn compact_brief_shows_the_card_before_distill() {
    // A session with observations shows the card without waiting for the distill job.
    let Some(db) = cairn_store::testing::TestDb::new().await else {
        return;
    };
    let person = db.person("me").await;
    session(&db.store, &person, "s1", None).await;
    let text = db
        .store
        .brief_for(&person, &work(), Some("s1"), BriefBudget::Extended, true)
        .await
        .unwrap()
        .text;
    assert_card(&text);
}

#[tokio::test]
async fn automated_session_gets_its_card() {
    // An automated session never writes a handoff, and the compact brief still has its card.
    let Some(db) = cairn_store::testing::TestDb::new().await else {
        return;
    };
    let person = db.person("me").await;
    session(&db.store, &person, "auto", Some("automation")).await;
    db.store.end_session(&person, "auto").await.unwrap();
    let report = db.store.distill_session(&person, "auto").await.unwrap();
    assert!(
        !report.handoff,
        "an automated session must not write a handoff"
    );
    let text = db
        .store
        .brief_for(&person, &work(), Some("auto"), BriefBudget::Extended, true)
        .await
        .unwrap()
        .text;
    assert_card(&text);
}

#[tokio::test]
async fn same_session_handoff_is_not_shown_twice() {
    // When distill already wrote this session's handoff, the compact brief shows the card only.
    let Some(db) = cairn_store::testing::TestDb::new().await else {
        return;
    };
    let person = db.person("me").await;
    session(&db.store, &person, "s1", None).await;
    db.store.end_session(&person, "s1").await.unwrap();
    let report = db.store.distill_session(&person, "s1").await.unwrap();
    assert!(report.handoff, "the session should have written a handoff");
    let id: String = sqlx::query_scalar(
        "SELECT memory_id FROM memories WHERE owner_id = $1 AND kind = 'handoff' AND status = 'active'",
    )
    .bind(&person)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    let plain = db
        .store
        .brief(&person, &work(), Some("s1"), BriefBudget::Extended)
        .await
        .unwrap()
        .text;
    assert!(
        plain.contains(&id),
        "the ordinary brief shows the handoff: {plain}"
    );
    let compact = db
        .store
        .brief_for(&person, &work(), Some("s1"), BriefBudget::Extended, true)
        .await
        .unwrap()
        .text;
    assert_card(&compact);
    assert!(
        !compact.contains(&id),
        "the same-session handoff is in the compact brief: {compact}"
    );
}
