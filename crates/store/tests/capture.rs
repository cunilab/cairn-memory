use cairn_core::capture::{ObservationInput, WorkContext};
use cairn_core::memory::{Kind, Scope};
use cairn_core::process::jobs::{distill_key, is_empty_session};
use cairn_store::StoreError;
use cairn_store::memory::ListFilter;
use cairn_store::testing::TestDb;

fn observation(event: &str, session: &str, content: &str) -> ObservationInput {
    serde_json::from_value(serde_json::json!({
        "event_id": event, "session_id": session, "content": content, "kind": "assistant",
        "context": {"repository": "github.com/acme/cairn", "branch": "main", "files": ["src/a.rs"]}
    }))
    .unwrap()
}

fn prompt(event: &str, session: &str, content: &str) -> ObservationInput {
    let mut input = observation(event, session, content);
    input.kind = cairn_core::capture::CaptureKind::Prompt;
    input
}

#[tokio::test]
async fn capture_is_idempotent_and_changed_content_is_409() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let first = db
        .store
        .capture(
            &me,
            observation("e1", "s1", "api_key=do-not-store was seen"),
        )
        .await
        .unwrap();
    assert!(first.accepted && !first.duplicate);
    let replay = db
        .store
        .capture(
            &me,
            observation("e1", "s1", "api_key=do-not-store was seen"),
        )
        .await
        .unwrap();
    assert!(replay.duplicate);

    let changed = db
        .store
        .capture(&me, observation("e1", "s1", "something else"))
        .await;
    assert!(
        matches!(changed, Err(StoreError::Conflict(_))),
        "{changed:?}"
    );
    let other_session = db
        .store
        .capture(
            &me,
            observation("e1", "s2", "api_key=do-not-store was seen"),
        )
        .await;
    assert!(matches!(other_session, Err(StoreError::Conflict(_))));

    let stored = db.store.session_observations(&me, "s1").await.unwrap();
    assert_eq!(stored.len(), 1);
    assert!(!stored[0].content.contains("do-not-store"));
    assert_eq!(stored[0].expires_at - stored[0].captured_at, 30 * 86_400);

    // The event id belongs to the person: someone else may use the same id.
    let other = db.person("other").await;
    assert!(
        !db.store
            .capture(&other, observation("e1", "s1", "mine"))
            .await
            .unwrap()
            .duplicate
    );
    assert!(
        db.store
            .capture(&me, observation(" ", "s1", "x"))
            .await
            .is_err()
    );
    db.finish().await;
}

#[tokio::test]
async fn bare_project_context_inherits_the_session_context() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let first: ObservationInput = serde_json::from_value(serde_json::json!({
        "event_id": "e0", "session_id": "s1", "content": "x", "kind": "prompt",
        "context": {"branch": "feature"}
    }))
    .unwrap();
    db.store.capture(&me, first).await.unwrap();
    let bare: ObservationInput = serde_json::from_value(serde_json::json!({
        "event_id": "e1", "session_id": "s1", "content": "y", "kind": "prompt"
    }))
    .unwrap();
    db.store.capture(&me, bare).await.unwrap();
    let stored = db.store.session_observations(&me, "s1").await.unwrap();
    assert_eq!(stored[0].context.branch.as_deref(), Some("feature"));
    db.finish().await;
}

