mod common;

use common::App;
use serde_json::{Value, json};
use tokio::sync::oneshot;

const PROOF: &str = "test-installation-proof-01-test-installation-proof-01";

/// These tests run side by side on one database, so the 400 ms the product allows a rule poll can
/// pass before it commits. `retrieve.rs` holds the deadline's own test. Debug builds only; set
/// once, before any request.
async fn patient_app() -> Option<App> {
    static PATIENT: std::sync::Once = std::sync::Once::new();
    PATIENT.call_once(|| unsafe {
        std::env::set_var("CAIRN_TEST_RECALL_TIMEOUT_MS", "30000");
    });
    App::new().await
}

fn input(session: &str, event: &str, content: &str) -> Value {
    json!({"session_id": session, "event_id": event, "kind": "prompt", "content": content})
}

fn entry(sequence: i64, transport: &str, kind: &str, body: Value) -> Value {
    json!({
        "sequence": sequence, "transport_id": transport,
        "entry": {"version": 1, "kind": kind, "body": body}
    })
}

fn capture(sequence: i64, session: &str, event: &str) -> Value {
    entry(sequence, event, "capture", input(session, event, event))
}

async fn claim(app: &App, token: &str, session: &str) -> Value {
    app.post(
        "hook-writer/claim",
        json!({"session_id": session, "installation_proof": PROOF}),
        token,
    )
    .await["writer_epoch"]
        .clone()
}

async fn apply(app: &App, token: &str, session: &str, epoch: &Value, entries: Vec<Value>) -> Value {
    app.post(
        "hook-events",
        json!({
            "session_id": session, "writer_epoch": epoch, "installation_proof": PROOF,
            "entries": entries
        }),
        token,
    )
    .await
}

async fn writer(app: &App, token: &str, session: &str) -> Value {
    app.post(
        "hook-writer/enroll",
        json!({"installation_proof": PROOF}),
        token,
    )
    .await;
    claim(app, token, session).await
}

#[tokio::test]
async fn framing_gaps_conflicts_and_independent_prefixes() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let a = writer(&app, &device, "a").await;
    let b = claim(&app, &device, "b").await;

    let bad_frame = app
        .send(
            "POST",
            "hook-events",
            json!({
                "session_id": "a", "writer_epoch": a, "installation_proof": PROOF,
                "entries": [capture(1, "a", "a1"), capture(3, "a", "a3")]
            }),
            Some(&device),
        )
        .await;
    assert_eq!(bad_frame.0, 400, "{bad_frame:?}");
    let gap = apply(&app, &device, "a", &a, vec![capture(2, "a", "a2")]).await;
    assert_eq!(gap["committed_through"], 0);
    assert_eq!(gap["blocked"]["reason"], "sequence_gap");

    let invalid = apply(
        &app,
        &device,
        "a",
        &a,
        vec![
            capture(1, "a", "a1"),
            capture(2, "b", "wrong-session"),
            capture(3, "a", "a3"),
        ],
    )
    .await;
    assert_eq!(invalid["committed_through"], 1);
    assert_eq!(invalid["blocked"]["sequence"], 2);
    assert_eq!(invalid["blocked"]["reason"], "invalid_entry");
    assert_eq!(
        apply(&app, &device, "b", &b, vec![capture(1, "b", "b1")]).await["committed_through"],
        1
    );
    let again = apply(
        &app,
        &device,
        "a",
        &a,
        vec![capture(1, "a", "a1"), capture(2, "a", "a2")],
    )
    .await;
    assert_eq!(again["committed_through"], 2);
    assert_eq!(again["outcomes"][0], invalid["outcomes"][0]);
    let pool = app.db.store.pool();
    let mut occupied = Vec::new();
    for _ in 1..pool.options().get_max_connections() {
        occupied.push(pool.acquire().await.unwrap());
    }
    let mut duplicate = capture(3, "a", "business-copy");
    duplicate["entry"]["body"]["content"] = json!("a1");
    let one_connection = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        apply(&app, &device, "a", &a, vec![duplicate]),
    )
    .await
    .unwrap();
    assert_eq!(one_connection["outcomes"][0]["result"], "duplicate");
    drop(occupied);

    assert_eq!(
        apply(&app, &device, "a", &a, vec![capture(1, "a", "different")]).await["blocked"]["reason"],
        "identity_conflict"
    );
    let mut reused = capture(4, "a", "a4");
    reused["transport_id"] = json!("a1");
    assert_eq!(
        apply(&app, &device, "a", &a, vec![reused]).await["blocked"]["reason"],
        "identity_conflict"
    );

    let ack = app
        .post(
            "hook-events/ack",
            json!({
                "session_id": "a", "writer_epoch": a, "installation_proof": PROOF, "through": 2
            }),
            &device,
        )
        .await;
    assert_eq!(ack["compacted_through"], 2);
    let exact = apply(&app, &device, "a", &a, vec![capture(1, "a", "a1")]).await;
    assert_eq!(exact["outcomes"][0]["result"], "captured");
    assert_eq!(exact["outcomes"][0]["generation"], 1);
    assert_eq!(exact["committed_through"], 3);
    app.finish().await;
}

#[tokio::test]
async fn close_for_swept_run_does_not_close_a_resumed_run() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let epoch = writer(&app, &device, "s").await;
    let pool = app.db.store.pool();
    apply(&app, &device, "s", &epoch, vec![capture(1, "s", "first")]).await;
    sqlx::query("UPDATE observations SET captured_at = now() - interval '47 hours'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(app.db.store.sweep().await.unwrap().sessions_closed, 1);
    let swept: String = sqlx::query_scalar("SELECT ended_at::text FROM sessions")
        .fetch_one(pool)
        .await
        .unwrap();
    let close = |sequence, transport| {
        entry(
            sequence,
            transport,
            "close",
            json!({
                "session_id": "s", "generation": 1, "close_id": "close-one", "nudge_asked": true
            }),
        )
    };
    let ended = apply(&app, &device, "s", &epoch, vec![close(2, "close-first")]).await;
    assert_eq!(ended["outcomes"][0]["result"], "closed");
    assert_eq!(
        sqlx::query_as::<_, (String, bool)>("SELECT ended_at::text, nudge_asked FROM sessions")
            .fetch_one(pool)
            .await
            .unwrap(),
        (swept, true)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM jobs WHERE kind = 'distill'")
            .fetch_one(pool)
            .await
            .unwrap(),
        1
    );
    let reopened = apply(&app, &device, "s", &epoch, vec![capture(3, "s", "resumed")]).await;
    assert_eq!(reopened["outcomes"][0]["generation"], 2);
    let repeat = apply(
        &app,
        &device,
        "s",
        &epoch,
        vec![
            close(2, "close-first"),
            capture(3, "s", "resumed"),
            close(4, "close-again"),
        ],
    )
    .await;
    assert_eq!(repeat["committed_through"], 4);
    assert_eq!(repeat["outcomes"][2]["result"], "no_op");
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT ended_at IS NULL FROM sessions")
            .fetch_one(pool)
            .await
            .unwrap()
    );
    app.finish().await;
}

#[tokio::test]
async fn discovery_says_whether_a_session_still_has_a_run_to_end() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let epoch = writer(&app, &device, "s").await;
    let ended = async |session: &str| {
        app.post(
            "hook-writer/discover",
            json!({"session_id": session}),
            &device,
        )
        .await["session_claim"]["run_ended"]
            .clone()
    };
    assert_eq!(ended("never-stored").await, true);
    apply(&app, &device, "s", &epoch, vec![capture(1, "s", "first")]).await;
    assert_eq!(ended("s").await, false, "an open run is not ended");
    sqlx::query("UPDATE observations SET captured_at = now() - interval '31 minutes'")
        .execute(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(app.db.store.sweep().await.unwrap().sessions_closed, 1);
    assert_eq!(ended("s").await, true);
    app.finish().await;
}

#[tokio::test]
async fn scope_and_legacy_fences_apply_before_retry() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let alternate = app.device(&web, "alternate").await;
    let stranger = app.member(&web, "stranger").await;
    let stranger = app.device(&stranger, "stranger").await;
    let session = "hchat_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let chat = json!({
        "platform": "matrix", "kind": "group", "chat_id_hash": "a".repeat(64), "thread_id_hash": "b".repeat(64)
    });
    app.post(
        "hook-writer/enroll",
        json!({"installation_proof": PROOF}),
        &device,
    )
    .await;
    let epoch = app
        .post(
            "hook-writer/claim",
            json!({
                "session_id": session, "installation_proof": PROOF, "context": {"chat": chat}
            }),
            &device,
        )
        .await["writer_epoch"]
        .clone();
    let mut event = capture(1, session, "chat");
    event["entry"]["body"]["context"]["chat"] = chat;
    let accepted = apply(&app, &device, session, &epoch, vec![event.clone()]).await;
    assert_eq!(accepted["committed_through"], 1, "{accepted}");
    for key in ["chat_id_hash", "thread_id_hash"] {
        let mut wrong = event.clone();
        wrong["entry"]["body"]["context"]["chat"][key] = json!("c".repeat(64));
        let result = apply(&app, &device, session, &epoch, vec![wrong]).await;
        assert_eq!(result["blocked"]["reason"], "scope_denied", "{result}");
        assert_eq!(result["outcomes"], json!([]));
    }
    assert_eq!(app.send("POST", "hook-events", json!({
        "session_id": session, "writer_epoch": epoch, "installation_proof": PROOF, "entries": [event]
    }), Some(&stranger)).await.0, 401);
    for token in [&web, &alternate] {
        let end = app.send("POST", "session/end", json!({
            "session_id": session, "chat": {"platform": "matrix", "kind": "group", "chat_id_hash": "a".repeat(64), "thread_id_hash": "b".repeat(64)}
        }), Some(token)).await;
        assert_eq!(
            (end.0, &end.1["code"]),
            (401, &json!("ordered_writer_required"))
        );
    }
    let fenced = app
        .send(
            "POST",
            "observe",
            input("independent", "old", "old"),
            Some(&device),
        )
        .await;
    assert_eq!(
        (fenced.0, &fenced.1["code"]),
        (401, &json!("ordered_writer_required"))
    );
    app.post("observe", input("independent", "old", "old"), &alternate)
        .await;
    app.finish().await;
}

