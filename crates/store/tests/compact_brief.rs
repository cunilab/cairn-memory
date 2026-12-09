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