#[tokio::test]
async fn mixed_capture_sessions_distill_personally_after_end_and_replay() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (a, _) = db
        .store
        .init_project(&me, "example.test/a", None)
        .await
        .unwrap();
    let (b, _) = db
        .store
        .init_project(&me, "example.test/b", None)
        .await
        .unwrap();
    for (session, first, second) in [
        ("project-to-personal", Some(a.project_id.as_str()), None),
        ("personal-to-project", None, Some(a.project_id.as_str())),
        (
            "project-to-project",
            Some(a.project_id.as_str()),
            Some(b.project_id.as_str()),
        ),
    ] {
        for (turn, project_id) in [("first", first), ("second", second)] {
            let mut input = prompt(
                &format!("{session}-{turn}"),
                session,
                &format!(
                    "Decision: keep {session} {turn} isolated\nReason: ownership of capture context"
                ),
            );
            input.context = WorkContext {
                project_id: project_id.map(str::to_owned),
                ..WorkContext::default()
            };
            assert!(
                !db.store
                    .capture(&me, input.clone())
                    .await
                    .unwrap()
                    .duplicate
            );
            if turn == "first" {
                assert!(db.store.end_session(&me, session).await.unwrap());
            }
            assert!(db.store.capture(&me, input).await.unwrap().duplicate);
        }
        assert!(db.store.end_session(&me, session).await.unwrap());
        assert_eq!(
            db.store.distill_session(&me, session).await.unwrap().notes,
            2
        );
    }
    let scopes: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT scope, project_id FROM memories WHERE owner_id = $1 AND kind = 'decision'",
    )
    .bind(&me)
    .fetch_all(db.store.pool())
    .await
    .unwrap();
    assert_eq!(scopes, vec![("personal".to_owned(), None); 6]);
    db.finish().await;
}

#[tokio::test]
async fn ending_a_session_queues_distill_and_distill_writes_notes_and_one_handoff() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    assert!(
        !db.store.end_session(&me, "never-seen").await.unwrap(),
        "nothing to distill"
    );

    db.store
        .capture(
            &me,
            prompt(
                "e1",
                "s1",
                "Decision: use pgvector\nReason: one database\nTODO: wire the worker",
            ),
        )
        .await
        .unwrap();
    assert!(db.store.checkpoint_session(&me, "s1").await.unwrap());
    assert!(
        db.store.end_session(&me, "s1").await.unwrap(),
        "end queues again, still one pending job"
    );
    let jobs = db
        .store
        .claim_jobs(cairn_core::process::jobs::JobKind::Distill, 10)
        .await
        .unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].key, distill_key(&me, "s1"));

    let report = db.store.distill_session(&me, "s1").await.unwrap();
    assert_eq!((report.notes, report.handoff), (1, true));
    let all = db
        .store
        .list(&me, &ListFilter::default())
        .await
        .unwrap()
        .memories;
    let decision = all
        .iter()
        .find(|m| m.kind == Kind::Decision)
        .expect("typed note");
    assert_eq!(
        (decision.scope, decision.reason.as_str()),
        (Scope::Personal, "one database")
    );
    let handoff = all
        .iter()
        .find(|m| m.kind == Kind::Handoff)
        .expect("handoff");
    assert!(handoff.expires_at.is_none());
    assert_eq!(
        handoff.fields.to_json()["next_steps"][0],
        "TODO: wire the worker"
    );

    // Distilling the same captures again does not add a second handoff.
    let again = db.store.distill_session(&me, "s1").await.unwrap();
    assert!(!again.handoff);
    let all = db
        .store
        .list(&me, &ListFilter::default())
        .await
        .unwrap()
        .memories;
    assert_eq!(all.iter().filter(|m| m.kind == Kind::Handoff).count(), 1);
    assert_eq!(all.iter().filter(|m| m.kind == Kind::Decision).count(), 1);

    let empty = db
        .store
        .distill_session(&me, "ghost")
        .await
        .expect_err("nothing retained");
    assert!(is_empty_session(&empty.to_string()), "{empty}");

    // A forgotten handoff is not resurrected.
    db.store.forget(&me, &handoff.id).await.unwrap();
    assert!(!db.store.distill_session(&me, "s1").await.unwrap().handoff);
    db.finish().await;
}