#[tokio::test]
async fn legacy_reconciliation_does_not_touch_or_recreate_the_observation() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let token = app.device(&web, "writer").await;
    let body = input("s", "legacy", "original");
    app.post("observe", body.clone(), &token).await;
    app.post("session/end", json!({"session_id": "s"}), &token)
        .await;
    let epoch = writer(&app, &token, "s").await;
    let request = |capture: Value| {
        json!({
            "session_id": "s", "writer_epoch": epoch, "installation_proof": PROOF, "capture": capture
        })
    };
    let reconciled = app
        .post(
            "hook-events/reconcile-legacy",
            request(body.clone()),
            &token,
        )
        .await;
    assert_eq!(reconciled["result"], "duplicate");
    let ends_before: String =
        sqlx::query_scalar("SELECT ended_at::text FROM sessions WHERE session_id = 's'")
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    let contender_owner = app.member(&web, "project-owner").await;
    let contender_device = app.device(&contender_owner, "project-owner").await;
    let wanted = app
        .project(&contender_device, "github.com/example/losing-project")
        .await;
    let contender = input("s", "loser", "same business event");
    let normalized = cairn_core::capture::normalize_observation(
        &serde_json::from_value(contender.clone()).unwrap(),
    )
    .unwrap();
    let mut contender = entry(1, "loser", "capture", contender);
    contender["entry"]["body"]["context"] = json!({"project_id": wanted, "branch": "loser"});
    let pool = app.db.store.pool();
    sqlx::raw_sql(
        "CREATE FUNCTION pause_losing_insert() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           IF NEW.event_id = 'loser' THEN PERFORM pg_advisory_xact_lock(41220009); END IF;
           RETURN NEW;
         END;
         $$;
         CREATE TRIGGER pause_losing_insert BEFORE INSERT ON observations
           FOR EACH ROW EXECUTE FUNCTION pause_losing_insert();",
    )
    .execute(pool)
    .await
    .unwrap();
    let mut race = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(41220009)")
        .execute(&mut *race)
        .await
        .unwrap();
    let inject = async {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let paused: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND objid = 41220009 AND NOT granted)",
                ).fetch_one(pool).await.unwrap();
                if paused { break; }
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        sqlx::query(
            "INSERT INTO observations (person_id,event_id,session_id,role,source,kind,content,content_hash,expires_at)
             SELECT person_id,'winner','s','user','prompt','prompt',$1,$2,now()+interval '1 day'
               FROM sessions WHERE session_id = 's'",
        ).bind(&normalized.content).bind(&normalized.content_hash).execute(&mut *race).await.unwrap();
        race.commit().await.unwrap();
    };
    let (applied, ()) = tokio::join!(apply(&app, &token, "s", &epoch, vec![contender]), inject);
    assert_eq!(applied["outcomes"][0]["result"], "duplicate", "{applied}");
    assert_eq!(sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
        "SELECT ended_at::text, project_id, context->>'branch' FROM sessions WHERE session_id = 's'",
    ).fetch_one(pool).await.unwrap(), (ends_before, None, None));
    let member: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM project_members m JOIN devices d USING (person_id) WHERE d.name = 'writer' AND m.project_id = $1)")
        .bind(wanted).fetch_one(pool).await.unwrap();
    assert!(!member);

    let pool = app.db.store.pool();
    let mut cleanup = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM observations WHERE event_id IN ('legacy', 'winner')")
        .execute(&mut *cleanup)
        .await
        .unwrap();
    let reconcile = app.post("hook-events/reconcile-legacy", request(body), &token);
    let (_, result) = tokio::join!(cleanup.commit(), reconcile);
    assert_eq!(result["result"], "unknown");
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT ended_at IS NOT NULL FROM sessions")
            .fetch_one(pool)
            .await
            .unwrap()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM observations")
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    app.finish().await;
}

#[tokio::test]
async fn ordered_brief_cursor_survives_a_delayed_reply_in_both_orders() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let token = app.device(&web, "writer").await;
    let other = app.device(&web, "other").await;
    let writer_enroll = app
        .post(
            "hook-writer/enroll",
            json!({"installation_proof": PROOF}),
            &token,
        )
        .await;
    let other_enroll = app
        .post(
            "hook-writer/enroll",
            json!({"installation_proof": PROOF}),
            &other,
        )
        .await;
    let pool = app.db.store.pool();
    let known_brief_at = "2026-01-01 12:34:56.789123+00";
    let expected_cursor = "2026-01-01 12:34:46.789123+00";
    let chat = json!({
        "platform": "matrix", "kind": "group",
        "chat_id_hash": "c".repeat(64), "thread_id_hash": "d".repeat(64)
    });

    for (session, brief_first, session_chat) in [
        ("brief-first", true, None),
        ("capture-first", false, None),
        (
            "hchat_cccccccccccccccccccccccccccccccc",
            true,
            Some(chat.clone()),
        ),
    ] {
        let context = match &session_chat {
            Some(chat) => json!({"branch": "main", "chat": chat}),
            None => json!({"branch": "main"}),
        };
        let epoch = app
            .post(
                "hook-writer/claim",
                json!({
                    "session_id": session, "installation_proof": PROOF, "context": context
                }),
                &token,
            )
            .await["writer_epoch"]
            .clone();
        let make_capture =
            |sequence: i64, event_id: &str, chain: &str, chat_override: Option<Value>| {
                let mut ev = capture(sequence, session, event_id);
                ev["entry"]["body"]["callback_chain"] = json!(chain);
                if let Some(chat) = chat_override.or_else(|| session_chat.clone()) {
                    ev["entry"]["body"]["context"]["chat"] = chat;
                }
                ev
            };
        if !brief_first {
            let ev = make_capture(1, session, "chain", None);
            apply(&app, &token, session, &epoch, vec![ev]).await;
        }
        let (committed, observed) = oneshot::channel();
        let (release, released) = oneshot::channel();
        let brief_context = context.clone();
        let delayed = async {
            let reply = app
                .post(
                    "session/brief",
                    json!({
                        "session_id": session,
                        "ordered": {"installation_proof": PROOF, "callback_chain": "chain"},
                        "recent_files": ["src/queue.rs", "token=abc123"],
                        "context": brief_context
                    }),
                    &token,
                )
                .await;
            committed.send(()).unwrap();
            released.await.unwrap();
            reply
        };
        let work = async {
            observed.await.unwrap();
            let row: Option<bool> = sqlx::query_scalar(
                "SELECT rule_recall_after IS NOT NULL FROM sessions WHERE session_id = $1",
            )
            .bind(session)
            .fetch_optional(pool)
            .await
            .unwrap();
            if brief_first {
                assert_eq!(
                    row, None,
                    "the brief must leave session creation to capture"
                );
                // Set brief_at to a distinct timestamp so capture time cannot pass this assertion.
                let updated = sqlx::query(
                    "UPDATE hook_brief_stages SET brief_at = $2::timestamptz WHERE session_id = $1",
                )
                .bind(session)
                .bind(known_brief_at)
                .execute(pool)
                .await
                .unwrap();
                assert_eq!(updated.rows_affected(), 1);

                // A transfer to another device and back keeps the stage for the chain that saw it.
                let to_other = app
                    .post(
                        "hook-writer/rebind",
                        json!({
                            "source_device_id": writer_enroll["device_id"],
                            "destination_device_id": other_enroll["device_id"],
                            "destination_installation_epoch": other_enroll["installation_epoch"],
                            "sessions": [{"session_id": session, "writer_epoch": epoch, "committed_through": 0}]
                        }),
                        &web,
                    )
                    .await;
                let other_epoch = &to_other["streams"][0]["writer_epoch"];
                let wrong_device =
                    make_capture(1, &format!("{session}-wrong-dev"), "moved-away-chain", None);
                assert_eq!(
                    apply(&app, &other, session, other_epoch, vec![wrong_device]).await["committed_through"],
                    1
                );
                assert_eq!(
                    sqlx::query_scalar::<_, i64>(
                        "SELECT count(*) FROM hook_brief_stages WHERE session_id = $1",
                    )
                    .bind(session)
                    .fetch_one(pool)
                    .await
                    .unwrap(),
                    1
                );
                assert_eq!(
                    sqlx::query_scalar::<_, Option<String>>(
                        "SELECT rule_recall_after::text FROM sessions WHERE session_id = $1",
                    )
                    .bind(session)
                    .fetch_one(pool)
                    .await
                    .unwrap(),
                    None
                );
                let back = app
                    .post(
                        "hook-writer/rebind",
                        json!({
                            "source_device_id": other_enroll["device_id"],
                            "destination_device_id": writer_enroll["device_id"],
                            "destination_installation_epoch": writer_enroll["installation_epoch"],
                            "sessions": [{"session_id": session, "writer_epoch": other_epoch, "committed_through": 1}]
                        }),
                        &web,
                    )
                    .await;
                let epoch = &back["streams"][0]["writer_epoch"];

                // Mismatched chat and thread attempts are denied without touching the stage.
                if let Some(chat) = &session_chat {
                    for key in ["chat_id_hash", "thread_id_hash"] {
                        let mut bad_chat = chat.clone();
                        bad_chat[key] = json!("e".repeat(64));
                        let bad = make_capture(
                            2,
                            &format!("{session}-bad-{key}"),
                            "chain",
                            Some(bad_chat),
                        );
                        assert_eq!(
                            apply(&app, &token, session, epoch, vec![bad]).await["blocked"]["reason"],
                            "scope_denied"
                        );
                    }
                    assert_eq!(
                        sqlx::query_scalar::<_, i64>(
                            "SELECT count(*) FROM hook_brief_stages WHERE session_id = $1",
                        )
                        .bind(session)
                        .fetch_one(pool)
                        .await
                        .unwrap(),
                        1
                    );
                }

                // Mismatched callback chain leaves the stage untouched.
                let wrong_chain =
                    make_capture(2, &format!("{session}-wrong-chain"), "other-chain", None);
                assert_eq!(
                    apply(&app, &token, session, epoch, vec![wrong_chain]).await["committed_through"],
                    2
                );
                assert_eq!(
                    sqlx::query_scalar::<_, i64>(
                        "SELECT count(*) FROM hook_brief_stages WHERE session_id = $1",
                    )
                    .bind(session)
                    .fetch_one(pool)
                    .await
                    .unwrap(),
                    1
                );

                // Matching capture consumes and deletes the stage with exact -10s subtraction.
                let matched = make_capture(3, &format!("{session}-matched"), "chain", None);
                assert_eq!(
                    apply(&app, &token, session, epoch, vec![matched]).await["committed_through"],
                    3
                );
                assert_eq!(
                    sqlx::query_scalar::<_, i64>(
                        "SELECT count(*) FROM hook_brief_stages WHERE session_id = $1",
                    )
                    .bind(session)
                    .fetch_one(pool)
                    .await
                    .unwrap(),
                    0
                );
                let (cursor, files): (String, Value) = sqlx::query_as(
                    "SELECT rule_recall_after::text, context->'recent_files' FROM sessions WHERE session_id = $1",
                )
                .bind(session)
                .fetch_one(pool)
                .await
                .unwrap();
                assert_eq!(cursor, expected_cursor);
                assert_eq!(files[0], "src/queue.rs");
                assert!(!files[1].as_str().unwrap().contains("abc123"));

                // A second capture cannot reset the cursor.
                let later = make_capture(4, &format!("{session}-later"), "chain", None);
                assert_eq!(
                    apply(&app, &token, session, epoch, vec![later]).await["committed_through"],
                    4
                );
                let after_second: String = sqlx::query_scalar(
                    "SELECT rule_recall_after::text FROM sessions WHERE session_id = $1",
                )
                .bind(session)
                .fetch_one(pool)
                .await
                .unwrap();
                assert_eq!(after_second, expected_cursor);
            } else {
                assert_eq!(row, Some(true));
                let (overlap, initial_cursor, files): (f64, String, Value) = sqlx::query_as(
                    "SELECT extract(epoch FROM clock_timestamp() - rule_recall_after)::float8, rule_recall_after::text, context->'recent_files' FROM sessions WHERE session_id = $1",
                )
                .bind(session)
                .fetch_one(pool)
                .await
                .unwrap();
                assert!((10.0..15.0).contains(&overlap), "{overlap}");
                assert_eq!(files[0], "src/queue.rs");
                assert!(!files[1].as_str().unwrap().contains("abc123"));
                let later = make_capture(2, &format!("{session}-later"), "chain", None);
                assert_eq!(
                    apply(&app, &token, session, &epoch, vec![later]).await["committed_through"],
                    2
                );
                let after_second: String = sqlx::query_scalar(
                    "SELECT rule_recall_after::text FROM sessions WHERE session_id = $1",
                )
                .bind(session)
                .fetch_one(pool)
                .await
                .unwrap();
                assert_eq!(after_second, initial_cursor);
            }
            if session_chat.is_none() {
                let title = format!("A later eligible rule for {session}");
                app.save(&token, json!({"kind": "rule", "title": title, "summary": "Use the later rule for this example", "reason": "Verifies first brief cursor"})).await;
                let poll = app
                    .post(
                        "session/new-rules",
                        json!({"session_id": session, "context": {}}),
                        &token,
                    )
                    .await;
                assert!(poll["text"].as_str().unwrap().contains(&title), "{poll}");
            }
            release.send(()).unwrap();
        };
        let (reply, ()) = tokio::join!(delayed, work);
        assert!(reply["run_observation"].is_object());
    }
    app.finish().await;
}

#[tokio::test]
async fn a_brief_stage_follows_its_session_to_another_device() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let token = app.device(&web, "writer").await;
    let other = app.device(&web, "other").await;
    let proof = json!({"installation_proof": PROOF});
    let source = app.post("hook-writer/enroll", proof.clone(), &token).await;
    let destination = app.post("hook-writer/enroll", proof, &other).await;
    let epoch = claim(&app, &token, "moved").await;
    // The brief is answered before any capture, so its time waits in a stage.
    app.post(
        "session/brief",
        json!({
            "session_id": "moved",
            "ordered": {"installation_proof": PROOF, "callback_chain": "chain"},
            "recent_files": [], "context": {"branch": "main"}
        }),
        &token,
    )
    .await;
    let moved = app
        .post(
            "hook-writer/rebind",
            json!({
                "source_device_id": source["device_id"],
                "destination_device_id": destination["device_id"],
                "destination_installation_epoch": destination["installation_epoch"],
                "sessions": [{"session_id": "moved", "writer_epoch": epoch, "committed_through": 0}]
            }),
            &web,
        )
        .await;
    let mut first = capture(1, "moved", "after-the-move");
    first["entry"]["body"]["callback_chain"] = json!("chain");
    let epoch = &moved["streams"][0]["writer_epoch"];
    assert_eq!(
        apply(&app, &other, "moved", epoch, vec![first]).await["committed_through"],
        1
    );
    let (stages, cursor): (i64, bool) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM hook_brief_stages WHERE session_id = 'moved'),
                rule_recall_after IS NOT NULL
           FROM sessions WHERE session_id = 'moved'",
    )
    .fetch_one(app.db.store.pool())
    .await
    .unwrap();
    assert_eq!((stages, cursor), (0, true));
}

#[tokio::test]
async fn a_replaced_device_is_taken_over_only_with_its_installation_proof() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let old = app.device(&web, "old").await;
    let new = app.device(&web, "new").await;
    let stranger = app.member(&web, "stranger").await;
    let theirs = app.device(&stranger, "theirs").await;
    let proof = json!({"installation_proof": PROOF});
    let source = app.post("hook-writer/enroll", proof.clone(), &old).await["device_id"].clone();
    let destination =
        app.post("hook-writer/enroll", proof.clone(), &new).await["device_id"].clone();
    app.post("hook-writer/enroll", proof, &theirs).await;
    let epoch = claim(&app, &old, "talk").await;
    let applied = apply(
        &app,
        &old,
        "talk",
        &epoch,
        vec![capture(1, "talk", "before")],
    )
    .await;
    assert_eq!(applied["committed_through"], 1);
    let request = |source: &Value, proof: &str| json!({"installation_proof": proof, "source_device_id": source, "session_id": "talk"});
    let take_over = async |body: Value, token: &str| {
        app.send("POST", "hook-writer/take-over", body, Some(token))
            .await
            .0
    };
    // A leaked old token alone: it has no other device of this installation to move from.
    let guessed = "guessed-proof-guessed-proof-guessed-proof";
    assert_eq!(take_over(request(&destination, guessed), &old).await, 401);
    assert_eq!(take_over(request(&source, guessed), &new).await, 401);
    // Another person, even with the same proof string.
    assert_eq!(take_over(request(&source, PROOF), &theirs).await, 401);
    assert_eq!(take_over(request(&destination, PROOF), &new).await, 409);
    app.post("devices/revoke", json!({"device_id": source}), &web)
        .await;
    assert_eq!(take_over(request(&destination, PROOF), &old).await, 401);
    // The check alone moves nothing; the move keeps the prefix and fences the old writer's epoch.
    let check = json!({"installation_proof": PROOF, "source_device_id": source});
    assert_eq!(take_over(check, &new).await, 200);
    let moved = claim_status(&app, &new, "talk").await;
    assert_eq!(moved, 409);
    for _ in 0..2 {
        assert_eq!(take_over(request(&source, PROOF), &new).await, 200);
    }
    let stream = app
        .post(
            "hook-writer/claim",
            json!({"session_id": "talk", "installation_proof": PROOF}),
            &new,
        )
        .await;
    assert_eq!(stream["committed_through"], 1);
    assert_ne!(stream["writer_epoch"], epoch);
    let after = apply(
        &app,
        &new,
        "talk",
        &stream["writer_epoch"],
        vec![capture(1, "talk", "before"), capture(2, "talk", "after")],
    )
    .await;
    assert_eq!(after["committed_through"], 2, "{after}");
    app.finish().await;
}