#[tokio::test]
async fn sweep_closes_idle_sessions_and_deletes_old_rows() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    db.store
        .capture(&me, observation("e1", "idle", "TODO: later"))
        .await
        .unwrap();
    db.store
        .capture(&me, observation("e2", "busy", "TODO: now"))
        .await
        .unwrap();
    sqlx::query("UPDATE observations SET captured_at = now() - interval '2 hours' WHERE session_id = 'idle'")
        .execute(db.store.pool())
        .await
        .unwrap();
    let note = db
        .store
        .save(
            &me,
            cairn_store::testing::save_input(
                serde_json::json!({"kind":"note","title":"old title for tests","summary":"s is a summary of the test"}),
            ),
            &WorkContext::default(),
        )
        .await
        .unwrap();
    sqlx::query("UPDATE memories SET expires_at = now() - interval '31 days' WHERE memory_id = $1")
        .bind(&note.id)
        .execute(db.store.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE observations SET expires_at = now() - interval '1 day' WHERE session_id = 'busy'",
    )
    .execute(db.store.pool())
    .await
    .unwrap();

    let report = db.store.sweep().await.unwrap();
    assert_eq!(
        (
            report.sessions_closed,
            report.memories_deleted,
            report.observations_deleted
        ),
        (1, 0, 1)
    );
    let jobs = db
        .store
        .claim_jobs(cairn_core::process::jobs::JobKind::Distill, 10)
        .await
        .unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].key, distill_key(&me, "idle"));
    assert_eq!(
        db.store.sweep().await.unwrap().sessions_closed,
        0,
        "closed sessions are not closed twice"
    );
    db.finish().await;
}

/// A memory far past `expires_at` is still there after sweep, and a new note has no TTL.
#[tokio::test]
async fn sweep_never_deletes_or_expires_memories() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let kinds = [
        ("decision", true),
        ("rule", true),
        ("gotcha", true),
        ("procedure", true),
        ("fact", true),
        ("preference", true),
        ("note", false),
    ];
    for (kind, needs_reason) in kinds {
        let mut body = serde_json::json!({
            "kind": kind,
            "title": format!("{kind} title for tests"),
            "summary": format!("{kind} summary is long enough for the test"),
        });
        if needs_reason {
            body["reason"] = serde_json::json!("because the test says why");
        }
        if kind == "gotcha" {
            body["fields"] = serde_json::json!({
                "symptom": "the client hangs",
                "cause": "no timeout",
                "fix": "set the timeout explicitly in the client"
            });
        }
        if kind == "procedure" {
            body["fields"] = serde_json::json!({"steps": ["open the gate", "close the gate"]});
        }
        let saved = db
            .store
            .save(&me, cairn_store::testing::save_input(body), &work)
            .await
            .unwrap();
        let memory = db.store.get(&me, &saved.id).await.unwrap();
        assert!(
            memory.expires_at.is_none(),
            "{kind} expires_at = {:?}",
            memory.expires_at
        );
    }
    let old = db
        .store
        .save(
            &me,
            cairn_store::testing::save_input(serde_json::json!({
                "kind": "fact",
                "title": "Ancient fact title",
                "summary": "Ancient fact summary is long enough",
                "reason": "because the test says why"
            })),
            &work,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE memories SET expires_at = now() - interval '400 days' WHERE memory_id = $1",
    )
    .bind(&old.id)
    .execute(db.store.pool())
    .await
    .unwrap();
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM memories")
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    let report = db.store.sweep().await.unwrap();
    assert_eq!(report.memories_deleted, 0);
    let after: i64 = sqlx::query_scalar("SELECT count(*) FROM memories")
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    assert_eq!(after, before);
    let still = db.store.get(&me, &old.id).await.expect("expired row stays");
    assert_eq!(still.title, "Ancient fact title");
    let found = db
        .store
        .search(
            &me,
            "Ancient fact title",
            None,
            5,
            1200,
            &cairn_core::retrieve::filter::Filter::default(),
        )
        .await
        .unwrap();
    assert!(
        found.results.iter().any(|card| card.id == old.id),
        "lexical search still returns it: {found:?}"
    );
    db.finish().await;
}

#[tokio::test]
async fn withdrawn_promoted_copy_stays_active() {
    use cairn_core::memory::Status;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project, _) = db
        .store
        .init_project(&me, "github.com/acme/one", None)
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project.project_id),
        ..WorkContext::default()
    };
    let one = db
        .store
        .save(&me, cairn_store::testing::rule("Source one rule"), &work)
        .await
        .unwrap()
        .id;
    let two = db
        .store
        .save(&me, cairn_store::testing::rule("Source two rule"), &work)
        .await
        .unwrap()
        .id;
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, reason, evidence_hash, identity_hash, origin)
         VALUES ('mem_global_copy', $1, 'global', 'rule', 'Global copy title', 'Global copy summary is long enough', 'because the test says why', 'eg', 'ig', 'system')",
    )
    .bind(&me)
    .execute(db.store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO links (source_id, target_id, relation, origin) VALUES
           ('mem_global_copy', $1, 'relates', 'auto'),
           ('mem_global_copy', $2, 'relates', 'auto')",
    )
    .bind(&one)
    .bind(&two)
    .execute(db.store.pool())
    .await
    .unwrap();
    db.store.forget(&me, &one).await.unwrap();
    assert_eq!(db.store.reconcile_promoted().await.unwrap(), (0, 0));
    let copy = db.store.get(&me, "mem_global_copy").await.unwrap();
    assert_eq!(copy.status, Status::Active);
    let links: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM links WHERE source_id = 'mem_global_copy' AND relation = 'relates'",
    )
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(links, 2);
    db.finish().await;
}

#[tokio::test]
async fn repeated_command_results_stay_in_order() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    for (event, ok) in [("e1", Some(false)), ("e2", Some(true)), ("e3", Some(false))] {
        let mut input = observation(event, "s1", "cargo test");
        input.kind = cairn_core::capture::CaptureKind::Command;
        input.ok = ok;
        let stored = db.store.capture(&me, input).await.unwrap();
        assert!(!stored.duplicate, "{event}");
    }
    let mut replay = observation("e3", "s1", "cargo test");
    replay.kind = cairn_core::capture::CaptureKind::Command;
    replay.ok = Some(false);
    assert!(db.store.capture(&me, replay).await.unwrap().duplicate);
    let rows = db.store.session_observations(&me, "s1").await.unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows.last().unwrap().ok, Some(false));
    db.finish().await;
}

#[tokio::test]
async fn same_session_same_content_is_duplicate() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let first = db
        .store
        .capture(&me, observation("e1", "s1", "cargo test"))
        .await
        .unwrap();
    assert!(!first.duplicate);
    // A new event id with the same content in the same session writes nothing.
    let again = db
        .store
        .capture(&me, observation("e2", "s1", "cargo test"))
        .await
        .unwrap();
    assert!(again.accepted && again.duplicate);
    assert_eq!(again.event_id, "e2");
    assert_eq!(
        db.store
            .session_observations(&me, "s1")
            .await
            .unwrap()
            .len(),
        1
    );
    // Another session, another kind, or another person is not a duplicate.
    assert!(
        !db.store
            .capture(&me, observation("e3", "s2", "cargo test"))
            .await
            .unwrap()
            .duplicate
    );
    let mut command = observation("e4", "s1", "cargo test");
    command.kind = cairn_core::capture::CaptureKind::Command;
    assert!(!db.store.capture(&me, command).await.unwrap().duplicate);
    let other = db.person("other").await;
    assert!(
        !db.store
            .capture(&other, observation("e5", "s1", "cargo test"))
            .await
            .unwrap()
            .duplicate
    );
    db.finish().await;
}