/// A device that never registered a proof has claimed no conversation, so there is nothing a proof
/// would protect: any active device of the same person takes its place. What the old device still
/// sends from another computer, as an older release does, is untouched.
#[tokio::test]
async fn a_replaced_device_without_a_proof_is_taken_over() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let early = app.device(&web, "early").await;
    let new = app.device(&web, "new").await;
    let stranger = app.member(&web, "stranger").await;
    let theirs = app.device(&stranger, "theirs").await;
    let proof = json!({"installation_proof": PROOF});
    app.post("hook-writer/enroll", proof.clone(), &new).await;
    app.post("hook-writer/enroll", proof, &theirs).await;
    let source = app.post("hook-writer/discover", json!({}), &early).await["device_id"].clone();
    app.post("observe", input("elsewhere", "one", "one"), &early)
        .await;
    let take_over = async |session: &str, token: &str| {
        let body = json!({"installation_proof": PROOF, "source_device_id": source,
                          "session_id": session});
        app.send("POST", "hook-writer/take-over", body, Some(token))
            .await
            .0
    };
    assert_eq!(take_over("talk", &theirs).await, 401);
    // Repeated after a crash, and for the session the other computer works in.
    for session in ["talk", "talk", "elsewhere"] {
        assert_eq!(take_over(session, &new).await, 200);
    }
    // The new device claims a conversation through the normal checks.
    let epoch = claim(&app, &new, "talk").await;
    let applied = apply(
        &app,
        &new,
        "talk",
        &epoch,
        vec![capture(1, "talk", "moved")],
    )
    .await;
    assert_eq!(applied["committed_through"], 1, "{applied}");
    let streams: Vec<String> = sqlx::query_scalar("SELECT session_id FROM hook_streams")
        .fetch_all(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(streams, ["talk"]);
    let still = app
        .post("observe", input("elsewhere", "two", "two"), &early)
        .await;
    assert_eq!(still["accepted"], true, "{still}");
    app.finish().await;
}

/// A brief alone makes the session row. Where that row shows no capture ever arrived, an earlier
/// send of a capture cannot have; with any sign of one it stays held.
#[tokio::test]
async fn a_capture_for_a_session_that_only_got_a_brief_is_applied() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let older = app.device(&web, "older").await;
    app.post(
        "hook-writer/enroll",
        json!({"installation_proof": PROOF}),
        &device,
    )
    .await;
    let project = app.project(&device, "example.test/demo/brief").await;
    let person: String = sqlx::query_scalar("SELECT person_id FROM accounts")
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    let work = json!({"repository": "example.test/demo/brief", "branch": "main",
        "worktree": "/work/brief", "commit": "0123abc", "recent_files": ["src/a.rs"]});
    let mut automated = work.clone();
    automated["origin"] = json!("automation");
    // The row as each release wrote it: 0.1.19 knew no project on a brief.
    let insert = async |session: &str, project: Option<&str>, context: &Value| {
        sqlx::query(
            "INSERT INTO sessions (person_id, session_id, project_id, context, pending_since, device_id)
             VALUES ($1, $2, $3, $4, NULL, NULL)",
        )
        .bind(&person)
        .bind(session)
        .bind(project)
        .bind(context)
        .execute(app.db.store.pool())
        .await
        .unwrap();
    };
    for (session, project, context) in [
        ("brief-0119", None, &work),
        ("brief-0120", Some(project.as_str()), &work),
        ("brief-0121", Some(project.as_str()), &automated),
    ] {
        insert(session, project, context).await;
        let epoch = claim(&app, &device, session).await;
        let events = [format!("{session}-one"), format!("{session}-two")];
        for (sequence, event) in (1..).zip(&events) {
            let answer = resend(
                &app,
                &device,
                session,
                &epoch,
                capture(sequence, session, event),
            )
            .await;
            assert_eq!(
                answer["outcomes"][0]["result"], "captured",
                "{session}: {answer}"
            );
        }
        assert_eq!(observations(&app, session).await, events);
    }

    // A capture with no project leaves the key with a null: it arrived all the same.
    insert("no-project", None, &json!({"capture_project_id": null})).await;
    // Rows from before the key: each other sign of a capture holds them.
    insert("pending", None, &work).await;
    insert("distilled", None, &work).await;
    app.post(
        "observe",
        input("observed", "observed-kept", "kept"),
        &older,
    )
    .await;
    for change in [
        "SET pending_since = now() WHERE session_id = 'pending'",
        "SET distilled_at = now() WHERE session_id = 'distilled'",
        "SET pending_since = NULL, context = context - 'capture_project_id' WHERE session_id = 'observed'",
    ] {
        let done = sqlx::query(&format!("UPDATE sessions {change}"))
            .execute(app.db.store.pool())
            .await
            .unwrap();
        assert_eq!(done.rows_affected(), 1, "{change}");
    }
    // And a session whose capture did arrive.
    app.post("observe", input("got-one", "got-one-kept", "kept"), &older)
        .await;
    for session in ["no-project", "pending", "distilled", "observed", "got-one"] {
        let epoch = claim(&app, &device, session).await;
        let event = format!("{session}-old");
        let answer = resend(&app, &device, session, &epoch, capture(1, session, &event)).await;
        assert_eq!(
            answer["blocked"]["reason"], "uncertain",
            "{session}: {answer}"
        );
        assert_eq!(answer["committed_through"], 0);
    }
    app.finish().await;
}

async fn claim_status(app: &App, token: &str, session: &str) -> u16 {
    app.send(
        "POST",
        "hook-writer/claim",
        json!({"session_id": session, "installation_proof": PROOF}),
        Some(token),
    )
    .await
    .0
}

#[tokio::test]
async fn brief_only_stage_expires_only_in_sweep() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let token = app.device(&web, "writer").await;
    let pool = app.db.store.pool();
    for branch in ["main", "next"] {
        app.post("session/brief", json!({
            "session_id": "brief-only", "ordered": {"installation_proof": PROOF, "callback_chain": "chain"},
            "context": {"branch": branch}, "recent_files": ["src/only.rs"]
        }), &token).await;
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM sessions WHERE session_id = 'brief-only'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT context->>'branch' FROM hook_brief_stages WHERE session_id = 'brief-only'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        "next"
    );
    sqlx::query("UPDATE hook_brief_stages SET expires_at = now() - interval '1 minute' WHERE session_id = 'brief-only'")
        .execute(pool).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM hook_brief_stages WHERE session_id = 'brief-only'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        1
    );
    app.db.store.sweep().await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM hook_brief_stages WHERE session_id = 'brief-only'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        0
    );
    app.finish().await;
}

#[tokio::test]
async fn concurrent_rebind_preserves_receipts_and_fences_the_old_writer() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let old = app.device(&web, "old").await;
    let new = app.device(&web, "new").await;
    let old_epoch = writer(&app, &old, "handoff").await;
    let target = app
        .post(
            "hook-writer/enroll",
            json!({"installation_proof": PROOF}),
            &new,
        )
        .await;
    let pool = app.db.store.pool();
    let old_id: String = sqlx::query_scalar("SELECT device_id FROM devices WHERE name = 'old'")
        .fetch_one(pool)
        .await
        .unwrap();
    let first = apply(
        &app,
        &old,
        "handoff",
        &old_epoch,
        vec![capture(1, "handoff", "first")],
    )
    .await;
    let mut checked_out = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM devices WHERE device_id = $1 FOR UPDATE")
        .bind(&old_id)
        .execute(&mut *checked_out)
        .await
        .unwrap();
    let transfer = json!({
        "source_device_id": old_id, "destination_device_id": target["device_id"],
        "destination_installation_epoch": target["installation_epoch"], "sessions": [{
            "session_id": "handoff", "writer_epoch": old_epoch, "committed_through": 1
        }]
    });
    let attempt = app.send(
        "POST",
        "hook-events",
        json!({
            "session_id": "handoff", "writer_epoch": old_epoch, "installation_proof": PROOF,
            "entries": [capture(2, "handoff", "racing")]
        }),
        Some(&old),
    );
    let rebind = app.send("POST", "hook-writer/rebind", transfer, Some(&web));
    let ((event_status, event), (rebind_status, moved), _) =
        tokio::join!(attempt, rebind, checked_out.commit());
    if rebind_status == 200 {
        let epoch = &moved["streams"][0]["writer_epoch"];
        assert_eq!(
            (event_status, &event["code"]),
            (409, &json!("ordered_session_conflict")),
            "{event}"
        );
        let after = apply(
            &app,
            &new,
            "handoff",
            epoch,
            vec![
                capture(1, "handoff", "first"),
                capture(2, "handoff", "second"),
            ],
        )
        .await;
        assert_eq!(after["outcomes"][0], first["outcomes"][0]);
        assert_eq!(after["committed_through"], 2);
    } else {
        assert_eq!(rebind_status, 409, "{moved}");
        assert_eq!(event_status, 200, "{event}");
        assert_eq!(event["committed_through"], 2);
    }
    app.finish().await;
}

#[tokio::test]
async fn exact_close_receipts_survive_an_authorized_project_change() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let old_project = app.project(&device, "github.com/example/old").await;
    let new_project = app.project(&device, "github.com/example/new").await;
    let epoch = writer(&app, &device, "moved").await;
    let mut first = capture(1, "moved", "before-move");
    first["entry"]["body"]["context"]["project_id"] = json!(old_project);
    let close = |sequence, transport| {
        entry(
            sequence,
            transport,
            "close",
            json!({
                "session_id": "moved", "generation": 1, "close_id": "close-before-move", "project_id": old_project
            }),
        )
    };
    let mut resumed = capture(3, "moved", "after-move");
    resumed["entry"]["body"]["context"]["project_id"] = json!(new_project);
    let original = apply(
        &app,
        &device,
        "moved",
        &epoch,
        vec![first, close(2, "first-close"), resumed],
    )
    .await;
    assert_eq!(original["committed_through"], 3, "{original}");
    let retry = apply(
        &app,
        &device,
        "moved",
        &epoch,
        vec![close(2, "first-close")],
    )
    .await;
    assert_eq!(
        retry["outcomes"],
        json!([original["outcomes"][1]]),
        "{retry}"
    );
    let repeated = apply(
        &app,
        &device,
        "moved",
        &epoch,
        vec![close(4, "repeated-close")],
    )
    .await;
    assert_eq!(repeated["outcomes"][0]["result"], "no_op", "{repeated}");
    let wrong_scope = entry(
        5,
        "wrong-project",
        "close",
        json!({
            "session_id": "moved", "generation": 2, "close_id": "old-scope-close", "project_id": old_project
        }),
    );
    assert_eq!(
        apply(&app, &device, "moved", &epoch, vec![wrong_scope]).await["blocked"]["reason"],
        "scope_denied"
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT ended_at IS NULL FROM sessions WHERE session_id = 'moved'"
        )
        .fetch_one(app.db.store.pool())
        .await
        .unwrap()
    );
    sqlx::query("DELETE FROM project_members WHERE project_id = $1")
        .bind(&old_project)
        .execute(app.db.store.pool())
        .await
        .unwrap();
    let denied = apply(
        &app,
        &device,
        "moved",
        &epoch,
        vec![close(2, "first-close")],
    )
    .await;
    assert_eq!(denied["blocked"]["reason"], "scope_denied");
    assert_eq!(denied["outcomes"], json!([]));
    app.finish().await;
}

#[tokio::test]
async fn ordered_session_conflict_is_distinct_from_credential_failure() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let source = app.device(&web, "source").await;
    let destination = app.device(&web, "destination").await;
    let source_enroll = app
        .post(
            "hook-writer/enroll",
            json!({"installation_proof": PROOF}),
            &source,
        )
        .await;
    let dest_enroll = app
        .post(
            "hook-writer/enroll",
            json!({"installation_proof": PROOF}),
            &destination,
        )
        .await;
    let epoch_a = claim(&app, &source, "session-a").await;
    let epoch_b = claim(&app, &source, "session-b").await;
    assert_eq!(
        apply(
            &app,
            &source,
            "session-a",
            &epoch_a,
            vec![capture(1, "session-a", "a1")]
        )
        .await["committed_through"],
        1
    );

    // Absent stream returns a session conflict, not credential failure.
    let absent = app
        .send(
            "POST",
            "hook-events",
            json!({
                "session_id": "never-claimed", "writer_epoch": 1, "installation_proof": PROOF,
                "entries": [capture(1, "never-claimed", "n1")]
            }),
            Some(&source),
        )
        .await;
    assert_eq!(
        (absent.0, &absent.1["code"]),
        (409, &json!("ordered_session_conflict")),
        "{absent:?}"
    );
    let absent_ack = app
        .send(
            "POST",
            "hook-events/ack",
            json!({
                "session_id": "never-claimed", "writer_epoch": 1, "installation_proof": PROOF,
                "through": 0
            }),
            Some(&source),
        )
        .await;
    assert_eq!(
        (absent_ack.0, &absent_ack.1["code"]),
        (409, &json!("ordered_session_conflict")),
        "{absent_ack:?}"
    );

    // Rebind session A to destination while source still owns session B.
    let moved = app
        .post(
            "hook-writer/rebind",
            json!({
                "source_device_id": source_enroll["device_id"],
                "destination_device_id": dest_enroll["device_id"],
                "destination_installation_epoch": dest_enroll["installation_epoch"],
                "sessions": [{
                    "session_id": "session-a", "writer_epoch": epoch_a, "committed_through": 1
                }]
            }),
            &web,
        )
        .await;
    let new_epoch_a = &moved["streams"][0]["writer_epoch"];

    // Source retrying A with its stale epoch gets ordered_session_conflict.
    let stale = app
        .send(
            "POST",
            "hook-events",
            json!({
                "session_id": "session-a", "writer_epoch": epoch_a, "installation_proof": PROOF,
                "entries": [capture(2, "session-a", "a2-stale")]
            }),
            Some(&source),
        )
        .await;
    assert_eq!(
        (stale.0, &stale.1["code"]),
        (409, &json!("ordered_session_conflict")),
        "{stale:?}"
    );

    // Competing claim from source against destination-owned session A gets ordered_session_conflict.
    let competing = app
        .send(
            "POST",
            "hook-writer/claim",
            json!({"session_id": "session-a", "installation_proof": PROOF}),
            Some(&source),
        )
        .await;
    assert_eq!(
        (competing.0, &competing.1["code"]),
        (409, &json!("ordered_session_conflict")),
        "{competing:?}"
    );

    // Another device with valid auth/proof using destination's epoch also gets ordered_session_conflict.
    let other_device = app
        .send(
            "POST",
            "hook-events",
            json!({
                "session_id": "session-a", "writer_epoch": new_epoch_a, "installation_proof": PROOF,
                "entries": [capture(2, "session-a", "a2-wrong-dev")]
            }),
            Some(&source),
        )
        .await;
    assert_eq!(
        (other_device.0, &other_device.1["code"]),
        (409, &json!("ordered_session_conflict")),
        "{other_device:?}"
    );

    // Source can still drain its independent session B.
    let drained_b = apply(
        &app,
        &source,
        "session-b",
        &epoch_b,
        vec![capture(1, "session-b", "b1")],
    )
    .await;
    assert_eq!(drained_b["committed_through"], 1, "{drained_b}");

    // Bad installation proof still returns 401 unauthorized.
    let bad_proof = app
        .send(
            "POST",
            "hook-events",
            json!({
                "session_id": "session-b", "writer_epoch": epoch_b,
                "installation_proof": "wrong-installation-proof-01-wrong-installation-proof-01",
                "entries": [capture(2, "session-b", "b2")]
            }),
            Some(&source),
        )
        .await;
    assert_eq!(
        (bad_proof.0, &bad_proof.1["code"]),
        (401, &json!("unauthorized")),
        "{bad_proof:?}"
    );

    // Revoked device token still returns 401 unauthorized.
    app.post(
        "devices/revoke",
        json!({"device_id": source_enroll["device_id"]}),
        &web,
    )
    .await;
    let revoked = app
        .send(
            "POST",
            "hook-events",
            json!({
                "session_id": "session-b", "writer_epoch": epoch_b, "installation_proof": PROOF,
                "entries": [capture(2, "session-b", "b2-revoked")]
            }),
            Some(&source),
        )
        .await;
    assert_eq!(
        (revoked.0, &revoked.1["code"]),
        (401, &json!("unauthorized")),
        "{revoked:?}"
    );

    app.finish().await;
}