#[tokio::test]
async fn kind_ok_role_and_source_are_stored() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let mut input = observation("e1", "s1", "cargo test\nexit 101: boom");
    input.kind = cairn_core::capture::CaptureKind::Command;
    input.ok = Some(false);
    db.store.capture(&me, input).await.unwrap();
    db.store
        .capture(&me, observation("e2", "s1", "done"))
        .await
        .unwrap();
    let stored = db.store.session_observations(&me, "s1").await.unwrap();
    let key = |i: usize| {
        let o = &stored[i];
        (o.kind.as_str(), o.ok, o.role.as_str(), o.source.as_str())
    };
    assert_eq!(key(0), ("command", Some(false), "tool", "command"));
    assert_eq!(key(1), ("assistant", None, "assistant", "assistant"));
    db.finish().await;
}

#[tokio::test]
async fn brief_session_keeps_recent_files_across_captures() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext {
        repository: Some("github.com/acme/cairn".into()),
        branch: Some("main".into()),
        ..WorkContext::default()
    };
    let files = vec!["src/a.rs".to_owned(), "password=hunter2".to_owned()];
    db.store
        .record_session_files(&me, "s1", &work, &files, None)
        .await
        .unwrap();
    db.store
        .capture(&me, observation("e1", "s1", "work"))
        .await
        .unwrap();
    let context: serde_json::Value = sqlx::query_scalar(
        "SELECT context FROM sessions WHERE person_id = $1 AND session_id = 's1'",
    )
    .bind(&me)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(context["recent_files"][0], "src/a.rs");
    assert!(
        !context["recent_files"][1]
            .as_str()
            .unwrap()
            .contains("hunter2")
    );
    assert_eq!(context["branch"], "main");
    // A session opened by the brief has nothing to distill.
    assert!(!db.store.end_session(&me, "unused").await.unwrap());
    db.finish().await;
}

async fn session_project(db: &TestDb, person: &str, session: &str) -> Option<String> {
    sqlx::query_scalar("SELECT project_id FROM sessions WHERE person_id = $1 AND session_id = $2")
        .bind(person)
        .bind(session)
        .fetch_one(db.store.pool())
        .await
        .unwrap()
}

fn repo_observation(event: &str, session: &str, repository: &str) -> ObservationInput {
    serde_json::from_value(serde_json::json!({
        "event_id": event,
        "session_id": session,
        "content": format!("captured {event}"),
        "kind": "assistant",
        "context": {"repository": repository, "branch": "main"}
    }))
    .unwrap()
}