#[tokio::test]
async fn legacy_end_after_sweep_prevents_a_second_explicit_close() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let token = app.device(&web, "legacy").await;
    let pool = app.db.store.pool();

    // Unclaimed run captured and swept.
    app.post("observe", input("swept", "s1", "work done"), &token)
        .await;
    sqlx::query(
        "UPDATE observations SET captured_at = now() - interval '2 hours' WHERE session_id = 'swept'",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(app.db.store.sweep().await.unwrap().sessions_closed, 1);
    let swept_at: String =
        sqlx::query_scalar("SELECT ended_at::text FROM sessions WHERE session_id = 'swept'")
            .fetch_one(pool)
            .await
            .unwrap();

    // First explicit close via legacy route with nudge_saved omitted.
    app.post(
        "session/end",
        json!({"session_id": "swept", "nudge_asked": true}),
        &token,
    )
    .await;
    type CloseRow = (
        String,
        Option<String>,
        Option<bool>,
        Option<bool>,
        Option<bool>,
        Option<bool>,
    );
    let after_legacy: CloseRow =
        sqlx::query_as(
            "SELECT ended_at::text, close_provenance, nudge_asked, nudge_saved, run_nudge_asked, run_nudge_saved
               FROM sessions WHERE session_id = 'swept'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        after_legacy,
        (
            swept_at.clone(),
            Some("explicit".into()),
            Some(true),
            None,
            Some(true),
            None
        )
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM jobs WHERE kind = 'distill'")
            .fetch_one(pool)
            .await
            .unwrap(),
        1
    );

    // Enroll, claim and send an ordered close for the same generation with the omitted field filled.
    let epoch = writer(&app, &token, "swept").await;
    let close = entry(
        1,
        "late-ordered-close",
        "close",
        json!({
            "session_id": "swept", "generation": 1, "close_id": "late-close",
            "nudge_asked": false, "nudge_saved": true
        }),
    );
    let outcome = apply(&app, &token, "swept", &epoch, vec![close]).await;
    assert_eq!(outcome["outcomes"][0]["result"], "no_op", "{outcome}");
    assert_eq!(outcome["outcomes"][0]["generation"], 1, "{outcome}");
    let after_ordered: CloseRow =
        sqlx::query_as(
            "SELECT ended_at::text, close_provenance, nudge_asked, nudge_saved, run_nudge_asked, run_nudge_saved
               FROM sessions WHERE session_id = 'swept'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(after_ordered, after_legacy);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM jobs WHERE kind = 'distill'")
            .fetch_one(pool)
            .await
            .unwrap(),
        1
    );

    // Historical unknown closure stays separate on a legacy end.
    let legacy_other = app.device(&web, "legacy-unknown").await;
    app.post(
        "observe",
        input("historical", "h1", "older work"),
        &legacy_other,
    )
    .await;
    sqlx::query(
        "UPDATE sessions SET ended_at = now() - interval '3 hours', close_provenance = 'unknown'
          WHERE session_id = 'historical'",
    )
    .execute(pool)
    .await
    .unwrap();
    app.post(
        "session/end",
        json!({"session_id": "historical", "nudge_asked": true}),
        &legacy_other,
    )
    .await;
    let historical_prov: Option<String> =
        sqlx::query_scalar("SELECT close_provenance FROM sessions WHERE session_id = 'historical'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(historical_prov.as_deref(), Some("unknown"));

    app.finish().await;
}

#[tokio::test]
async fn chat_project_retry_and_repeated_close_survive_rename_and_ambiguity() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let pool = app.db.store.pool();
    let project_a = app
        .post(
            "projects/init",
            json!({"name": "Alpha", "repository": "github.com/example/alpha"}),
            &device,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let session = "hchat_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let chat = json!({
        "platform": "matrix", "kind": "group",
        "chat_id_hash": "a".repeat(64), "thread_id_hash": "b".repeat(64)
    });
    app.post(
        "hook-writer/enroll",
        json!({"installation_proof": PROOF}),
        &device,
    )
    .await;
    let epoch = app
        .post(
            "hook-writer/claim",
            json!({
                "session_id": session, "installation_proof": PROOF,
                "context": {"chat": chat, "project_id": "Alpha"}
            }),
            &device,
        )
        .await["writer_epoch"]
        .clone();

    let mut first = capture(1, session, "chat-cap");
    first["entry"]["body"]["context"] = json!({"chat": chat, "project_id": "Alpha"});
    let close_body = |sequence, transport| {
        entry(
            sequence,
            transport,
            "close",
            json!({
                "session_id": session, "generation": 1, "close_id": "chat-close-1",
                "chat": chat, "project_id": "Alpha"
            }),
        )
    };
    let original = apply(
        &app,
        &device,
        session,
        &epoch,
        vec![first.clone(), close_body(2, "chat-close-t1")],
    )
    .await;
    assert_eq!(original["committed_through"], 2, "{original}");

    // Hold a DB barrier while renaming the project so the retry definitely runs after the rename.
    let mut rename_tx = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM sessions WHERE session_id = $1 FOR UPDATE")
        .bind(session)
        .execute(&mut *rename_tx)
        .await
        .unwrap();
    sqlx::query("UPDATE projects SET name = 'Alpha Renamed' WHERE project_id = $1")
        .bind(&project_a)
        .execute(&mut *rename_tx)
        .await
        .unwrap();
    let txid: String = sqlx::query_scalar("SELECT pg_current_xact_id()::text")
        .fetch_one(&mut *rename_tx)
        .await
        .unwrap();

    let retry_fut = apply(&app, &device, session, &epoch, vec![first.clone()]);
    let barrier = async {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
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
        })
        .await
        .expect("retry did not wait behind rename transaction");
        rename_tx.commit().await.unwrap();
    };
    let (retry, ()) = tokio::join!(retry_fut, barrier);
    assert_eq!(retry["committed_through"], 2, "{retry}");
    assert_eq!(
        retry["outcomes"],
        json!([original["outcomes"][0]]),
        "{retry}"
    );

    // A changed body on the committed sequence conflicts on digest instead of alias resolution.
    let mut tampered = first.clone();
    tampered["entry"]["body"]["content"] = json!("tampered");
    let conflict = apply(&app, &device, session, &epoch, vec![tampered]).await;
    assert_eq!(
        conflict["blocked"]["reason"], "identity_conflict",
        "{conflict}"
    );

    // Exact retry of close and repeated close_id both succeed without re-resolving the alias.
    let close_retry = apply(
        &app,
        &device,
        session,
        &epoch,
        vec![close_body(2, "chat-close-t1")],
    )
    .await;
    assert_eq!(
        close_retry["outcomes"],
        json!([original["outcomes"][1]]),
        "{close_retry}"
    );
    let repeated_after_rename = apply(
        &app,
        &device,
        session,
        &epoch,
        vec![close_body(3, "chat-close-t2")],
    )
    .await;
    assert_eq!(
        repeated_after_rename["outcomes"][0]["result"], "no_op",
        "{repeated_after_rename}"
    );
    assert_eq!(repeated_after_rename["committed_through"], 3);

    // Ambiguous name: create a second member project called Alpha and rename the original back.
    app.post(
        "projects/init",
        json!({"name": "Alpha", "repository": "github.com/example/alpha-two"}),
        &device,
    )
    .await;
    sqlx::query("UPDATE projects SET name = 'Alpha' WHERE project_id = $1")
        .bind(&project_a)
        .execute(pool)
        .await
        .unwrap();
    let retry_ambig = apply(&app, &device, session, &epoch, vec![first.clone()]).await;
    assert_eq!(
        retry_ambig["outcomes"],
        json!([original["outcomes"][0]]),
        "{retry_ambig}"
    );
    let repeated_ambig = apply(
        &app,
        &device,
        session,
        &epoch,
        vec![close_body(4, "chat-close-t3")],
    )
    .await;
    assert_eq!(
        repeated_ambig["outcomes"][0]["result"], "no_op",
        "{repeated_ambig}"
    );

    // Mismatched thread on retry is still refused.
    let mut wrong_thread = first.clone();
    wrong_thread["entry"]["body"]["context"]["chat"]["thread_id_hash"] = json!("c".repeat(64));
    assert_eq!(
        apply(&app, &device, session, &epoch, vec![wrong_thread]).await["blocked"]["reason"],
        "scope_denied"
    );

    // Removing membership in the original project refuses both exact retry and repeated close_id.
    sqlx::query("DELETE FROM project_members WHERE project_id = $1")
        .bind(&project_a)
        .execute(pool)
        .await
        .unwrap();
    let denied_retry = apply(&app, &device, session, &epoch, vec![first]).await;
    assert_eq!(
        denied_retry["blocked"]["reason"], "scope_denied",
        "{denied_retry}"
    );
    assert_eq!(denied_retry["outcomes"], json!([]));
    let denied_repeat = apply(
        &app,
        &device,
        session,
        &epoch,
        vec![close_body(5, "chat-close-t4")],
    )
    .await;
    assert_eq!(
        denied_repeat["blocked"]["reason"], "scope_denied",
        "{denied_repeat}"
    );
    assert_eq!(denied_repeat["outcomes"], json!([]));

    app.finish().await;
}

#[tokio::test]
async fn pending_no_session_close_keeps_its_body_through_rebind() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let source = app.device(&web, "source").await;
    let target = app.device(&web, "target").await;
    let enroll = json!({"installation_proof": PROOF});
    let a = app
        .post("hook-writer/enroll", enroll.clone(), &source)
        .await;
    let b = app.post("hook-writer/enroll", enroll, &target).await;
    let brief = json!({
        "session_id": "moved-empty",
        "ordered": {"installation_proof": PROOF, "callback_chain": "chain"}
    });
    let proof = app.post("session/brief", brief.clone(), &source).await;
    let old_observation = &proof["run_observation"]["no_session_observation"];
    assert!(old_observation.is_string(), "{proof}");
    let competing_brief = app.post("session/brief", brief, &target).await;
    assert_ne!(
        &competing_brief["run_observation"]["no_session_observation"],
        old_observation
    );
    let old_epoch = claim(&app, &source, "moved-empty").await;
    let moved = app.post("hook-writer/rebind", json!({
        "source_device_id": a["device_id"],
        "destination_device_id": b["device_id"],
        "destination_installation_epoch": b["installation_epoch"],
        "sessions": [{"session_id": "moved-empty", "writer_epoch": old_epoch, "committed_through": 0}]
    }), &web).await;
    let new_epoch = &moved["streams"][0]["writer_epoch"];
    let body = json!({
        "session_id": "moved-empty", "close_id": "stable-close",
        "callback_chain": "chain", "no_session_observation": old_observation
    });
    let original = entry(1, "stable-ticket", "close", body.clone());
    let first = apply(
        &app,
        &target,
        "moved-empty",
        new_epoch,
        vec![original.clone()],
    )
    .await;
    assert_eq!(first["outcomes"][0]["result"], "no_op", "{first}");
    assert_eq!(first["committed_through"], 1);
    let resumed = apply(
        &app,
        &target,
        "moved-empty",
        new_epoch,
        vec![
            original,
            capture(2, "moved-empty", "resume"),
            entry(3, "new-ticket", "close", body),
        ],
    )
    .await;
    assert_eq!(resumed["outcomes"][0], first["outcomes"][0]);
    assert_eq!(resumed["outcomes"][2]["result"], "no_op");
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT ended_at IS NULL FROM sessions WHERE session_id = 'moved-empty'"
        )
        .fetch_one(app.db.store.pool())
        .await
        .unwrap()
    );
    app.finish().await;
}