/// One member project for the repository attaches; two, or none, stays personal.
#[tokio::test]
async fn repository_fallback_needs_exactly_one_membership() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let repo = "github.com/acme/widgets";
    let owner_a = db.person("owner-a").await;
    let owner_b = db.person("owner-b").await;
    let member = db.person("member").await;
    let stranger = db.person("stranger").await;
    let (first, _) = db
        .store
        .init_project(&owner_a, repo, Some("Widgets"))
        .await
        .unwrap();
    let (second, _) = db
        .store
        .init_project(&owner_b, repo, Some("Fork"))
        .await
        .unwrap();
    db.store
        .join_project(&member, &first.project_id, None)
        .await
        .unwrap();

    db.store
        .capture(&member, repo_observation("one", "s-one", repo))
        .await
        .unwrap();
    assert_eq!(
        session_project(&db, &member, "s-one").await.as_deref(),
        Some(first.project_id.as_str()),
        "exactly one membership attaches"
    );
    // The case the personal-session fixture must not hit: no project id, but this repository
    // is the person's only project, so the session and its distilled note attach.
    let mut decision = repo_observation("decide", "s-decide", repo);
    decision.content =
        "Decision: keep the queue in Postgres\nReason: one database is enough here".to_owned();
    db.store.capture(&member, decision).await.unwrap();
    assert!(
        db.store
            .distill_session(&member, "s-decide")
            .await
            .unwrap()
            .notes
            >= 1
    );
    let (note_project, rank): (Option<String>, String) = sqlx::query_as(
        "SELECT project_id, rank FROM memories WHERE owner_id = $1 AND kind = 'decision'",
    )
    .bind(&member)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(
        (note_project.as_deref(), rank.as_str()),
        (Some(first.project_id.as_str()), "candidate")
    );
    let saved = db
        .store
        .save(
            &member,
            cairn_store::testing::rule("Repository fallback save"),
            &WorkContext {
                repository: Some(repo.into()),
                ..WorkContext::default()
            },
        )
        .await
        .unwrap();
    let saved_project: Option<String> =
        sqlx::query_scalar("SELECT project_id FROM memories WHERE memory_id = $1")
            .bind(&saved.id)
            .fetch_one(db.store.pool())
            .await
            .unwrap();
    assert_eq!(saved_project.as_deref(), Some(first.project_id.as_str()));

    db.store
        .join_project(&member, &second.project_id, None)
        .await
        .unwrap();
    db.store
        .capture(&member, repo_observation("two", "s-two", repo))
        .await
        .unwrap();
    assert_eq!(
        session_project(&db, &member, "s-two").await,
        None,
        "two memberships stay personal"
    );

    db.store
        .capture(&stranger, repo_observation("out", "s-out", repo))
        .await
        .unwrap();
    assert_eq!(session_project(&db, &stranger, "s-out").await, None);
    assert!(
        !db.store
            .is_member(&stranger, &first.project_id)
            .await
            .unwrap()
    );
    assert!(
        !db.store
            .is_member(&stranger, &second.project_id)
            .await
            .unwrap(),
        "a non-member learns nothing and joins nothing"
    );

    let (local, _) = db
        .store
        .init_project(&member, "local:widget", None)
        .await
        .unwrap();
    db.store
        .capture(
            &member,
            repo_observation("local", "s-local", "local:widget"),
        )
        .await
        .unwrap();
    assert_eq!(
        session_project(&db, &member, "s-local").await,
        None,
        "local: is not a repository fallback"
    );
    assert_ne!(
        session_project(&db, &member, "s-local").await.as_deref(),
        Some(local.project_id.as_str())
    );
    db.finish().await;
}

#[tokio::test]
async fn handoff_chain_link_has_system_origin() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    db.store
        .capture(&me, prompt("e1", "s1", "TODO: step 1 in chain"))
        .await
        .unwrap();
    assert!(db.store.checkpoint_session(&me, "s1").await.unwrap());
    assert!(db.store.end_session(&me, "s1").await.unwrap());
    let r1 = db.store.distill_session(&me, "s1").await.unwrap();
    assert!(r1.handoff, "first handoff written");

    db.store
        .capture(&me, prompt("e2", "s2", "TODO: step 2 in chain"))
        .await
        .unwrap();
    assert!(db.store.checkpoint_session(&me, "s2").await.unwrap());
    assert!(db.store.end_session(&me, "s2").await.unwrap());
    let r2 = db.store.distill_session(&me, "s2").await.unwrap();
    assert!(r2.handoff, "second handoff written");

    let (relation, origin): (String, String) =
        sqlx::query_as("SELECT relation, origin FROM links WHERE relation = 'supersedes'")
            .fetch_one(db.store.pool())
            .await
            .unwrap();
    assert_eq!(relation, "supersedes");
    assert_eq!(
        origin, "system",
        "new chain link written with origin 'system'"
    );
    db.finish().await;
}