#[tokio::test]
async fn close_binding_requires_a_fresh_same_store_scoped_receipt() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let session = "bind-close";
    let legacy_body = input(session, "legacy", "legacy work");
    assert_eq!(
        app.post("observe", legacy_body, &device).await["accepted"],
        true
    );
    let epoch = writer(&app, &device, session).await;
    let mut fresh = capture(1, session, "ordered");
    fresh["entry"]["body"]["callback_chain"] = json!("chain");
    let frozen = serde_json::to_string(&fresh["entry"]).unwrap();
    let result = apply(&app, &device, session, &epoch, vec![fresh]).await;
    assert_eq!(result["outcomes"][0]["result"], "captured", "{result}");
    let request = json!({
        "session_id": session, "writer_epoch": epoch, "installation_proof": PROOF,
        "capture_transport_id": "ordered",
        "capture_digest": cairn_core::id::sha256_hex(&[session, &frozen]),
        "callback_chain": "chain"
    });
    for (changed, value) in [
        ("capture_transport_id", json!("legacy")),
        ("capture_digest", json!("0".repeat(64))),
        ("callback_chain", json!("unrelated")),
    ] {
        let mut unproven = request.clone();
        unproven[changed] = value;
        let answer = app.post("hook-events/bind-close", unproven, &device).await;
        assert_eq!(answer["result"], "unknown", "{answer}");
    }
    let bound = app.post("hook-events/bind-close", request, &device).await;
    assert_eq!(bound["generation"], 1, "{bound}");
    let close = entry(
        2,
        "bound-close-ticket",
        "close",
        json!({
            "session_id":session, "close_id":"bound-close", "generation":bound["generation"]
        }),
    );
    assert_eq!(
        apply(&app, &device, session, &epoch, vec![close]).await["outcomes"][0]["result"],
        "closed"
    );
    app.finish().await;
}

/// A hook that moves between checkouts keeps one session. Every ordered route takes the move
/// the way apply does, as long as the chat still matches and the person may use the project it
/// moves into; bind-close stays strict because it compares the receipt's project.
#[tokio::test]
async fn a_session_that_moves_projects_is_served_on_every_ordered_route() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let old = app.project(&device, "github.com/example/move-old").await;
    let new = app.project(&device, "github.com/example/move-new").await;
    let other_web = app.member(&web, "other").await;
    let other_device = app.device(&other_web, "other-writer").await;
    let hidden = app
        .project(&other_device, "github.com/example/move-hidden")
        .await;
    let chat = |hash: &str| json!({"platform": "matrix", "kind": "group", "chat_id_hash": hash.repeat(64), "thread_id_hash": "b".repeat(64)});
    let chat_session = "hchat_cccccccccccccccccccccccccccccccc";

    app.post(
        "hook-writer/enroll",
        json!({"installation_proof": PROOF}),
        &device,
    )
    .await;
    let mut epochs = Vec::new();
    for (session, with_chat) in [("moving", false), (chat_session, true)] {
        let context = if with_chat {
            json!({"chat": chat("a")})
        } else {
            json!({})
        };
        let epoch = app
            .post(
                "hook-writer/claim",
                json!({"session_id": session, "installation_proof": PROOF, "context": context}),
                &device,
            )
            .await["writer_epoch"]
            .clone();
        let mut first = capture(1, session, &format!("{session}-first"));
        if with_chat {
            first["entry"]["body"]["context"]["chat"] = chat("a");
        } else {
            first["entry"]["body"]["context"]["project_id"] = json!(old);
        }
        let applied = apply(&app, &device, session, &epoch, vec![first]).await;
        assert_eq!(applied["committed_through"], 1, "{applied}");
        epochs.push(epoch);
    }

    // The request each route takes for a session that now works in `project` with `chat`.
    let request =
        |route: &str, session: &str, epoch: &Value, project: Option<&str>, chat: Option<Value>| {
            let mut context = json!({});
            if let Some(project) = project {
                context["project_id"] = json!(project);
            }
            if let Some(chat) = chat.clone() {
                context["chat"] = chat;
            }
            match route {
                "hook-writer/discover" => json!({"session_id": session, "context": context}),
                "hook-writer/claim" => json!({
                    "session_id": session, "installation_proof": PROOF, "context": context
                }),
                "hook-events/ack" => json!({
                    "session_id": session, "writer_epoch": epoch, "installation_proof": PROOF,
                    "through": 1, "project_id": project, "chat": chat
                }),
                "session/brief" => json!({
                    "session_id": session, "context": context,
                    "ordered": {"installation_proof": PROOF, "callback_chain": "move-chain"}
                }),
                _ => {
                    let mut capture = input(session, &format!("{session}-reconcile"), "legacy");
                    capture["context"] = context;
                    json!({
                        "session_id": session, "writer_epoch": epoch, "installation_proof": PROOF,
                        "capture": capture
                    })
                }
            }
        };
    for route in [
        "hook-writer/discover",
        "hook-writer/claim",
        "hook-events/ack",
        "session/brief",
        "hook-events/reconcile-legacy",
    ] {
        let (status, body) = app
            .send(
                "POST",
                route,
                request(route, "moving", &epochs[0], Some(&new), None),
                Some(&device),
            )
            .await;
        assert!(
            (200..300).contains(&status),
            "{route}: a move to a joined project: {status} {body}"
        );
        let (status, body) = app
            .send(
                "POST",
                route,
                request(route, "moving", &epochs[0], Some(&hidden), None),
                Some(&device),
            )
            .await;
        assert_eq!(
            status, 403,
            "{route}: a move into a project the person cannot use: {body}"
        );
        let (status, body) = app
            .send(
                "POST",
                route,
                request(route, chat_session, &epochs[1], None, Some(chat("a"))),
                Some(&device),
            )
            .await;
        assert!(
            (200..300).contains(&status),
            "{route}: the same chat: {status} {body}"
        );
        let (status, body) = app
            .send(
                "POST",
                route,
                request(route, chat_session, &epochs[1], None, Some(chat("c"))),
                Some(&device),
            )
            .await;
        assert_eq!(status, 403, "{route}: a different chat: {body}");
    }
    app.finish().await;
}

/// Sends one capture that an older writer may already have sent.
async fn resend(app: &App, token: &str, session: &str, epoch: &Value, entry: Value) -> Value {
    app.post(
        "hook-events/apply-legacy",
        json!({
            "session_id": session, "writer_epoch": epoch, "installation_proof": PROOF,
            "entries": [entry]
        }),
        token,
    )
    .await
}

async fn observations(app: &App, session: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT content FROM observations WHERE session_id = $1 ORDER BY observation_order",
    )
    .bind(session)
    .fetch_all(app.db.store.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn a_possibly_sent_capture_is_applied_only_when_it_cannot_have_arrived() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let older = app.device(&web, "older").await;

    // No session row: nothing of this session ever arrived, and that holds for the rest.
    let epoch = writer(&app, &device, "absent").await;
    let first = resend(&app, &device, "absent", &epoch, capture(1, "absent", "one")).await;
    assert_eq!(first["outcomes"][0]["result"], "captured", "{first}");
    let second = resend(&app, &device, "absent", &epoch, capture(2, "absent", "two")).await;
    assert_eq!(second["outcomes"][0]["result"], "captured", "{second}");
    // A reply that was lost is asked again and answered from the receipt.
    let again = resend(&app, &device, "absent", &epoch, capture(2, "absent", "two")).await;
    assert_eq!(again["outcomes"], second["outcomes"], "{again}");
    assert_eq!(observations(&app, "absent").await, ["one", "two"]);

    // The session is there: only a copy the server still holds can be settled.
    app.post("observe", input("seen", "kept", "kept"), &older)
        .await;
    app.post("session/end", json!({"session_id": "seen"}), &older)
        .await;
    let epoch = claim(&app, &device, "seen").await;
    let state = "SELECT to_jsonb(sessions)::text FROM sessions WHERE session_id = 'seen'";
    let before: String = sqlx::query_scalar(state)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    for (sequence, event, content) in [(1, "kept", "kept"), (2, "same-content", "kept")] {
        let mut event = capture(sequence, "seen", event);
        event["entry"]["body"]["content"] = json!(content);
        let answer = resend(&app, &device, "seen", &epoch, event).await;
        assert_eq!(answer["outcomes"][0]["result"], "duplicate", "{answer}");
    }
    let mut other = capture(3, "seen", "kept");
    other["transport_id"] = json!("another-send");
    other["entry"]["body"]["content"] = json!("something else");
    let conflict = resend(&app, &device, "seen", &epoch, other).await;
    assert_eq!(conflict["blocked"]["reason"], "business_conflict");
    let missing = resend(&app, &device, "seen", &epoch, capture(3, "seen", "missing")).await;
    assert_eq!(missing["blocked"]["reason"], "uncertain", "{missing}");
    assert_eq!(missing["committed_through"], 2);
    assert_eq!(missing["outcomes"], json!([]));
    let after: String = sqlx::query_scalar(state)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(after, before, "no answer above touched the session");
    // The unanswered capture used no sequence number.
    let next = apply(
        &app,
        &device,
        "seen",
        &epoch,
        vec![capture(3, "seen", "new")],
    )
    .await;
    assert_eq!(next["committed_through"], 3, "{next}");
    assert_eq!(observations(&app, "seen").await, ["kept", "new"]);

    // Only one capture per request, never a close.
    let close = entry(
        4,
        "close",
        "close",
        json!({"session_id": "seen", "close_id": "close"}),
    );
    let answer = resend(&app, &device, "seen", &epoch, close).await;
    assert_eq!(answer["blocked"]["reason"], "invalid_entry", "{answer}");
    let two = app
        .send(
            "POST",
            "hook-events/apply-legacy",
            json!({
                "session_id": "seen", "writer_epoch": epoch, "installation_proof": PROOF,
                "entries": [capture(4, "seen", "a"), capture(5, "seen", "b")]
            }),
            Some(&device),
        )
        .await;
    assert_eq!(two.0, 400, "{two:?}");

    // Another person's session of the same name is their own; another device has no stream.
    let stranger = app.member(&web, "stranger").await;
    let stranger = app.device(&stranger, "stranger").await;
    let their = writer(&app, &stranger, "seen").await;
    let theirs = resend(
        &app,
        &stranger,
        "seen",
        &their,
        capture(1, "seen", "theirs"),
    )
    .await;
    assert_eq!(theirs["outcomes"][0]["result"], "captured", "{theirs}");
    app.post(
        "hook-writer/enroll",
        json!({"installation_proof": PROOF}),
        &older,
    )
    .await;
    let refused = app
        .send(
            "POST",
            "hook-events/apply-legacy",
            json!({
                "session_id": "absent", "writer_epoch": 1, "installation_proof": PROOF,
                "entries": [capture(3, "absent", "three")]
            }),
            Some(&older),
        )
        .await;
    assert_ne!(refused.0, 200, "{refused:?}");
    assert_eq!(observations(&app, "absent").await, ["one", "two"]);
    app.finish().await;
}

/// A server keeps a capture for days after it arrives, so one whose first send is younger than a
/// day and which is not here never arrived. That says nothing about the captures sent before it.
#[tokio::test]
async fn a_capture_first_sent_within_a_day_is_applied_when_no_copy_is_here() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let older = app.device(&web, "older").await;
    for session in ["young-first", "old-first"] {
        let kept = input(session, &format!("{session}-kept"), "kept");
        app.post("observe", kept, &older).await;
    }
    let aged = |sequence, session: &str, name: &str, age: Option<i64>| {
        let mut wire = capture(sequence, session, &format!("{session}-{name}"));
        if let Some(age) = age {
            wire["first_send_age"] = json!(age);
        }
        wire
    };

    let epoch = writer(&app, &device, "young-first").await;
    let session = "young-first";
    // No age, one that cannot be, and a day or more: nothing says the capture never arrived.
    for age in [None, Some(-1), Some(86_400), Some(i64::MAX)] {
        let held = resend(
            &app,
            &device,
            session,
            &epoch,
            aged(1, session, "young", age),
        )
        .await;
        assert_eq!(held["blocked"]["reason"], "uncertain", "{age:?}: {held}");
    }
    let young = resend(
        &app,
        &device,
        session,
        &epoch,
        aged(1, session, "young", Some(86_399)),
    )
    .await;
    assert_eq!(young["outcomes"][0]["result"], "captured", "{young}");
    // The age speaks for this capture alone, so it leaves no mark on the session.
    assert!(
        young["outcomes"][0].get("session_absent").is_none(),
        "{young}"
    );
    // A lost answer is asked again with another age, or with none once the day is over.
    for age in [Some(5), Some(90_000), None] {
        let again = resend(
            &app,
            &device,
            session,
            &epoch,
            aged(1, session, "young", age),
        )
        .await;
        assert_eq!(again["outcomes"], young["outcomes"], "{age:?}: {again}");
    }
    let old = resend(
        &app,
        &device,
        session,
        &epoch,
        aged(2, session, "old", None),
    )
    .await;
    assert_eq!(old["blocked"]["reason"], "uncertain", "{old}");
    assert_eq!(
        observations(&app, session).await,
        ["kept", "young-first-young"]
    );

    let session = "old-first";
    let epoch = claim(&app, &device, session).await;
    let old = resend(
        &app,
        &device,
        session,
        &epoch,
        aged(1, session, "old", None),
    )
    .await;
    assert_eq!(old["blocked"]["reason"], "uncertain", "{old}");
    let young = resend(
        &app,
        &device,
        session,
        &epoch,
        aged(1, session, "young", Some(60)),
    )
    .await;
    assert_eq!(young["outcomes"][0]["result"], "captured", "{young}");
    let old = resend(
        &app,
        &device,
        session,
        &epoch,
        aged(2, session, "old", None),
    )
    .await;
    assert_eq!(old["blocked"]["reason"], "uncertain", "{old}");
    // One that did arrive is settled without a second copy, at any age.
    let there = input(session, &format!("{session}-kept"), "kept");
    let mut there = entry(2, "kept-again", "capture", there);
    there["first_send_age"] = json!(60);
    let there = resend(&app, &device, session, &epoch, there).await;
    assert_eq!(there["outcomes"][0]["result"], "duplicate", "{there}");
    assert_eq!(
        observations(&app, session).await,
        ["kept", "old-first-young"]
    );
    app.finish().await;
}

/// What the server no longer holds it cannot rule out: cleanup removes captures, never sessions.
#[tokio::test]
async fn a_cleaned_up_capture_is_not_applied_again() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let older = app.device(&web, "older").await;
    for session in ["expired", "distilled", "reopened"] {
        app.post("observe", input(session, session, session), &older)
            .await;
        app.post("session/end", json!({"session_id": session}), &older)
            .await;
    }
    let pool = app.db.store.pool();
    sqlx::query("UPDATE observations SET expires_at = now() - interval '1 second' WHERE session_id = 'expired'")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE sessions SET pending_since = NULL, ended_at = now() - interval '8 days'
          WHERE session_id IN ('distilled', 'reopened')",
    )
    .execute(pool)
    .await
    .unwrap();
    app.db.store.sweep().await.unwrap();
    app.post("observe", input("reopened", "later", "later work"), &older)
        .await;
    for session in ["expired", "distilled", "reopened"] {
        let epoch = writer(&app, &device, session).await;
        let held = observations(&app, session).await;
        let answer = resend(&app, &device, session, &epoch, capture(1, session, session)).await;
        assert_eq!(
            answer["blocked"]["reason"], "uncertain",
            "{session} {answer}"
        );
        assert_eq!(observations(&app, session).await, held, "{session}");
    }
    app.finish().await;
}

/// A write from an older release either commits before the writer takes the session, and the
/// check sees it, or finds the session taken and is refused.
#[tokio::test]
async fn a_legacy_write_falls_on_one_side_of_the_writer_or_the_other() {
    let Some(app) = patient_app().await else {
        return;
    };
    let web = app.admin("owner").await;
    let device = app.device(&web, "writer").await;
    let older = app.device(&web, "older").await;
    app.post(
        "hook-writer/enroll",
        json!({"installation_proof": PROOF}),
        &device,
    )
    .await;
    let pool = app.db.store.pool();
    sqlx::raw_sql(
        "CREATE FUNCTION pause_inflight() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           IF NEW.event_id = 'in-flight' THEN PERFORM pg_advisory_xact_lock(41220010); END IF;
           RETURN NEW;
         END;
         $$;
         CREATE TRIGGER pause_inflight BEFORE INSERT ON observations
           FOR EACH ROW EXECUTE FUNCTION pause_inflight();",
    )
    .execute(pool)
    .await
    .unwrap();
    let mut barrier = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(41220010)")
        .execute(&mut *barrier)
        .await
        .unwrap();
    // Only this test's two waits are looked at: every other test's migration also waits for an
    // advisory lock in this database.
    let paused = "SELECT EXISTS (SELECT 1 FROM pg_locks
                    WHERE locktype = 'advisory' AND objid = 41220010 AND NOT granted)";
    let behind_it = "SELECT EXISTS (SELECT 1 FROM pg_locks write, pg_locks next
                       WHERE write.locktype = 'advisory' AND write.objid = 41220010
                         AND NOT write.granted AND NOT next.granted
                         AND write.pid = ANY(pg_blocking_pids(next.pid)))";
    let waiting = async |query: &'static str| {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !sqlx::query_scalar::<_, bool>(query)
                .fetch_one(pool)
                .await
                .unwrap()
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    };
    let legacy = app.post("observe", input("fence", "in-flight", "in-flight"), &older);
    let claimed = async {
        waiting(paused).await;
        claim(&app, &device, "fence").await
    };
    let release = async {
        waiting(behind_it).await;
        barrier.commit().await.unwrap();
    };
    let (accepted, epoch, ()) = tokio::join!(legacy, claimed, release);
    assert_eq!(accepted["accepted"], true, "{accepted}");
    let answer = resend(
        &app,
        &device,
        "fence",
        &epoch,
        capture(1, "fence", "in-flight"),
    )
    .await;
    assert_eq!(answer["outcomes"][0]["result"], "duplicate", "{answer}");

    // The other side: the session is taken before the old write arrives.
    let epoch = claim(&app, &device, "taken").await;
    let refused = app
        .send(
            "POST",
            "observe",
            input("taken", "late", "late"),
            Some(&older),
        )
        .await;
    assert_eq!(
        (refused.0, &refused.1["code"]),
        (401, &json!("ordered_writer_required"))
    );
    let answer = resend(&app, &device, "taken", &epoch, capture(1, "taken", "late")).await;
    assert_eq!(answer["outcomes"][0]["result"], "captured", "{answer}");
    assert_eq!(observations(&app, "taken").await, ["late"]);
    app.finish().await;
}