#[tokio::test]
async fn lookup_log_swept_after_14_days() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("lookup-sweep").await;
    sqlx::query("INSERT INTO lookup_log (person_id,kind,at) VALUES ($1,'search',now()-interval '15 days'),($1,'search',now()-interval '13 days')")
        .bind(&me).execute(db.store.pool()).await.unwrap();
    sqlx::query("INSERT INTO fixes(fix_id,detector,fingerprint,fix_type,status,first_seen_at,last_seen_at) VALUES ('fix','test','test','report','done',now()-interval '90 days',now()-interval '90 days')")
        .execute(db.store.pool()).await.unwrap();
    let tables: Vec<String> = sqlx::query_scalar("SELECT tablename FROM pg_tables WHERE schemaname=current_schema() AND tablename <> 'lookup_log' ORDER BY tablename")
        .fetch_all(db.store.pool()).await.unwrap();
    let mut before = Vec::new();
    for table in &tables {
        before.push(
            sqlx::query_scalar::<_, i64>(&format!("SELECT count(*) FROM {table}"))
                .fetch_one(db.store.pool())
                .await
                .unwrap(),
        );
    }
    db.store.sweep().await.unwrap();
    for (table, expected) in tables.iter().zip(before) {
        let count: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(db.store.pool())
            .await
            .unwrap();
        assert!(count >= expected, "{table} lost rows");
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM lookup_log")
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);
    db.finish().await;
}

#[tokio::test]
async fn hermes_chat_distill_keeps_the_tag_on_every_derived_memory() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let person = db.person("chat-owner").await;
    let chat_id = "a".repeat(64);
    let thread_id = "c".repeat(64);
    let session_id = format!("hchat_{}", "d".repeat(32));
    let chat = serde_json::json!({
        "platform": "discord", "kind": "group", "chat_id_hash": chat_id,
        "thread_id_hash": thread_id,
    });
    let mut input = prompt(
        "e1",
        &session_id,
        "Decision: use pgvector for the chat archive\nReason: keep one database\nTODO: wire the chat worker",
    );
    input.context = serde_json::from_value(serde_json::json!({"chat": chat})).unwrap();
    db.store.capture(&person, input).await.unwrap();
    for table in ["sessions", "observations"] {
        let context =
            format!("SELECT context->'chat' FROM {table} WHERE person_id = $1 AND session_id = $2");
        let stored: serde_json::Value = sqlx::query_scalar(&context)
            .bind(&person)
            .bind(&session_id)
            .fetch_one(db.store.pool())
            .await
            .unwrap();
        assert_eq!(stored, chat);
        let mut legacy = chat.clone();
        legacy["sender_id_hash"] = "b".repeat(64).into();
        legacy["owner"] = true.into();
        sqlx::query(&format!(
            "UPDATE {table} SET context = jsonb_set(context, '{{chat}}', $1)"
        ))
        .bind(legacy)
        .execute(db.store.pool())
        .await
        .unwrap();
    }
    for _ in 0..2 {
        sqlx::raw_sql(include_str!(
            "../../../migrations/0024_hermes_route_privacy.sql"
        ))
        .execute(db.store.pool())
        .await
        .unwrap();
    }
    for table in ["sessions", "observations"] {
        let stored: serde_json::Value =
            sqlx::query_scalar(&format!("SELECT context->'chat' FROM {table}"))
                .fetch_one(db.store.pool())
                .await
                .unwrap();
        assert_eq!(stored, chat);
    }
    assert!(db.store.end_session(&person, &session_id).await.unwrap());
    let report = db
        .store
        .distill_session(&person, &session_id)
        .await
        .unwrap();
    assert!(report.notes > 0 && report.handoff, "{report:?}");
    let tags: Vec<(Option<String>, String, String)> =
        sqlx::query_as("SELECT chat_id_hash, scope, rank FROM memories WHERE owner_id = $1")
            .bind(&person)
            .fetch_all(db.store.pool())
            .await
            .unwrap();
    assert!(tags.len() >= 2);
    assert!(
        tags.iter()
            .all(|(id, scope, rank)| id.as_deref() == Some(chat_id.as_str())
                && scope == "personal"
                && rank == "candidate")
    );
    db.finish().await;
}

#[tokio::test]
async fn observation_order_survives_wall_clock_rollback() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let person = db.person("ordered").await;
    let pool = db.store.pool();
    db.store
        .capture(&person, observation("old", "s", "historical"))
        .await
        .unwrap();
    // A historical observation has no order and sorts before new rows even if its clock ran ahead.
    sqlx::query("UPDATE observations SET observation_order = NULL, captured_at = now() + interval '1 day' WHERE event_id = 'old'")
        .execute(pool).await.unwrap();
    db.store
        .capture(&person, observation("first", "s", "first new event"))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE observations SET captured_at = now() - interval '1 day' WHERE event_id = 'first'",
    )
    .execute(pool)
    .await
    .unwrap();
    db.store
        .capture(&person, observation("second", "s", "next new event"))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE observations SET captured_at = now() - interval '2 days' WHERE event_id = 'second'",
    )
    .execute(pool)
    .await
    .unwrap();
    let ordered = db.store.session_observations(&person, "s").await.unwrap();
    let ids: Vec<&str> = ordered.iter().map(|row| row.event_id.as_str()).collect();
    assert_eq!(ids, ["old", "first", "second"]);
    db.finish().await;
}

#[tokio::test]
async fn sweep_does_not_close_a_session_refreshed_while_waiting() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("race").await;
    let pool = db.store.pool();
    db.store
        .capture(&me, observation("old", "s", "initial event"))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE observations SET captured_at = now() - interval '2 hours' WHERE event_id = 'old'",
    )
    .execute(pool)
    .await
    .unwrap();

    // Hold the session row lock in a capture transaction before inserting its new observation.
    let mut capture_tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE sessions SET pending_since = COALESCE(pending_since, now())
          WHERE person_id = $1 AND session_id = 's'",
    )
    .bind(&me)
    .execute(&mut *capture_tx)
    .await
    .unwrap();
    let txid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
        .fetch_one(&mut *capture_tx)
        .await
        .unwrap();

    let sweep_store = db.store.clone();
    let mut sweep_task = tokio::spawn(async move { sweep_store.sweep().await });
    let mut sweep_result = None;

    // Wait until sweep either skips the locked row or blocks waiting on this capture transaction.
    let wait_for_barrier = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                     SELECT 1 FROM pg_locks
                      WHERE locktype = 'transactionid'
                        AND NOT granted
                        AND transactionid::text = $1
                 )",
            )
            .bind(&txid)
            .fetch_one(pool)
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::task::yield_now().await;
        }
    });
    tokio::select! {
        res = &mut sweep_task => {
            sweep_result = Some(res.unwrap().unwrap());
        }
        waited = wait_for_barrier => {
            waited.expect("sweep neither skipped the locked session nor waited on it");
        }
    }

    sqlx::query(
        "INSERT INTO observations (person_id, event_id, session_id, role, source, kind, content, content_hash, captured_at, expires_at)
         VALUES ($1, 'fresh', 's', 'user', 'prompt', 'prompt', 'fresh event', 'hash-fresh', now(), now() + interval '1 day')",
    )
    .bind(&me)
    .execute(&mut *capture_tx)
    .await
    .unwrap();
    capture_tx.commit().await.unwrap();

    let report = match sweep_result {
        Some(report) => report,
        None => sweep_task.await.unwrap().unwrap(),
    };
    assert_eq!(
        report.sessions_closed, 0,
        "sweep closed a refreshed session"
    );
    let state: (bool, Option<String>, i64) = sqlx::query_as(
        "SELECT ended_at IS NULL, close_provenance, run_generation
           FROM sessions WHERE person_id = $1 AND session_id = 's'",
    )
    .bind(&me)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(state, (true, None, 1));
    let distill_jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = 'distill'")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(distill_jobs, 0, "sweep queued distill for a refreshed run");

    db.store
        .capture(&me, observation("next", "s", "after refresh"))
        .await
        .unwrap();
    let generation: i64 = sqlx::query_scalar(
        "SELECT run_generation FROM sessions WHERE person_id = $1 AND session_id = 's'",
    )
    .bind(&me)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(generation, 1, "generation advanced mid-run");
    db.finish().await;
}
