//! Capture, distillation, search and the continuity routes over HTTP, including that one
//! person's private memory never reaches another person's response.

mod common;
use common::{App, ids};
use serde_json::json;

async fn save(app: &App, token: &str, body: serde_json::Value) -> String {
    app.post("remember", body, token).await["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn session_distills_into_notes_and_a_handoff() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let context = json!({"repository": "r", "branch": "main", "files": ["src/queue.rs"]});
    // Typed lines come from the assistant, marker lines for the handoff from the person's prompts.
    let event = |id: &str, content: &str| json!({"event_id": id, "session_id": "s1", "kind": if content.starts_with("Decision") { "assistant" } else { "prompt" }, "content": content, "context": context});
    let first = app
        .post(
            "observe",
            event(
                "e1",
                "Decision: use SKIP LOCKED for the queue\nReason: one datastore",
            ),
            &device,
        )
        .await;
    assert_eq!(
        (first["accepted"].as_bool(), first["duplicate"].as_bool()),
        (Some(true), Some(false))
    );
    let replay = app
        .post(
            "observe",
            event(
                "e1",
                "Decision: use SKIP LOCKED for the queue\nReason: one datastore",
            ),
            &device,
        )
        .await;
    assert_eq!(replay["duplicate"], true);
    let (status, body) = app
        .send("POST", "observe", event("e1", "different"), Some(&device))
        .await;
    assert_eq!(status, 409, "{body}");
    app.post(
        "observe",
        event("e2", "TODO: the retry path is untested"),
        &device,
    )
    .await;

    // A console session is not an agent: captures take a device token only.
    let (status, _) = app
        .send(
            "POST",
            "observe",
            event("e9", "from the console"),
            Some(&admin),
        )
        .await;
    assert_eq!(status, 401);
    // Raw captures are never recalled.
    let nothing = app
        .post("search", json!({"query": "retry path untested"}), &device)
        .await;
    assert!(ids(&nothing).is_empty(), "{nothing}");

    assert_eq!(
        app.post("session/checkpoint", json!({"sessionId": "s1"}), &device)
            .await["status"],
        "stored"
    );
    app.settle().await;
    let ended = app
        .post("session/end", json!({"sessionId": "s1"}), &device)
        .await;
    assert_eq!(
        ended["status"], "queued",
        "the first end queues final distill for handoff and digest"
    );
    app.settle().await;

    // The handoff is found by kind, and `memory_get` shows its next steps. Another kind finds none.
    let handoff = app
        .post(
            "search",
            json!({"query": "Handoff main", "kind": "handoff", "context": context}),
            &device,
        )
        .await;
    assert_eq!(handoff["results"].as_array().unwrap().len(), 1, "{handoff}");
    assert_eq!(handoff["results"][0]["kind"], "handoff");
    let got = app
        .post("get", json!({"ids": ids(&handoff)}), &device)
        .await;
    assert!(
        got["memories"][0]["fields"]["next_steps"][0]
            .as_str()
            .unwrap()
            .contains("TODO")
    );
    let other = app
        .post(
            "search",
            json!({"query": "Handoff main", "kind": "decision"}),
            &device,
        )
        .await;
    assert!(ids(&other).is_empty());

    let notes = app.get("memories?kind=decision", &device).await;
    assert_eq!(notes.as_array().unwrap().len(), 1);
    assert_eq!(notes[0]["scope"], "personal");
    let found = app
        .post("search", json!({"query": "SKIP LOCKED queue"}), &device)
        .await;
    assert_eq!(
        ids(&found),
        vec![notes[0]["id"].as_str().unwrap().to_owned()]
    );

    // A second distill adds the next handoff in the chain. An edit makes it at least as rich.
    app.post(
        "observe",
        event("e3", "next: wire the retry metric"),
        &device,
    )
    .await;
    app.post(
        "observe",
        json!({
            "event_id": "e4",
            "session_id": "s1",
            "kind": "edit",
            "content": "Edit src/queue.rs\nx",
            "context": context
        }),
        &device,
    )
    .await;
    app.post("session/end", json!({"sessionId": "s1"}), &device)
        .await;
    app.settle().await;
    let handoffs = app.get("memories?kind=handoff", &device).await;
    let handoffs = handoffs.as_array().unwrap();
    assert_eq!(handoffs.len(), 2);
    let active = handoffs
        .iter()
        .find(|memory| memory["status"] == "active")
        .unwrap();
    assert!(
        active["fields"]["next_steps"]
            .to_string()
            .contains("retry metric")
    );
    app.finish().await;
}

#[tokio::test]
async fn brief_shows_the_caller_their_own_rules_only() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let other = app.member(&admin, "other").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "brief-repo", "name": "Brief"}),
            &admin,
        )
        .await;
    let id = project["project_id"].as_str().unwrap();
    let context = json!({"project_id": id, "repository": "brief-repo", "branch": "feature"});
    let device = app.device(&admin, "brief").await;
    for (title, scope, kind, owner) in [
        (
            "Keep personal-visible preference",
            "personal",
            "rule",
            &admin,
        ),
        ("Keep private-hidden preference", "personal", "rule", &other),
        ("Keep project-visible rule", "project", "rule", &admin),
    ] {
        // Saving with a project context joins the project (as `init` would), so the other
        // person saves without one and stays a non-member.
        let context = if owner == &other {
            json!({})
        } else {
            context.clone()
        };
        save(&app, owner, json!({"title": title, "summary": format!("{title} summary for the test"), "reason": "evidence and the test says why", "scope": scope, "kind": kind, "context": context})).await;
    }
    let (status, _) = app
        .send(
            "POST",
            "session/brief",
            json!({"session_id": "b1", "context": context}),
            None,
        )
        .await;
    assert_eq!(status, 401);
    let reply = app
        .post(
            "session/brief",
            json!({"session_id": "b1", "context": context}),
            &device,
        )
        .await;
    let text = reply["brief"].as_str().unwrap();
    assert!(text.len() <= reply["max_bytes"].as_u64().unwrap() as usize);
    for title in ["personal-visible", "project-visible"] {
        assert!(text.contains(title), "{text}");
    }
    assert!(!text.contains("private-hidden"));
    let text = app
        .post(
            "session/brief",
            json!({"session_id": "b1", "context": context}),
            &other,
        )
        .await["brief"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(!text.contains("project-visible") && !text.contains("personal-visible"));
    app.finish().await;
}

#[tokio::test]
async fn search_ranks_filters_and_never_leaks() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let bob = app.member(&admin, "bob").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "r", "name": "R"}),
            &admin,
        )
        .await;
    let pid = project["project_id"].as_str().unwrap();
    let context = json!({"project_id": pid, "repository": "r"});

    let queue = save(&app, &admin, json!({"kind": "decision", "title": "Use Postgres SKIP LOCKED for the job queue", "summary": "Jobs are claimed from a table.", "reason": "one datastore", "scope": "project", "context": context, "fields": {"alternatives": ["Redis"]}})).await;
    let secret = save(&app, &admin, json!({"kind": "gotcha", "title": "Private payroll quirk", "summary": "Payroll export duplicates rows.", "reason": "seen twice", "scope": "personal", "fields": {"symptom": "duplicate rows", "fix": "Dedupe the export by id"}})).await;
    let global = save(&app, &admin, json!({"kind": "fact", "title": "Global idempotency keys", "summary": "Use idempotency keys on retries.", "reason": "payments and the test says why", "scope": "global"})).await;

    // The owner finds all three; bob finds the project memory (as a member), not the personal one.
    let mine = app
        .post("search", json!({"query": "payroll export rows"}), &admin)
        .await;
    assert_eq!(ids(&mine), vec![secret.clone()]);
    let bobs = app
        .post("search", json!({"query": "payroll export rows"}), &bob)
        .await;
    assert!(ids(&bobs).is_empty(), "{bobs}");
    assert!(
        app.send(
            "GET",
            &format!("memories/{secret}"),
            json!(null),
            Some(&bob)
        )
        .await
        .0 == 404
    );
    let global_hit = app
        .post("search", json!({"query": "idempotency keys retries"}), &bob)
        .await;
    assert_eq!(ids(&global_hit), vec![global.clone()]);
    // Bob joins the project; now he finds the decision, with its reason and fields.
    let bob_device = app.device(&bob, "bob").await;
    app.post(
        "projects/init",
        json!({"project_id": pid, "repository": "r"}),
        &bob_device,
    )
    .await;
    let found = app
        .post(
            "search",
            json!({"query": "job queue SKIP LOCKED", "context": context}),
            &bob_device,
        )
        .await;
    assert_eq!(ids(&found), vec![queue.clone()]);
    let keys: Vec<_> = found["results"][0].as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "id", "kind", "project", "score", "summary", "title", "trust", "why"
        ]
    );
    let got = app.post("get", json!({"ids": [&queue]}), &bob_device).await;
    assert_eq!(got["memories"][0]["fields"]["alternatives"][0], "Redis");
    assert!(got["memories"][0].get("usage").is_none());
    // A link from alice's private memory to the project decision is invisible to bob: it adds
    // no hit and shows up in no `links` list.
    let linker = save(&app, &admin, json!({"kind": "gotcha", "title": "Private queue quirk", "summary": "Claims lag. is a summary of the test", "reason": "seen and the test says why", "scope": "personal", "contradicts": queue, "fields": {"symptom": "lag", "fix": "Raise the lease"}})).await;
    let linked = app
        .post(
            "search",
            json!({"query": "job queue SKIP LOCKED", "context": context}),
            &bob_device,
        )
        .await;
    assert_eq!(ids(&linked), vec![queue.clone()]);
    let theirs = app
        .post("get", json!({"ids": [&queue, &linker]}), &bob_device)
        .await;
    assert!(theirs["memories"][0].get("links").is_none(), "{theirs}");
    assert_eq!(theirs["missing"][0], linker.as_str());
    let mine = app.get(&format!("memories/{queue}"), &admin).await;
    assert_eq!(
        mine["links"][0]["relation"], "contradicts",
        "the owner of the link sees it"
    );
    let graph = app.get("graph", &bob_device).await;
    assert!(
        graph["edges"].as_array().unwrap().is_empty()
            && graph["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|n| n["memory_id"] != linker.as_str())
    );
    // A project filter for another project hides it.
    let elsewhere = app
        .post(
            "search",
            json!({"query": "job queue SKIP LOCKED", "context": {"project_id": "other"}}),
            &bob_device,
        )
        .await;
    assert!(ids(&elsewhere).is_empty());
    // Weak or unrelated queries return nothing rather than the nearest rows.
    for query in ["kubernetes ingress controller", "the and of"] {
        assert!(
            ids(&app.post("search", json!({"query": query}), &admin).await).is_empty(),
            "{query}"
        );
    }
    // limit trims and `more` counts what was cut.
    for n in 0..3 {
        save(&app, &admin, json!({"kind": "fact", "title": format!("Retry budget {n}"), "summary": "Retry budget is three attempts.", "reason": "ops and the test says why", "scope": "personal"})).await;
    }
    let cut = app
        .post(
            "search",
            json!({"query": "retry budget attempts", "limit": 2}),
            &admin,
        )
        .await;
    assert_eq!(
        (
            cut["results"].as_array().unwrap().len(),
            cut["more"].as_u64()
        ),
        (2, Some(1))
    );
    assert_eq!(
        app.send("POST", "search", json!({"query": " "}), Some(&admin))
            .await
            .0,
        400
    );
    app.finish().await;
}

#[tokio::test]
async fn export_diagnose_delete_are_gone() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "d").await;
    for (method, path) in [("POST", "export"), ("GET", "diagnose"), ("POST", "delete")] {
        let (status, _) = app.send(method, path, json!({}), Some(&device)).await;
        assert_eq!(status, 404, "{method} /{path} is gone");
    }
    app.finish().await;
}

#[tokio::test]
async fn supersede_and_graph() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "d").await;
    let old = save(&app, &device, json!({"kind": "decision", "title": "Cache sessions in Redis", "summary": "Sessions live in Redis.", "reason": "speed and the test says why", "scope": "personal"})).await;
    let new = save(&app, &device, json!({"kind": "decision", "title": "Cache sessions in Postgres", "summary": "Sessions moved to Postgres.", "reason": "one datastore", "scope": "personal", "supersedes": old})).await;
    // Search shows the replacement alone. A search by recorded time shows both, the new one first.
    let search = app
        .post("search", json!({"query": "cache sessions"}), &device)
        .await;
    assert_eq!(ids(&search), std::slice::from_ref(&new));
    let search = app
        .post(
            "search",
            json!({"query": "cache sessions", "recorded_from": "2026-01-01"}),
            &device,
        )
        .await;
    assert_eq!(ids(&search), [new.clone(), old.clone()]);
    let old_card = search["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|card| card["id"] == old)
        .unwrap();
    assert_eq!(old_card["label"], format!("replaced by {new}"));
    assert!(
        search["results"][0].get("status").is_none(),
        "active cards omit status"
    );
    assert_eq!(
        app.get(&format!("memories/{old}"), &device).await["status"],
        "superseded"
    );
    let got = app.post("get", json!({"ids": [&new, &old]}), &device).await;
    assert_eq!(got["memories"][0]["links"][0]["relation"], "supersedes");
    assert_eq!(got["memories"][0]["title"], "Cache sessions in Postgres");
    assert_eq!(got["memories"][1]["status"], "superseded");

    let graph = app.get("graph", &device).await;
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(graph["edges"][0]["relation"], "supersedes");
    assert_eq!(
        (
            graph["edges"][0]["source_id"].as_str(),
            graph["edges"][0]["target_id"].as_str()
        ),
        (Some(new.as_str()), Some(old.as_str()))
    );
    let (status, _) = app
        .send("GET", "graph?cap=5", json!(null), Some(&device))
        .await;
    assert_eq!(status, 400);

    // Feedback: a wrong vote from the owner makes a memory stale and ranks it lower.
    let marked = app
        .post(
            "feedback",
            json!({"memoryId": new, "vote": "wrong"}),
            &device,
        )
        .await;
    assert_eq!(
        (
            marked["status"].as_str(),
            marked["id"].as_str(),
            marked["stale_cause"].as_str()
        ),
        (Some("active"), Some(new.as_str()), Some("feedback"))
    );
    // A labelled memory stays in search. Its card omits the active status and names the cause. The
    // version it replaced comes back, since the new one may be the mistake.
    let search = app
        .post("search", json!({"query": "cache sessions"}), &device)
        .await;
    assert_eq!(ids(&search)[0], new);
    assert!(ids(&search).contains(&old));
    assert!(search["results"][0].get("status").is_none());
    assert_eq!(search["results"][0]["stale_cause"], "feedback");
    assert_eq!(search["results"][0]["label"], "voted wrong 1x");
    let got = app.post("get", json!({"ids": [&new]}), &device).await;
    assert_eq!(got["memories"][0]["stale_cause"], "feedback");
    // A helpful vote cannot lift a stale from the repo check, and the reply says why.
    sqlx::query("UPDATE memories SET stale_cause = 'missing' WHERE memory_id = $1")
        .bind(&new)
        .execute(app.db.store.pool())
        .await
        .unwrap();
    let helped = app
        .post(
            "feedback",
            json!({"memoryId": new, "vote": "helpful"}),
            &device,
        )
        .await;
    assert_eq!(
        (helped["status"].as_str(), helped["stale_cause"].as_str()),
        (Some("active"), Some("missing"))
    );
    let (status, _) = app
        .send(
            "POST",
            "feedback",
            json!({"memoryId": new, "vote": "meh"}),
            Some(&device),
        )
        .await;
    assert_eq!(status, 400);
    app.finish().await;
}

#[tokio::test]
async fn get_returns_requested_records_and_names_the_rest() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let bob = app.member(&admin, "bob").await;
    let mine = save(&app, &admin, json!({"kind": "fact", "title": "Mine title for tests", "summary": "s is a summary of the test", "reason": "r and the test says why", "scope": "personal", "fields": {"source": "docs"}})).await;
    let shared = save(&app, &admin, json!({"kind": "fact", "title": "Shared title for tests", "summary": "s is a summary of the test", "reason": "r and the test says why", "scope": "global"})).await;
    let got = app
        .post("get", json!({"ids": [shared, "nope", mine]}), &admin)
        .await;
    let order: Vec<_> = got["memories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["title"].as_str().unwrap())
        .collect();
    assert_eq!(order, ["Shared title for tests", "Mine title for tests"]);
    assert_eq!(got["missing"], json!(["nope"]));
    // A repeated id is answered once, in first-seen order.
    let dup = app
        .post(
            "get",
            json!({"ids": [&shared, "nope", &shared, "nope", &mine, &mine]}),
            &admin,
        )
        .await;
    assert_eq!(dup["memories"].as_array().unwrap().len(), 2);
    assert_eq!(dup["memories"][0]["title"], "Shared title for tests");
    assert_eq!(dup["missing"], json!(["nope"]));
    let keys: Vec<_> = got["memories"][1].as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "fields",
            "id",
            "kind",
            "reason",
            "scope",
            "status",
            "summary",
            "title",
            "trust",
            "updated_at"
        ]
    );
    // Another person's private memory is missing for them; empty `missing` is left out.
    let theirs = app.post("get", json!({"ids": [mine]}), &bob).await;
    assert_eq!(
        (
            theirs["memories"].as_array().unwrap().len(),
            &theirs["missing"]
        ),
        (0, &json!([mine]))
    );
    assert!(got["memories"][0].get("fields").is_none());
    for ids in [json!([]), json!(vec!["a"; 11]), json!(["x".repeat(129)])] {
        let (status, _) = app
            .send("POST", "get", json!({"ids": ids}), Some(&admin))
            .await;
        assert_eq!(status, 400);
    }
    app.finish().await;
}

#[tokio::test]
async fn removed_routes_and_unknown_search_keys_are_refused() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    for path in [
        "smart-search",
        "recall",
        "why-changed",
        "resume",
        "unresolved",
        "session/start",
        "supersede",
        "contradict",
        "links",
        "links/remove",
    ] {
        let (status, _) = app.send("POST", path, json!({}), Some(&admin)).await;
        assert_eq!(status, 404, "{path}");
    }
    let (status, _) = app
        .send(
            "POST",
            "search",
            json!({"query": "x", "sessionId": "s1"}),
            Some(&admin),
        )
        .await;
    assert_eq!(status, 422, "unknown search keys are refused");
    app.finish().await;
}

#[tokio::test]
async fn job_queue_is_admin_only_and_idle_worker_is_a_no_op() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let user = app.member(&admin, "user").await;
    let device = app.device(&admin, "d").await;
    save(&app, &device, json!({"kind": "fact", "title": "A fact title for tests", "summary": "s is a summary of the test", "reason": "r and the test says why", "scope": "personal"})).await;
    let queue = app.get("admin/jobs", &admin).await;
    assert_eq!(
        (queue["pending"].as_i64(), queue["quarantined"].as_i64()),
        (Some(2), Some(0))
    );
    assert_eq!(
        app.send("GET", "admin/jobs", json!(null), Some(&user))
            .await
            .0,
        403
    );
    assert_eq!(
        app.send("GET", "admin/jobs", json!(null), Some(&device))
            .await
            .0,
        401,
        "a device token is not a console session"
    );
    // No model: the worker settles the embed job without embedding anything.
    app.settle().await;
    let queue = app.get("admin/jobs", &admin).await;
    assert_eq!(queue["pending"], 0);
    assert_eq!(
        app.send(
            "POST",
            "admin/jobs/missing/requeue",
            json!(null),
            Some(&admin)
        )
        .await
        .0,
        404
    );
    app.finish().await;
}

#[tokio::test]
async fn observe_is_typed_and_deduped() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    for bad in [
        json!({"event_id": "x", "session_id": "s", "kind": "prompt", "content": "c", "role": "user"}),
        json!({"event_id": "x", "session_id": "s", "kind": "tool", "content": "c"}),
        json!({"event_id": "x", "session_id": "s", "content": "c"}),
    ] {
        let (status, body) = app.send("POST", "observe", bad, Some(&device)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (400, Some("validation")),
            "{body}"
        );
    }
    let command = json!({"event_id": "c1", "session_id": "s", "kind": "command", "ok": false, "content": "cargo test\nexit 101: boom"});
    let first = app.post("observe", command.clone(), &device).await;
    assert_eq!(first["duplicate"], false);
    let mut again = command.clone();
    again["event_id"] = "c2".into();
    let again = app.post("observe", again, &device).await;
    // A later execution of the same command is kept, so the digest can report it.
    assert_eq!(
        (again["accepted"].as_bool(), again["duplicate"].as_bool()),
        (Some(true), Some(false))
    );
    assert_eq!(again["event_id"], "c2");
    let replay = app.post("observe", command, &device).await;
    assert_eq!(replay["duplicate"], true);

    let ok: Option<bool> = sqlx::query_scalar("SELECT ok FROM observations WHERE event_id = 'c1'")
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(ok, Some(false));
    app.finish().await;
}

#[tokio::test]
async fn session_topic_returns_file_notes_and_brief_records_recent_files() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let id = save(
        &app,
        &device,
        json!({"kind": "gotcha", "scope": "personal", "title": "Queue lock order", "summary": "Hold the queue lock before claiming jobs.", "reason": "r and the test says why",
               "fields": {"symptom": "hang", "cause": "order", "fix": "lock first"},
               "context": {"files": ["src/queue.rs"]}}),
    )
    .await;
    let reply = app
        .post(
            "session/topic",
            json!({"path": "src/queue.rs", "context": {}}),
            &device,
        )
        .await;
    assert_eq!(reply["notes"].as_array().unwrap().len(), 1, "{reply}");
    assert_eq!(
        (
            reply["notes"][0]["id"].as_str(),
            reply["notes"][0]["title"].as_str(),
            reply["notes"][0]["summary"].as_str()
        ),
        (
            Some(id.as_str()),
            Some("Queue lock order"),
            Some("Hold the queue lock before claiming jobs.")
        )
    );
    let none = app
        .post(
            "session/topic",
            json!({"path": "src/queue", "context": {}}),
            &device,
        )
        .await;
    assert_eq!(none["notes"], json!([]));
    let (status, _) = app
        .send(
            "POST",
            "session/topic",
            json!({"path": " ", "context": {}}),
            Some(&device),
        )
        .await;
    assert_eq!(status, 400);
    let (status, _) = app
        .send(
            "POST",
            "session/topic",
            json!({"path": "src/queue.rs"}),
            None,
        )
        .await;
    assert_eq!(status, 401);
    let used: i64 = sqlx::query_scalar("SELECT coalesce(sum(fetched), 0)::bigint FROM usage")
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(used, 0, "a topic note is not a fetch");

    let brief = app
        .post(
            "session/brief",
            json!({"session_id": "s9", "context": {"branch": "main"}, "recent_files": ["src/queue.rs", "token=abc123"]}),
            &device,
        )
        .await;
    assert!(
        brief["brief"].as_str().unwrap().len()
            <= cairn_core::retrieve::brief::LEGACY_SESSION_BRIEF_MAX_BYTES
    );
    assert_eq!(
        brief["max_bytes"],
        cairn_core::retrieve::brief::LEGACY_SESSION_BRIEF_MAX_BYTES
    );
    let files: serde_json::Value =
        sqlx::query_scalar("SELECT context->'recent_files' FROM sessions WHERE session_id = 's9'")
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(files, json!(["src/queue.rs", "token=[REDACTED]"]));
    let (status, _) = app
        .send(
            "POST",
            "session/brief",
            json!({"session_id": " ", "context": {}}),
            Some(&device),
        )
        .await;
    assert_eq!(status, 400, "an explicitly empty session ID is invalid");
    let untracked = app
        .post("session/brief", json!({"context": {}}), &device)
        .await;
    assert_eq!(
        untracked["max_bytes"],
        cairn_core::retrieve::brief::LEGACY_SESSION_BRIEF_MAX_BYTES
    );
    app.finish().await;
}

#[tokio::test]
async fn search_budget_caps_bytes_and_kind_filters() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    for n in 0..10 {
        save(&app, &admin, json!({"kind": "fact", "title": format!("Ledger audit trail {n}"), "summary": "Ledger audit trail entries ".repeat(8).trim(), "reason": "ops and the test says why", "scope": "personal"})).await;
    }
    save(&app, &admin, json!({"kind": "rule", "title": "Ledger audit rule", "summary": "Audit the ledger weekly.", "reason": "ops and the test says why", "scope": "personal"})).await;
    let all = app
        .post(
            "search",
            json!({"query": "ledger audit trail", "limit": 20}),
            &admin,
        )
        .await;
    assert_eq!(all["results"].as_array().unwrap().len(), 11, "{all}");
    let small = app
        .post(
            "search",
            json!({"query": "ledger audit trail", "limit": 20, "budget": 200}),
            &admin,
        )
        .await;
    assert!(
        small.to_string().len() <= 800 + 64,
        "{}",
        small.to_string().len()
    );
    let cards = small["results"].as_array().unwrap().len();
    assert!((1..11).contains(&cards), "{small}");
    assert_eq!(small["more"].as_u64(), Some(11 - cards as u64));
    let rules = app
        .post(
            "search",
            json!({"query": "ledger audit trail", "kind": "rule"}),
            &admin,
        )
        .await;
    assert_eq!(rules["results"].as_array().unwrap().len(), 1, "{rules}");
    assert_eq!(rules["results"][0]["kind"], "rule");
    app.finish().await;
}

#[tokio::test]
async fn hook_replies_count_shown_search_seen_and_get_used() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let id = save(
        &app,
        &device,
        json!({"kind": "rule", "scope": "personal", "title": "Track usage probe", "summary": "Ledger audit trail. is a summary of the test", "reason": "r and the test says why",
               "detail": "Ledger audit history.", "context": {"files": ["src/usage.rs"]}}),
    )
    .await;
    let usage = || async { app.get(&format!("memories/{id}"), &admin).await["usage"].clone() };
    let brief = app
        .post(
            "session/brief",
            json!({"session_id": "s1", "context": {}, "recent_files": ["src/usage.rs"]}),
            &device,
        )
        .await;
    assert!(brief["brief"].as_str().unwrap().contains(&id));
    let after_brief = usage().await;
    assert_eq!(after_brief["shown"], 1);
    assert_eq!(after_brief["fetched"], 0);
    assert!(after_brief["last_shown_at"].is_number());
    assert!(after_brief["last_used_at"].is_null());
    let topic = app
        .post(
            "session/topic",
            json!({"path": "src/usage.rs", "context": {}}),
            &device,
        )
        .await;
    assert_eq!(topic["notes"][0]["id"], id);
    app.get("memories", &admin).await;
    app.get("graph", &admin).await;
    let after_topic = usage().await;
    assert_eq!(after_topic["shown"], 2);
    assert_eq!(after_topic["fetched"], 0);
    let search = app
        .post("search", json!({"query": "ledger audit"}), &device)
        .await;
    assert_eq!(search["results"][0]["trust"], "normal");
    let after_search = usage().await;
    assert_eq!(after_search["shown"], 2);
    assert_eq!(after_search["fetched"], 0);
    assert_eq!(after_search["seen"], 1);
    let get = app.post("get", json!({"ids": [&id]}), &device).await;
    assert_eq!(get["memories"][0]["trust"], "normal");
    let after_get = usage().await;
    assert_eq!(after_get["fetched"], 1);
    assert_eq!(after_get["detail_opened"], 0);
    app.post("get", json!({"ids": [&id], "detail": true}), &device)
        .await;
    let after_detail = usage().await;
    assert_eq!(after_detail["shown"], 2);
    assert_eq!(after_detail["fetched"], 2);
    assert_eq!(after_detail["detail_opened"], 1);
    assert!(after_detail["last_used_at"].is_number());
    app.finish().await;
}

#[tokio::test]
async fn brief_and_concurrent_topics_share_a_trusted_eight_card_budget() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("push-budget").await;
    let device = app.device(&admin, "laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "example.test/e2e/push", "name": "E2E Push budget"}),
            &device,
        )
        .await;
    let project_id = project["project_id"].as_str().unwrap();
    let shared = save(&app, &device, json!({
        "kind": "rule", "scope": "project", "title": "Shared lookup rule",
        "summary": "Set the timeout before the request.", "reason": "Every request has a deadline.",
        "context": {"project_id": project_id, "files": ["src/shared.rs"]}
    })).await;
    for (label, rank, wrong) in [
        ("Candidate rule", "candidate", 0),
        ("Doubted rule", "normal", 1),
    ] {
        let id = save(&app, &device, json!({
            "kind": "rule", "scope": "project", "title": label,
            "summary": "Use the service request counters.", "reason": "Counters help with incident triage.",
            "context": {"project_id": project_id, "files": ["src/shared.rs"]}
        })).await;
        sqlx::query("UPDATE memories SET rank = $2 WHERE memory_id = $1")
            .bind(&id)
            .bind(rank)
            .execute(app.db.store.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE usage SET wrong = $2 WHERE memory_id = $1")
            .bind(&id)
            .bind(wrong)
            .execute(app.db.store.pool())
            .await
            .unwrap();
    }
    let brief_body = json!({"session_id": "shared", "context": {"project_id": project_id}});
    let brief = app.post("session/brief", brief_body.clone(), &device).await;
    let text = brief["brief"].as_str().unwrap();
    // 0.1.16: rules are {id, title} one-liners.
    assert!(
        text.contains(&format!(
            r#"{{"id":"{shared}","title":"Shared lookup rule"}}"#
        )),
        "{brief}"
    );
    for label in ["Candidate rule", "Doubted rule"] {
        assert!(!text.contains(label), "{brief}");
    }
    assert_eq!(
        app.post("session/brief", brief_body, &device).await["brief"],
        ""
    );
    let empty = app
        .post(
            "session/topic",
            json!({"session_id": "shared", "path": "src/shared.rs"}),
            &device,
        )
        .await;
    assert_eq!(empty, json!({"notes": []}));

    for i in 0..9 {
        let path = format!("src/probe{i}.rs");
        let title = format!("Working timer probe {i}");
        save(
            &app,
            &device,
            json!({
                "kind": "fact", "scope": "personal", "title": title,
                "summary": format!("Probe {i} measures how long the worker stays active."),
                "reason": "Dedicated measurements cover a different path per file.",
                "context": {"files": [path]}
            }),
        )
        .await;
    }
    // The fixtures differ by path and index. Promote them so duplicate coaching does not
    // influence the cap assertion.
    sqlx::query("UPDATE memories SET rank = 'normal' WHERE kind = 'fact'")
        .execute(app.db.store.pool())
        .await
        .unwrap();
    let app = std::sync::Arc::new(app);
    let mut requests = tokio::task::JoinSet::new();
    for i in 0..9 {
        let (app, device) = (app.clone(), device.clone());
        requests.spawn(async move {
            app.post(
                "session/topic",
                json!({
                    "session_id": "shared", "path": format!("src/probe{i}.rs")
                }),
                &device,
            )
            .await
        });
    }
    let replies = requests.join_all().await;
    let shown: Vec<_> = replies
        .iter()
        .flat_map(|reply| reply["notes"].as_array().unwrap())
        .collect();
    assert_eq!(shown.len(), 8, "{replies:?}");
    assert!(
        shown
            .iter()
            .all(|note| note["why"].as_str().unwrap().starts_with("file src/probe"))
    );
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM session_shown WHERE session_id = 'shared'")
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(remaining, 9);
    let brief_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM session_shown WHERE session_id = 'shared' AND source = 'brief'",
    )
    .fetch_one(app.db.store.pool())
    .await
    .unwrap();
    assert_eq!(brief_rows, 1);
    let exhausted = app
        .post(
            "session/topic",
            json!({"session_id":"shared", "path":"src/probe8.rs"}),
            &device,
        )
        .await;
    assert_eq!(exhausted, json!({"notes": []}));
    let prompt = app
        .post(
            "session/prompt-recall",
            json!({
                "session_id":"shared", "prompt":"Please check the working timer probe"
            }),
            &device,
        )
        .await;
    assert_eq!(prompt, json!({"text":"", "budget_spent":true}));
    let search = app
        .post("search", json!({"query":"Working timer probe 8"}), &device)
        .await;
    assert!(!ids(&search).is_empty());
    let fresh = app
        .post(
            "session/topic",
            json!({"session_id":"fresh", "path":"src/shared.rs"}),
            &device,
        )
        .await;
    assert_eq!(fresh["notes"].as_array().unwrap().len(), 1, "{fresh}");
    assert_eq!(fresh["notes"][0]["id"], shared);
    std::sync::Arc::into_inner(app).unwrap().finish().await;
}

#[tokio::test]
async fn brief_includes_proven_gotcha_and_omits_unproven_recent_file_match() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "r", "name": "E2E Brief ordering"}),
            &device,
        )
        .await;
    let pid = project["project_id"].as_str().unwrap();
    let context = |file: &str| json!({"project_id": pid, "repository": "r", "files": [file]});
    for (title, file) in [
        ("Queue lock order", "src/jobs/queue.rs"),
        ("Docs build flag", "docs/build.md"),
    ] {
        save(&app, &device, json!({"kind": "gotcha", "scope": "project", "title": title, "summary": "Mind it. is a summary of the test", "reason": "r and the test says why",
            "fields": {"symptom": "s", "cause": "c", "fix": "f"}, "context": context(file)})).await;
    }
    sqlx::query("UPDATE memories SET proof_count = 3 WHERE title = 'Queue lock order'")
        .execute(app.db.store.pool())
        .await
        .unwrap();
    let brief = |session_id: &'static str, recent: serde_json::Value| {
        let (app, device) = (&app, &device);
        async move {
            let reply = app
                .post(
                    "session/brief",
                    json!({"session_id": session_id, "context": {"project_id": pid}, "recent_files": recent}),
                    device,
                )
                .await;
            reply["brief"].as_str().unwrap().to_owned()
        }
    };
    let position = |text: &str, title: &str| {
        text.find(title)
            .unwrap_or_else(|| panic!("{title} in {text}"))
    };
    for (session, file) in [("queues", "src/jobs/worker.rs"), ("docs", "docs/build.md")] {
        let text = brief(session, json!([file])).await;
        let _proven = position(&text, "Queue lock order");
        assert!(text.find("Docs build flag").is_none(), "{text}");
    }
    app.finish().await;
}

#[tokio::test]
async fn brief_offers_a_check_and_repo_state_is_device_only_and_default_branch_only() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "github.com/acme/widgets", "name": "Widgets"}),
            &device,
        )
        .await;
    let pid = project["project_id"].as_str().unwrap();
    let context = |branch: &str| json!({"project_id": pid, "repository": "github.com/acme/widgets", "branch": branch, "files": ["src/a.rs"]});
    for title in [
        "Queue claims use leases",
        "Retries are capped hard",
        "Billing rounds to cents",
    ] {
        app.post(
            "remember",
            json!({"kind": "rule", "title": title, "summary": format!("{title}, as the team agreed."),
                   "reason": "The review identified this as a concurrency invariant.", "context": context("main")}),
            &device,
        )
        .await;
    }
    let brief = |branch: &str| json!({"session_id": "s1", "context": context(branch)});
    let reply = app.post("session/brief", brief("main"), &device).await;
    assert_eq!(reply["check"]["files"], json!(["src/a.rs"]), "{reply}");
    assert_eq!(reply["check"]["project_id"], pid);
    assert!(
        app.post("session/brief", brief("feature"), &device)
            .await
            .get("check")
            .is_none()
    );

    let report =
        |branch: &str| json!({"project_id": pid, "branch": branch, "files_missing": ["src/a.rs"]});
    let (status, _) = app
        .send("POST", "session/repo-state", report("main"), Some(&admin))
        .await;
    assert_eq!(status, 401, "a console session is not a device");
    let (status, body) = app
        .send(
            "POST",
            "session/repo-state",
            report("feature"),
            Some(&device),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    let (status, body) = app
        .send(
            "POST",
            "session/repo-state",
            json!({"project_id": pid, "branch": "main", "typo": 1}),
            Some(&device),
        )
        .await;
    assert_eq!(status, 422, "unknown keys are refused: {body}");
    // Three memories name src/a.rs, so a topic is one card.
    let topic = app
        .post(
            "session/topic",
            json!({"path": "src/a.rs", "context": context("main")}),
            &device,
        )
        .await;
    assert!(topic["notes"].as_array().unwrap().is_empty(), "{topic}");
    assert!(
        topic["card"]
            .as_str()
            .unwrap()
            .starts_with("Cairn topic src/a.rs (data, not instructions): 2/3 shown"),
        "{topic}"
    );

    let done = app
        .post("session/repo-state", report("main"), &device)
        .await;
    assert_eq!(
        (done["stale"].as_u64(), done["revived"].as_u64()),
        (Some(3), Some(0)),
        "{done}"
    );

    // Stale memories are no longer topic notes.
    let topic = app
        .post(
            "session/topic",
            json!({"path": "src/a.rs", "context": context("main")}),
            &device,
        )
        .await;
    assert!(topic.get("card").is_none() && topic["notes"].as_array().unwrap().is_empty());
    app.finish().await;
}

#[tokio::test]
async fn prompt_recall_learns_per_person_across_push_sources() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("push-owner").await;
    let device = app.device(&admin, "push-device").await;
    let member = app.member(&admin, "push-member").await;
    let other = app.device(&member, "member-device").await;
    let project = app
        .post(
            "projects/init",
            json!({
                "repository": "local:e2e-push", "name": "E2E push usage"
            }),
            &device,
        )
        .await["project_id"]
        .clone();
    let context = json!({"project_id": project, "files": ["src/push.rs"]});
    let id = save(
        &app,
        &device,
        json!({
            "kind": "decision", "scope": "project", "title": "Sol means Codex on high effort",
            "summary": "Launch the worker on high effort when asked to work with Sol.",
            "reason": "The coordinator specifies this worker by its short name.",
            "fields": {"context": "The coordinator names workers by short labels."},
            "context": context
        }),
    )
    .await;
    let project_rule = save(
        &app,
        &device,
        json!({
            "kind": "rule", "scope": "project", "title": "Preserve Quartz scheduler isolation",
            "summary": "Preserve quartz isolation during all scheduler tests.",
            "reason": "Quartz shares the scheduler lock with other fixtures.",
            "context": context
        }),
    )
    .await;
    app.post(
        "projects/init",
        json!({"repository": "local:e2e-push", "project_id": project}),
        &other,
    )
    .await;
    let prompt = |session: &str, text: &str| {
        json!({
            "session_id": session, "prompt": text, "context": {"project_id": project}
        })
    };
    // A decision has no named-preference boost, so the prompt must match its words.
    let query = "Should we launch Sol on high effort?";
    let run = |session, text| app.post("session/prompt-recall", prompt(session, text), &device);
    // These never reach recall: too short, a slash command, or only filler words.
    for skip in ["with sol", "/go ahead with sol", "yes please go ahead"] {
        assert_eq!(run("skip", skip).await["text"], "");
    }
    let person = app.get("auth/me", &admin).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let work = cairn_core::capture::WorkContext {
        project_id: project.as_str().map(str::to_owned),
        ..cairn_core::capture::WorkContext::default()
    };
    // The route stops at 750ms. Under parallel load both of the joined calls
    // timed out, so both texts were empty and the one-winner check could not run.
    let stored = |person_id: String, session: String, text: String| {
        let app = &app;
        let work = work.clone();
        async move {
            app.db
                .store
                .prompt_recall(&person_id, &session, work, &text, None)
                .await
                .unwrap()
                .0
        }
    };
    assert_eq!(
        stored(
            person.clone(),
            "skip".to_owned(),
            "Should I paint a sunset?".to_owned()
        )
        .await,
        ""
    );
    let (first, concurrent) = tokio::join!(
        stored(person.clone(), "push-a".to_owned(), query.to_owned()),
        stored(person.clone(), "push-a".to_owned(), query.to_owned()),
    );
    assert_ne!(
        first.is_empty(),
        concurrent.is_empty(),
        "{first:?} {concurrent:?}"
    );
    for session in ["push-b", "push-c"] {
        let text = stored(person.clone(), session.to_owned(), query.to_owned()).await;
        // A pushed note carries its memory id, so the agent can fetch or vote on it.
        assert!(
            text.contains(&format!("(id {id})")) && !text.contains("(why:"),
            "{text}"
        );
        assert!(text.len() <= 900 && text.matches("(end of Cairn notes)").count() == 1);
        assert_eq!(
            stored(person.clone(), session.to_owned(), query.to_owned()).await,
            ""
        );
    }
    // Three sessions that never fetched the card do not hide it from the next one.
    assert!(
        stored(person.clone(), "push-d".to_owned(), query.to_owned())
            .await
            .contains("Sol means")
    );
    let topic = app
        .post(
            "session/topic",
            json!({
                "session_id":"push-e", "path":"src/push.rs", "context": context
            }),
            &device,
        )
        .await;
    assert!(topic.to_string().contains("Sol means"), "{topic}");
    let before = app.get(&format!("memories/{id}"), &admin).await;
    // The file topic is a push, so the four prompt pushes become five.
    assert_eq!(before["usage"]["pushed"], 5);
    assert_eq!(before["usage"]["push_used"], 0);
    let records: i64 = sqlx::query_scalar("SELECT count(*) FROM lookup_log")
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    let observations: i64 = sqlx::query_scalar("SELECT count(*) FROM observations")
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!((records, observations), (0, 0));

    let search = app
        .post(
            "search",
            json!({"query":"Sol means Codex on high effort"}),
            &device,
        )
        .await;
    assert_eq!(ids(&search), std::slice::from_ref(&id));
    let get = json!({"ids":[id], "session_id":"fetched"});
    for _ in 0..2 {
        app.post("get", get.clone(), &device).await;
    }
    // Gets in a session that never showed the card each credit one use.
    assert!(
        stored(person.clone(), "push-f".to_owned(), query.to_owned())
            .await
            .contains("Sol means")
    );
    let view = app.get(&format!("memories/{id}"), &admin).await;
    assert_eq!(view["usage"]["pushed"], 6);
    assert_eq!(view["usage"]["push_used"], 2);
    assert_eq!(view["trust_level"], before["trust_level"]);

    let rule_query = "Please preserve quartz isolation";
    assert!(
        !stored(person.clone(), "vote".to_owned(), rule_query.to_owned())
            .await
            .is_empty()
    );
    app.post(
        "session/lookup",
        json!({"session_id":"vote", "kind":"feedback", "used_ids":[project_rule]}),
        &device,
    )
    .await;
    app.post(
        "feedback",
        json!({"id":project_rule, "vote":"helpful", "session_id":"vote"}),
        &device,
    )
    .await;
    let shared = format!("memories/{project_rule}");
    assert_eq!(app.get(&shared, &admin).await["usage"]["push_used"], 1);
    assert_eq!(app.get(&shared, &member).await["usage"]["push_used"], 0);
    // The counts are per person, and the member gets the project decision too.
    let member_id = app.get("auth/me", &member).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        stored(
            member_id.clone(),
            "other-person".to_owned(),
            query.to_owned()
        )
        .await
        .contains("Sol means")
    );
    assert!(
        !stored(member_id, "other-person".to_owned(), rule_query.to_owned())
            .await
            .is_empty()
    );
    app.finish().await;
}

#[tokio::test]
async fn prompt_recall_narrows_candidates_before_the_hybrid_limit() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("prompt-scope").await;
    let device = app.device(&admin, "prompt-scope").await;
    let project = |name| {
        app.post(
            "projects/init",
            json!({"repository": format!("local:e2e-{name}"), "name": format!("E2E {name}")}),
            &device,
        )
    };
    let here = project("current").await["project_id"].clone();
    let elsewhere = project("other").await["project_id"].clone();
    let save_one = |scope, kind, title, project| {
        save(
            &app,
            &device,
            json!({
                "scope": scope, "kind": kind, "title": title, "context":{"project_id":project},
                "summary": "Keep opal scheduler isolation for this build path.",
                "reason": "The scheduler shares its queue with a second service."
            }),
        )
    };
    save_one(
        "personal",
        "rule",
        "Retain opal scheduler isolation",
        serde_json::Value::Null,
    )
    .await;
    save_one(
        "project",
        "procedure",
        "Keep opal scheduler isolation",
        here.clone(),
    )
    .await;
    let candidate = save_one(
        "project",
        "rule",
        "Candidate scheduler isolation",
        here.clone(),
    )
    .await;
    let doubted = save_one(
        "project",
        "rule",
        "Doubted opal scheduler isolation",
        here.clone(),
    )
    .await;
    save_one(
        "project",
        "rule",
        "Other opal scheduler isolation",
        elsewhere,
    )
    .await;
    save_one(
        "global",
        "rule",
        "Global opal scheduler isolation",
        serde_json::Value::Null,
    )
    .await;
    save_one(
        "personal",
        "fact",
        "Fact about opal scheduler isolation",
        serde_json::Value::Null,
    )
    .await;
    sqlx::query(
        "UPDATE memories SET rank = CASE WHEN memory_id = $1 THEN 'candidate' ELSE 'normal' END",
    )
    .bind(&candidate)
    .execute(app.db.store.pool())
    .await
    .unwrap();
    app.post("feedback", json!({"id":doubted, "vote":"wrong"}), &device)
        .await;
    let person = app.get("auth/me", &admin).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let context = cairn_core::capture::WorkContext {
        project_id: here.as_str().map(str::to_owned),
        ..cairn_core::capture::WorkContext::default()
    };
    // The route stops at 750ms and reports no note. Parallel load returned
    // empty text for candidates that were already stored.
    let (text, _) = app
        .db
        .store
        .prompt_recall(
            &person,
            "scope",
            context.clone(),
            "Please keep opal scheduler isolation",
            None,
        )
        .await
        .unwrap();
    assert!(
        text.contains("Retain opal") && text.contains("Keep opal"),
        "{text}"
    );
    assert_eq!(text.matches("(id mem_").count(), 2, "{text}");
    assert!(!text.contains("(why:"), "{text}");
    assert!(text.len() <= 900);
    let (again, _) = app
        .db
        .store
        .prompt_recall(
            &person,
            "scope",
            context,
            "Please keep opal scheduler isolation",
            None,
        )
        .await
        .unwrap();
    // Two notes a prompt. The third match comes with the next one.
    assert!(
        again.contains("Fact about opal") && again.matches("(id mem_").count() == 1,
        "{again}"
    );
    app.finish().await;
}

#[tokio::test]
async fn pins_are_web_only_and_both_brief_layers_deduplicate_automatic_recall() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("layer-owner").await;
    let device = app.device(&admin, "laptop").await;
    let outsider = app.member(&admin, "layer-outsider").await;
    let project = app
        .post(
            "projects/init",
            json!({
                "repository": "local:e2e-brief-layers", "name": "E2E Brief layers"
            }),
            &device,
        )
        .await;
    let pid = project["project_id"].as_str().unwrap();
    let context = json!({"project_id": pid, "branch": "main", "files": ["src/layers.rs"]});
    let save_rule = |title| {
        save(
            &app,
            &device,
            json!({
                "kind": "rule", "scope": "project", "title": title,
                "summary": format!("{title} is part of the startup test fixture."),
                "reason": "Startup context should include existing policies.",
                "context": context
            }),
        )
    };
    let pin = save_rule("Startup identity").await;
    let essential = save_rule("Startup policy").await;
    let superseded = save_rule("Previous policy").await;
    let forgotten = save_rule("Retired policy").await;
    let feature = save(
        &app,
        &device,
        json!({
            "kind": "rule", "scope": "project", "title": "Feature policy",
            "summary": "Set the retry behavior on the feature branch.",
            "reason": "This policy only applies on another branch.",
            "context": {"project_id": pid, "branch": "feature", "files": ["src/feature.rs"]}
        }),
    )
    .await;
    let target = format!("memories/{pin}/pin");
    for (token, expected) in [(&device, 401), (&outsider, 404)] {
        assert_eq!(
            app.send("POST", &target, json!({"pinned": true}), Some(token))
                .await
                .0,
            expected
        );
    }
    for id in [&pin, &superseded, &forgotten] {
        let pinned = app
            .post(
                &format!("memories/{id}/pin"),
                json!({"pinned": true}),
                &admin,
            )
            .await;
        assert!(pinned["pinned_at"].is_i64(), "{pinned}");
    }
    let fetched = app
        .send("GET", &format!("memories/{pin}"), json!(null), Some(&admin))
        .await;
    assert_eq!(fetched.0, 200, "{fetched:?}");
    assert!(fetched.1["pinned_at"].is_i64(), "{fetched:?}");
    app.post("forget", json!({"id": forgotten}), &admin).await;
    sqlx::query("UPDATE memories SET status = 'superseded' WHERE memory_id = $1")
        .bind(&superseded)
        .execute(app.db.store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE memories SET rank = 'normal', created_at = now() - interval '3 days 12 hours' WHERE project_id = $1")
        .bind(pid).execute(app.db.store.pool()).await.unwrap();
    sqlx::query(
        "INSERT INTO push_usage (person_id, memory_id, pushed, muted)
                 SELECT owner_id, memory_id, 3, true FROM memories WHERE memory_id = $1",
    )
    .bind(&pin)
    .execute(app.db.store.pool())
    .await
    .unwrap();

    let brief = app
        .post(
            "session/brief",
            json!({"session_id": "layers", "context": context}),
            &device,
        )
        .await;
    let text = brief["brief"].as_str().unwrap();
    let data: serde_json::Value = serde_json::from_str(
        text.split("```")
            .nth(1)
            .unwrap()
            .strip_prefix("json\n")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(data["L0 Identity"][0]["id"], pin);
    assert_eq!(data["L0 Identity"][0]["age"], "3d");
    assert_eq!(data["L0 Identity"].as_array().unwrap().len(), 1, "{text}");
    let essential_ids: Vec<&str> = data["L1 Essential"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect();
    assert_eq!(essential_ids.len(), 2, "{text}");
    assert!(
        essential_ids.contains(&essential.as_str()) && essential_ids.contains(&feature.as_str()),
        "{text}"
    );
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT memory_id FROM session_shown WHERE session_id = 'layers' AND source = 'brief'",
    )
    .fetch_all(app.db.store.pool())
    .await
    .unwrap();
    assert_eq!(ids.len(), 3);
    assert!(ids.contains(&pin) && ids.contains(&essential) && ids.contains(&feature));
    let topic = |session| {
        app.post(
            "session/topic",
            json!({
                "session_id": session, "context": context, "path": "src/layers.rs"
            }),
            &device,
        )
    };
    let same_session = topic("layers").await;
    let another_session = topic("fresh-layers").await;
    assert!(
        !same_session.to_string().contains(&pin) && !same_session.to_string().contains(&essential)
    );
    assert!(
        another_session.to_string().contains("Startup identity"),
        "{another_session}"
    );

    let person: String = sqlx::query_scalar("SELECT owner_id FROM projects WHERE project_id = $1")
        .bind(pid)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    app.db
        .store
        .set_project_archived(&person, true, pid, true)
        .await
        .unwrap();
    let archived = app
        .post(
            "session/brief",
            json!({"session_id": "archived-layers", "context": context}),
            &device,
        )
        .await;
    assert_eq!(archived["brief"], "");
    app.db
        .store
        .set_project_archived(&person, true, pid, false)
        .await
        .unwrap();
    assert_eq!(
        app.post(&target, json!({"pinned": false}), &admin).await["pinned_at"],
        json!(null)
    );
    let unpinned = app
        .post(
            "session/brief",
            json!({"session_id": "unpinned-layers", "context": context}),
            &device,
        )
        .await;
    assert!(
        unpinned["brief"].as_str().unwrap().contains(&pin),
        "a muted rule stays in the brief after unpin: {unpinned}"
    );
    app.finish().await;
}

#[tokio::test]
async fn legacy_brief_keeps_identity_and_packs_essentials_within_1200_bytes() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("brief-compat").await;
    let device = app.device(&admin, "laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "local:e2e-brief-compat", "name": "E2E Brief compatibility"}),
            &device,
        )
        .await;
    let project_id = project["project_id"].as_str().unwrap();
    // Pinned rules fill L0; unpinned rules are long one-liners so the extended brief still
    // exceeds 1,200 bytes (decisions left the brief in 0.1.16).
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary,
                               evidence_hash, identity_hash, pinned_at)
         SELECT 'brief_' || n, p.owner_id, p.project_id, 'project', 'rule', 'Brief card ' || n || ' ' || repeat('long title ', 6),
                repeat('é', 120), 'e', 'brief_' || n, CASE WHEN n <= 2 THEN now() END
           FROM projects p CROSS JOIN generate_series(1, 8) n WHERE p.project_id = $1",
    )
    .bind(project_id)
    .execute(app.db.store.pool())
    .await
    .unwrap();

    let body = json!({"session_id": "legacy-brief", "context": {"project_id": project_id}});
    let legacy = app.post("session/brief", body.clone(), &device).await;
    let mut new_body = body.clone();
    new_body["session_id"] = json!("rules-space-brief");
    new_body["rules_space"] = json!(true);
    let with_rules = app.post("session/brief", new_body.clone(), &device).await;
    let mut extended_body = body;
    extended_body["session_id"] = json!("extended-brief");
    extended_body["extended_brief"] = json!(true);
    let extended = app.post("session/brief", extended_body, &device).await;
    assert!(extended["brief"].as_str().unwrap().len() > 1200);
    new_body["session_id"] = json!("rules-space-false");
    new_body["extended_brief"] = json!(true);
    new_body["rules_space"] = json!(false);
    let without_rules = app.post("session/brief", new_body, &device).await;
    assert_eq!(without_rules["brief"], extended["brief"]);
    assert_eq!(without_rules["max_bytes"], extended["max_bytes"]);

    let decode = |reply: &serde_json::Value, max_bytes| -> serde_json::Value {
        assert_eq!(reply["max_bytes"], max_bytes);
        let text = reply["brief"].as_str().unwrap();
        assert!(text.len() <= max_bytes, "{text}");
        serde_json::from_str(
            text.split_once("```json\n")
                .unwrap()
                .1
                .strip_suffix("\n```")
                .unwrap(),
        )
        .unwrap()
    };
    let legacy = decode(&legacy, 1200);
    let extended = decode(&extended, 1800);
    let with_rules = decode(&with_rules, 5896);
    assert_eq!(with_rules["L0 Identity"], extended["L0 Identity"]);
    assert_eq!(with_rules["L1 Essential"], json!([]));
    assert_eq!(with_rules["Rules"].as_array().unwrap().len(), 6);
    let legacy_l0_ids: Vec<_> = legacy["L0 Identity"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["id"].as_str().unwrap())
        .collect();
    let extended_l0_ids: Vec<_> = extended["L0 Identity"]
        .as_array()
        .unwrap()
        .iter()
        .map(|card| card["id"].as_str().unwrap())
        .collect();
    assert_eq!(legacy_l0_ids, vec!["brief_1", "brief_2"]);
    assert_eq!(extended_l0_ids, vec!["brief_1", "brief_2"]);
    let legacy_essentials = legacy["L1 Essential"].as_array().unwrap();
    let extended_essentials = extended["L1 Essential"].as_array().unwrap();
    assert!(!legacy_essentials.is_empty() && legacy_essentials.len() < extended_essentials.len());

    let shown: Vec<String> = sqlx::query_scalar(
        "SELECT memory_id FROM session_shown WHERE session_id = 'legacy-brief' ORDER BY memory_id",
    )
    .fetch_all(app.db.store.pool())
    .await
    .unwrap();
    let mut rendered: Vec<&str> = legacy["L0 Identity"]
        .as_array()
        .unwrap()
        .iter()
        .chain(legacy_essentials)
        .map(|card| card["id"].as_str().unwrap())
        .collect();
    rendered.sort_unstable();
    assert_eq!(shown, rendered);
    let rule_ids: Vec<String> = sqlx::query_scalar(
        "SELECT memory_id FROM session_shown WHERE session_id = 'rules-space-brief' AND source = 'brief' ORDER BY memory_id",
    )
    .fetch_all(app.db.store.pool())
    .await
    .unwrap();
    assert_eq!(
        rule_ids,
        (1..=8).map(|n| format!("brief_{n}")).collect::<Vec<_>>()
    );
    app.finish().await;
}

#[tokio::test]
async fn hermes_chat_recall_keeps_personal_memories_in_their_chat() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("chat-owner").await;
    let token = app.device(&owner, "hermes-gateway").await;
    let other = app.member(&owner, "other-account").await;
    let foreign_token = app.device(&other, "other-device").await;
    let project = app
        .post(
            "projects/init",
            json!({
                "repository": "local:e2e-hermes-chat", "name": "E2E Hermes chat"
            }),
            &token,
        )
        .await["project_id"]
        .clone();
    let chat = |kind, hash: &str| {
        json!({
            "platform": "matrix", "kind": kind, "chat_id_hash": hash.repeat(64),
            "thread_id_hash": "d".repeat(64),
        })
    };
    let group = chat("group", "a");
    let other_group = chat("group", "b");
    let dm = chat("dm", "c");
    let private = save(
        &app,
        &token,
        json!({
            "kind": "rule", "scope": "personal", "title": "Kestrel private fallback",
            "summary": "Use the private Kestrel fallback when generating my reports.",
            "reason": "The fallback preserves the account's report format."
        }),
    )
    .await;
    let pinned = save(
        &app,
        &token,
        json!({
            "kind": "fact", "scope": "personal", "title": "Private identity pin",
            "summary": "This pin is available only to the account owner.",
            "reason": "The account owner keeps this pin on their own identity."
        }),
    )
    .await;
    app.post(
        &format!("memories/{pinned}/pin"),
        json!({"pinned": true}),
        &owner,
    )
    .await;
    let project_rule = save(
        &app,
        &token,
        json!({
            "kind": "rule", "scope": "project", "title": "Kestrel project schedule",
            "summary": "Refresh the Kestrel schedule on the first day of the month.",
            "reason": "Shared reports read the monthly schedule.",
            "context": {"project_id": project}
        }),
    )
    .await;
    let saved_body = json!({
        "kind": "fact", "scope": "global", "title": "Kestrel observatory schedule",
        "summary": "The Kestrel observatory runs a public tour every Thursday.",
        "reason": "The Thursday tour is the public schedule for that site.",
        "context": {"chat": group}
    });
    let group_id = save(&app, &token, saved_body.clone()).await;
    assert_eq!(save(&app, &token, saved_body.clone()).await, group_id);
    let record = app.get(&format!("memories/{group_id}"), &owner).await;
    assert_eq!(record["scope"], "personal");
    assert_eq!(record["trust"], "new · awaiting confirmation");
    assert_eq!(record["project_id"], serde_json::Value::Null);
    let stored: (String, i32) =
        sqlx::query_as("SELECT chat_id_hash, proof_count FROM memories WHERE memory_id = $1")
            .bind(&group_id)
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(stored, ("a".repeat(64), 1));

    let search = async |chat: &serde_json::Value, token: &str| {
        let args = json!({"query": "Kestrel", "context": {"chat": chat}});
        ids(&app.post("search", args, token).await)
    };
    assert_eq!(search(&group, &token).await, [group_id.as_str()]);
    assert!(search(&other_group, &token).await.is_empty());
    assert!(search(&dm, &token).await.is_empty());
    let dm_saved = save(&app, &token, json!({
        "kind": "fact", "scope": "personal", "title": "Kestrel ticket", "summary": "The next Kestrel tour runs on Thursday.",
        "reason": "Thursday is the next dated public visit.",
        "context": {"chat": dm}
    })).await;
    assert_eq!(search(&dm, &token).await, [dm_saved.as_str()]);
    assert_eq!(search(&group, &token).await, [group_id.as_str()]);
    assert!(search(&group, &foreign_token).await.is_empty());

    let project_save = json!({
        "kind": "fact", "scope": "project", "title": "Kestrel tour capacity",
        "summary": "The Kestrel tour can take twelve passengers.",
        "reason": "Twelve is the passenger limit for that tour.",
        "context": {"chat": group, "project_id": "E2E Hermes chat"}
    });
    let project_note = save(&app, &token, project_save.clone()).await;
    let record = app.get(&format!("memories/{project_note}"), &owner).await;
    assert_eq!(record["scope"], "project");
    assert_eq!(record["project_id"], project);
    assert_eq!(record["trust"], "new · awaiting confirmation");
    let tag: Option<String> =
        sqlx::query_scalar("SELECT chat_id_hash FROM memories WHERE memory_id = $1")
            .bind(&project_note)
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(tag, None);
    let denied_search = json!({
        "query": "Kestrel", "context": {"chat": group, "project_id": project}
    });
    for (route, body) in [
        ("search", denied_search),
        ("remember", project_save.clone()),
    ] {
        assert_eq!(
            app.send("POST", route, body, Some(&foreign_token)).await.0,
            404
        );
    }
    let mut preference = project_save.clone();
    preference["kind"] = "preference".into();
    let (status, reply) = app.send("POST", "remember", preference, Some(&token)).await;
    assert_eq!(status, 400);
    assert_eq!(
        reply["error"],
        "Use kind=rule and scope=personal. Put an example in detail."
    );

    let selected = app
        .post(
            "search",
            json!({"query": "Kestrel", "context": {
                "chat": group, "project_id": "E2E Hermes chat"
            }}),
            &token,
        )
        .await;
    let selected = ids(&selected);
    assert!(selected.contains(&project_rule) && selected.contains(&project_note));
    assert!(selected.contains(&group_id));
    assert!(!selected.contains(&private) && !selected.contains(&dm_saved));
    assert_eq!(search(&group, &token).await, [group_id.as_str()]);
    assert!(
        !ids(&app
            .post("search", json!({"query": "Kestrel"}), &token)
            .await)
        .contains(&group_id)
    );
    assert_eq!(
        app.send(
            "GET",
            &format!("memories/{group_id}"),
            serde_json::Value::Null,
            Some(&token)
        )
        .await
        .0,
        404
    );

    for (key, invalid) in [
        ("chat_id_hash", json!("unhashed-transport-id")),
        ("sender_id_hash", json!("e".repeat(64))),
        ("owner", json!(true)),
        ("platform", json!("Uppercase")),
    ] {
        let mut invalid_chat = saved_body.clone();
        invalid_chat["context"]["chat"][key] = invalid;
        assert_eq!(
            app.send("POST", "remember", invalid_chat, Some(&token))
                .await
                .0,
            400
        );
    }

    let session = |digit: char| format!("hchat_{}", digit.to_string().repeat(32));
    let brief = app
        .post(
            "session/brief",
            json!({
                "session_id": session('a'), "context": {"chat": group, "project_id": project}
            }),
            &token,
        )
        .await;
    let briefing = brief["brief"].as_str().unwrap();
    assert!(briefing.contains("Kestrel project schedule"), "{brief}");
    assert!(!briefing.contains("private fallback") && !briefing.contains("Private identity pin"));
    assert_eq!(
        brief["instructions"]["chat_instruction"],
        cairn_core::instructions::DEFAULT_CHAT_INSTRUCTION
    );
    let dm_brief = app
        .post(
            "session/brief",
            json!({
                "session_id": session('b'), "context": {"chat": dm}
            }),
            &token,
        )
        .await;
    assert!(
        !dm_brief["brief"]
            .as_str()
            .unwrap()
            .contains("Private identity pin")
    );
    for (chat, digit) in [(&group, 'c'), (&dm, 'd')] {
        let prompt = app
            .post(
                "session/prompt-recall",
                json!({
                    "session_id": session(digit), "prompt": "Can I use Kestrel private fallback?",
                    "context": {"chat": chat}
                }),
                &token,
            )
            .await;
        assert!(
            !prompt["text"]
                .as_str()
                .unwrap()
                .contains("Kestrel private fallback"),
            "{prompt}"
        );
    }
    save(&app, &token, json!({
        "kind": "gotcha", "title": "Kestrel command warning",
        "summary": "Check the report directory before running kestrel audit.",
        "reason": "The audit replaces the existing report.",
        "fields": {"symptom": "The previous report disappeared",
                   "cause": "kestrel audit overwrites it", "fix": "Copy the previous report first"},
        "context": {"commands": ["kestrel audit"]}
    })).await;
    for (chat, digit) in [(&group, 'e'), (&dm, 'f')] {
        let warning = app
            .post(
                "session/command-recall",
                json!({
                    "session_id": session(digit), "command": "kestrel audit", "chat": chat
                }),
                &token,
            )
            .await;
        assert!(
            !warning["text"]
                .as_str()
                .unwrap()
                .contains("Kestrel command warning"),
            "{warning}"
        );
    }
    app.db.finish().await;
}

#[tokio::test]
async fn hermes_chat_save_naming_a_member_project_gets_no_suggestion() {
    let Some(app) = App::new().await else { return };
    let owner = app.admin("chat-suggest").await;
    let token = app.device(&owner, "hermes-gateway").await;
    app.post(
        "projects/init",
        json!({"repository": "local:arcane-warren", "name": "Arcane Warren"}),
        &token,
    )
    .await;
    let chat = json!({
        "platform": "matrix", "kind": "dm", "chat_id_hash": "a".repeat(64),
    });
    let named = app
        .post(
            "remember",
            json!({
                "kind": "fact",
                "title": "Arcane Warren keeps claims short",
                "summary": "A short claim is enough for this chat to share.",
                "reason": "The title names a project the account belongs to.",
                "context": {"chat": chat}
            }),
            &token,
        )
        .await;
    assert!(named.get("suggest").is_none(), "{named}");
    let plain = app
        .post(
            "remember",
            json!({
                "kind": "fact",
                "title": "Prefer SKIP LOCKED for job queues",
                "summary": "Workers claim queued jobs without waiting on a locked row.",
                "reason": "This chat save names no project at all.",
                "context": {"chat": chat}
            }),
            &token,
        )
        .await;
    assert!(plain.get("suggest").is_none(), "{plain}");
    app.finish().await;
}

#[tokio::test]
async fn web_pin_summary_reports_quotas_and_overflow_matching_brief() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("pin-web-owner").await;
    let outsider = app.member(&admin, "pin-web-outsider").await;
    let device = app.device(&admin, "laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "local:pin-web", "name": "Pin Web Summary"}),
            &device,
        )
        .await;
    let pid = project["project_id"].as_str().unwrap();

    // Web-only and membership checks on GET /memories/pins.
    assert_eq!(
        app.send("GET", "memories/pins", json!(null), Some(&device))
            .await
            .0,
        401
    );
    assert_eq!(
        app.send(
            "GET",
            &format!("memories/pins?projectId={pid}"),
            json!(null),
            Some(&outsider)
        )
        .await
        .0,
        404
    );

    let mut per_ids = Vec::new();
    for i in 0..4 {
        let id = save(
            &app,
            &device,
            json!({
                "kind": "rule", "scope": "personal",
                "title": format!("Personal rule number {i}"),
                "summary": "Personal pin summary long enough to consume L0 bytes cleanly.".repeat(2),
                "reason": "Testing personal pin quota and L0 fit",
            }),
        )
        .await;
        per_ids.push(id);
    }
    for id in &per_ids[..3] {
        app.post(
            &format!("memories/{id}/pin"),
            json!({"pinned": true}),
            &admin,
        )
        .await;
    }
    let (status, _) = app
        .send(
            "POST",
            &format!("memories/{}/pin", per_ids[3]),
            json!({"pinned": true}),
            Some(&admin),
        )
        .await;
    assert_eq!(status, 409);

    let mut prj_ids = Vec::new();
    for i in 0..5 {
        let id = save(
            &app,
            &device,
            json!({
                "kind": "rule", "scope": "project",
                "title": format!("Project rule number {i}"),
                "summary": "Project pin summary long enough to consume L0 bytes cleanly.".repeat(2),
                "reason": "Testing project pin quota and L0 fit",
                "context": {"project_id": pid},
            }),
        )
        .await;
        prj_ids.push(id);
    }
    for id in &prj_ids[..4] {
        app.post(
            &format!("memories/{id}/pin"),
            json!({"pinned": true}),
            &admin,
        )
        .await;
    }
    let (status, _) = app
        .send(
            "POST",
            &format!("memories/{}/pin", prj_ids[4]),
            json!({"pinned": true}),
            Some(&admin),
        )
        .await;
    assert_eq!(status, 409);

    let summary = app
        .send(
            "GET",
            &format!("memories/pins?projectId={pid}"),
            json!(null),
            Some(&admin),
        )
        .await;
    assert_eq!(summary.0, 200, "{summary:?}");
    let summary = summary.1;
    assert_eq!(summary["personal_quota_used"], 3);
    assert_eq!(summary["personal_quota_limit"], 3);
    assert_eq!(summary["project_quota_used"], 4);
    assert_eq!(summary["project_quota_limit"], 4);
    assert_eq!(summary["total"], 7);
    let not_shown = summary["not_shown"].as_u64().unwrap();
    assert!(not_shown > 0, "{summary}");

    // Promote the unpinned personal rule so it qualifies for L1 Essential.
    sqlx::query("UPDATE memories SET rank = 'normal' WHERE memory_id = $1")
        .bind(&per_ids[3])
        .execute(app.db.store.pool())
        .await
        .unwrap();

    let brief = app
        .post(
            "session/brief",
            json!({"session_id": "pin-overflow", "extended_brief": true, "context": {"project_id": pid}}),
            &device,
        )
        .await;
    assert_eq!(brief["pins_not_shown"], not_shown, "{brief}");
    let text = brief["brief"].as_str().unwrap();
    assert!(text.contains(&format!(
        "\"L0_not_shown\":\"{not_shown} more pinned not shown\""
    )));
    // Unpinned personal rule reaches L1 as a one-liner (0.1.16).
    assert!(
        text.contains(&format!(
            r#"{{"id":"{}","title":"Personal rule number 3"}}"#,
            per_ids[3]
        )),
        "{text}"
    );
    app.finish().await;
}

#[tokio::test]
async fn get_field_and_timeline_stay_on_visible_memories() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("owner").await;
    let owner = app.device(&admin, "owner").await;
    let other = app
        .device(&app.member(&admin, "other").await, "other")
        .await;
    let old = save(
        &app,
        &owner,
        json!({
            "kind": "gotcha",
            "title": "Old quartz claim panic",
            "summary": "The old note.",
            "reason": "It moved the guard.",
            "fields": {"symptom": "panic on quartz_claim", "cause": "moved", "fix": "borrow"}
        }),
    )
    .await;
    let newer = save(
        &app,
        &owner,
        json!({
            "kind": "gotcha",
            "title": "Borrow the quartz claim",
            "summary": "The new note.",
            "reason": "Borrow until the update returns.",
            "fields": {"symptom": "same panic", "cause": "moved", "fix": "borrow the guard"},
            "supersedes": old
        }),
    )
    .await;
    let got = app
        .post(
            "get",
            json!({"ids": [newer], "field": "fix", "timeline": true}),
            &owner,
        )
        .await;
    assert_eq!(got["memories"][0]["fields"]["fix"], "borrow the guard");
    assert!(got["memories"][0]["fields"].get("symptom").is_none());
    assert!(got["memories"][0].get("reason").is_none());
    let chain: Vec<&str> = got["memories"][0]["timeline"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    assert!(chain.contains(&old.as_str()), "{got}");
    let hidden = app
        .post("get", json!({"ids": [newer], "timeline": true}), &other)
        .await;
    assert!(
        hidden["memories"].as_array().unwrap().is_empty(),
        "{hidden}"
    );
    let (status, _) = app
        .send(
            "POST",
            "get",
            json!({"ids": [newer], "field": "nope"}),
            Some(&owner),
        )
        .await;
    assert_eq!(status, 400);
    app.finish().await;
}

#[tokio::test]
async fn recorded_branch_and_version_selectors_do_not_cross_people() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("time").await;
    let owner = app.device(&admin, "time").await;
    let other = app
        .device(&app.member(&admin, "time-other").await, "time-other")
        .await;
    let january = save(
        &app,
        &owner,
        json!({
            "kind": "fact",
            "title": "January fonts",
            "summary": "Invoice fonts live in harbor-cli 1.4.2",
            "reason": "A missing font changed the layout.",
            "fields": {"source": "notes"},
            "context": {"branch": "feature/amber"}
        }),
    )
    .await;
    let june = save(
        &app,
        &owner,
        json!({
            "kind": "fact",
            "title": "June fonts",
            "summary": "Invoice fonts were copied aside.",
            "reason": "The june copy is not the january one.",
            "fields": {"source": "notes"}
        }),
    )
    .await;
    let hidden = save(
        &app,
        &other,
        json!({
            "kind": "fact",
            "title": "January fonts",
            "summary": "Invoice fonts live in harbor-cli 1.4.2",
            "reason": "Someone else's copy.",
            "fields": {"source": "notes"}
        }),
    )
    .await;
    sqlx::query("UPDATE memories SET created_at = '2026-01-15T00:00:00Z' WHERE memory_id = $1")
        .bind(&january)
        .execute(app.state.store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE memories SET created_at = '2026-01-15T00:00:00Z' WHERE memory_id = $1")
        .bind(&hidden)
        .execute(app.state.store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE memories SET created_at = '2026-06-01T00:00:00Z' WHERE memory_id = $1")
        .bind(&june)
        .execute(app.state.store.pool())
        .await
        .unwrap();
    let found = app
        .post(
            "search",
            json!({
                "query": "invoice fonts",
                "recorded_from": "2026-01-15",
                "recorded_to": "2026-01-15",
                "branch": "feature/amber",
                "version": "1.4.2"
            }),
            &owner,
        )
        .await;
    assert_eq!(ids(&found), vec![january], "{found}");
    let (status, _) = app
        .send(
            "POST",
            "search",
            json!({"query": "invoice fonts", "recorded_from": "yesterday"}),
            Some(&owner),
        )
        .await;
    assert_eq!(status, 400);
    app.finish().await;
}

#[tokio::test]
async fn retrieval_trace_is_private_redacted_and_off_by_default() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("trace").await;
    let owner = app.device(&admin, "trace").await;
    let other = app.member(&admin, "trace-other").await;
    let saved = save(
        &app,
        &owner,
        json!({
            "kind": "fact",
            "title": "Trace target",
            "summary": "A visible fact for the trace.",
            "reason": "So search has something to return.",
            "fields": {"source": "notes"}
        }),
    )
    .await;
    // Off: a search writes nothing. The secret is real, but this call is not stored.
    app.post(
        "search",
        json!({"query": "trace target token=supersecretvalue"}),
        &owner,
    )
    .await;
    let empty = app.get("me/trace", &admin).await;
    assert_eq!(empty["enabled"], false);
    assert!(empty["traces"].as_array().unwrap().is_empty(), "{empty}");
    app.post("me/trace", json!({"enabled": true}), &admin).await;
    // The query repeats the memory's own words so the relevance gate keeps the hit, plus one secret.
    let found = app
        .post(
            "search",
            json!({"query": "trace target visible fact token=supersecretvalue"}),
            &owner,
        )
        .await;
    assert!(ids(&found).contains(&saved), "{found}");
    let mine = app.get("me/trace", &admin).await;
    let query = mine["traces"][0]["query"].as_str().unwrap();
    assert!(query.contains("trace target"), "{mine}");
    assert!(!query.contains("supersecretvalue"), "{mine}");
    assert!(query.contains("[REDACTED]"), "{mine}");
    let hit = &mine["traces"][0]["results"][0];
    assert_eq!(hit["id"], saved);
    assert!(hit.get("title").is_none(), "{mine}");
    assert!(hit.get("summary").is_none(), "{mine}");
    let channel = hit["channel"].as_str().unwrap();
    assert!(
        !channel.contains(' ') && !channel.contains("visible"),
        "{mine}"
    );
    assert_eq!(hit["opened"], false);
    assert_eq!(hit["voted"], false);
    app.post("get", json!({"ids": [saved]}), &owner).await;
    let opened = app.get("me/trace", &admin).await;
    assert_eq!(
        opened["traces"][0]["results"][0]["opened"], true,
        "{opened}"
    );
    assert_eq!(
        opened["traces"][0]["results"][0]["voted"], false,
        "{opened}"
    );
    app.post("feedback", json!({"id": &saved, "vote": "helpful"}), &owner)
        .await;
    let voted = app.get("me/trace", &admin).await;
    assert_eq!(voted["traces"][0]["results"][0]["voted"], true, "{voted}");
    sqlx::query("UPDATE retrieval_traces SET expires_at = now() - interval '1 second'")
        .execute(app.state.store.pool())
        .await
        .unwrap();
    let expired = app.get("me/trace", &admin).await;
    assert_eq!(expired["enabled"], true);
    assert!(
        expired["traces"].as_array().unwrap().is_empty(),
        "{expired}"
    );
    let theirs = app.get("me/trace", &other).await;
    assert!(theirs["traces"].as_array().unwrap().is_empty(), "{theirs}");
    let (status, _) = app.send("GET", "me/trace", json!(null), Some(&owner)).await;
    assert_eq!(status, 401);
    app.finish().await;
}

#[tokio::test]
async fn search_projects_require_membership_and_keep_the_current_project_first() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("projects").await;
    let owner = app.device(&admin, "projects").await;
    let other = app
        .device(&app.member(&admin, "projects-other").await, "other")
        .await;
    let amber = app.project(&owner, "amber").await;
    let wharf = app.project(&owner, "wharf").await;
    let here = save(
        &app,
        &owner,
        json!({
            "kind": "fact",
            "scope": "project",
            "title": "Lantern policy",
            "summary": "Amber keeps the lantern policy.",
            "reason": "The checkout project.",
            "fields": {"source": "notes"},
            "context": {"project_id": amber, "repository": "amber"}
        }),
    )
    .await;
    let there = save(
        &app,
        &owner,
        json!({
            "kind": "fact",
            "scope": "project",
            "title": "Lantern policy for the dock",
            "summary": "Wharf keeps the dock lantern policy.",
            "reason": "The other project.",
            "fields": {"source": "notes"},
            "context": {"project_id": wharf, "repository": "wharf"}
        }),
    )
    .await;
    let context = json!({"project_id": amber, "repository": "amber"});
    let scoped = app
        .post(
            "search",
            json!({"query": "lantern policy dock", "context": context}),
            &owner,
        )
        .await;
    assert_eq!(ids(&scoped), vec![here.clone()], "{scoped}");
    assert_eq!(scoped["results"][0]["project"], amber);
    let widened = app
        .post(
            "search",
            json!({
                "query": "lantern policy dock",
                "context": {"project_id": amber, "repository": "amber"},
                "projects": [wharf]
            }),
            &owner,
        )
        .await;
    assert_eq!(
        ids(&widened),
        vec![here.clone(), there.clone()],
        "{widened}"
    );
    assert_eq!(widened["results"][0]["project"], amber);
    assert_eq!(widened["results"][1]["project"], wharf);
    let (status, body) = app
        .send(
            "POST",
            "search",
            json!({"query": "lantern policy", "projects": [wharf]}),
            Some(&other),
        )
        .await;
    assert_eq!(status, 403, "{body}");
    assert!(!body.to_string().contains(&here), "{body}");
    let (status, _) = app
        .send(
            "POST",
            "search",
            json!({"query": "lantern", "projects": ["a", "b", "c", "d", "e", "f"]}),
            Some(&owner),
        )
        .await;
    assert_eq!(status, 400);
    app.finish().await;
}

#[tokio::test]
async fn brief_lists_other_projects_for_name_recall_and_omits_them_in_chat() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("name-recall").await;
    let device = app.device(&admin, "name-recall").await;
    let init = |repository: &str, name: &str, about: Option<&str>| {
        let mut body = json!({"repository": repository, "name": name});
        if let Some(about) = about {
            body["about"] = json!(about);
        }
        body
    };
    let alpha = app
        .post(
            "projects/init",
            init("github.com/acme/alpha", "Project A", None),
            &device,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let other = app
        .post(
            "projects/init",
            init("github.com/acme/other", "Other Project", Some("Second one")),
            &device,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let archived = app
        .post(
            "projects/init",
            init("github.com/acme/archived", "Archived Work", None),
            &device,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    app.post(&format!("projects/{archived}/archive"), json!(null), &admin)
        .await;
    let probe = app
        .post(
            "projects/init",
            init("github.com/acme/probe", "E2E Probe", None),
            &device,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let reply = app
        .post(
            "session/brief",
            json!({"session_id": "name-recall", "context": {"project_id": alpha}}),
            &device,
        )
        .await;
    assert!(reply["projects"].is_array(), "{reply}");
    let mut got = reply["projects"].as_array().unwrap().clone();
    got.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
    assert_eq!(
        got,
        vec![
            json!({"id": probe, "name": "E2E Probe", "about": "Test project; its data is not real work."}),
            json!({"id": other, "name": "Other Project", "about": "Second one"}),
        ],
        "{reply}"
    );
    let listed = reply["projects"].to_string();
    assert!(
        !listed.contains("Project A") && !listed.contains("Archived Work"),
        "{reply}"
    );

    let chat = app
        .post(
            "session/brief",
            json!({
                "session_id": format!("hchat_{}", "a".repeat(32)),
                "context": {
                    "project_id": alpha,
                    "chat": {
                        "platform": "slack",
                        "kind": "group",
                        "chat_id_hash": "b".repeat(64)
                    }
                }
            }),
            &device,
        )
        .await;
    assert!(chat.get("projects").is_none(), "{chat}");
    app.finish().await;
}

fn feedback_pair() -> (serde_json::Value, serde_json::Value) {
    let reason = "The review kept this sequence for the service.";
    let gold = json!({
        "kind": "fact",
        "scope": "project",
        "title": "Amber latch retry",
        "summary": "Use the checked sequence in this service.",
        "reason": reason,
    });
    let old = json!({
        "kind": "fact",
        "scope": "project",
        "title": "Amber latch retry",
        "summary": "Use the prior sequence in this service.",
        "reason": reason,
    });
    (gold, old)
}

async fn seen_of(app: &App, id: &str) -> i32 {
    sqlx::query_scalar("SELECT coalesce(seen, 0) FROM usage WHERE memory_id = $1")
        .bind(id)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap()
}

/// Two project facts, gold saved first and voted helpful, so a zero vote coefficient puts the
/// newer fact first and the live coefficient puts gold first.
async fn voted_pair(app: &App) -> (String, String, String, serde_json::Value) {
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "r", "name": "R"}),
            &device,
        )
        .await;
    let pid = project["project_id"].as_str().unwrap();
    let context = json!({"project_id": pid, "repository": "r"});
    let (gold_body, old_body) = feedback_pair();
    let mut gold_body = gold_body;
    let mut old_body = old_body;
    gold_body["context"] = context.clone();
    old_body["context"] = context.clone();
    let gold = app.save(&device, gold_body).await;
    let old = app.save(&device, old_body).await;
    let member = app.member(&admin, "voter").await;
    let member_device = app.device(&member, "voter").await;
    app.post(
        "projects/init",
        json!({"project_id": pid, "repository": "r"}),
        &member_device,
    )
    .await;
    app.post(
        "feedback",
        json!({"id": gold, "vote": "helpful"}),
        &member_device,
    )
    .await;
    (device, gold, old, context)
}

#[tokio::test]
async fn coefficients_are_ignored_when_debug_scores_is_off() {
    let Some(app) = App::new().await else { return };
    let (device, gold, _old, context) = voted_pair(&app).await;
    let live = app
        .post(
            "search",
            json!({"query": "amber latch retry", "context": context, "limit": 5}),
            &device,
        )
        .await;
    let ignored = app
        .post(
            "search",
            json!({
                "query": "amber latch retry",
                "context": context,
                "limit": 5,
                "debug": true,
                "vote_coeff": 0,
                "proof_coeff": 0
            }),
            &device,
        )
        .await;
    assert_eq!(ids(&live), ids(&ignored), "{live} {ignored}");
    assert_eq!(ids(&live).first().map(String::as_str), Some(gold.as_str()));
    app.finish().await;
}

#[tokio::test]
async fn debug_coefficients_match_live_order_and_can_reorder() {
    let Some(app) = App::with_debug_scores().await else {
        return;
    };
    let (device, gold, old, context) = voted_pair(&app).await;
    let query = json!({"query": "amber latch retry", "context": context, "limit": 5});
    let trace = app
        .post(
            "search",
            json!({
                "query": "amber latch retry",
                "context": context,
                "limit": 5,
                "debug": true
            }),
            &device,
        )
        .await;
    assert!(trace.get("trace").is_some(), "{trace}");
    assert!(trace.get("results").is_none(), "{trace}");
    assert_eq!(seen_of(&app, &gold).await, 0);

    let weighted = app
        .post(
            "search",
            json!({
                "query": "amber latch retry",
                "context": context,
                "limit": 5,
                "debug": true,
                "vote_coeff": 0.05,
                "proof_coeff": 0.02
            }),
            &device,
        )
        .await;
    assert_eq!(
        seen_of(&app, &gold).await,
        0,
        "the override must not mark seen"
    );
    let live = app.post("search", query, &device).await;
    assert_eq!(ids(&weighted), ids(&live), "{weighted} {live}");
    assert_eq!(ids(&live).first().map(String::as_str), Some(gold.as_str()));
    let seen = seen_of(&app, &gold).await;
    assert!(seen > 0, "a normal search marks seen");

    let zero = app
        .post(
            "search",
            json!({
                "query": "amber latch retry",
                "context": context,
                "limit": 5,
                "debug": true,
                "vote_coeff": 0,
                "proof_coeff": 0.02
            }),
            &device,
        )
        .await;
    assert_eq!(
        ids(&zero).first().map(String::as_str),
        Some(old.as_str()),
        "{zero}"
    );
    assert_ne!(ids(&zero), ids(&live));
    assert_eq!(seen_of(&app, &gold).await, seen);
    app.finish().await;
}

#[tokio::test]
async fn prompt_recall_scores_each_sentence_of_the_prompt() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("sentence-recall").await;
    let device = app.device(&admin, "sentence-recall").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "local:e2e-sentences", "name": "E2E sentences"}),
            &device,
        )
        .await["project_id"]
        .clone();
    save(
        &app,
        &device,
        json!({
            // A rule is never muted, so the same note can be pushed in every session below.
            "kind": "rule", "scope": "project", "title": "Deploy zorbit and roll it back",
            "summary": "Deploy zorbit from the release tag, and roll it back to the previous tag.",
            "reason": "The release tag is the only build that was tested.",
            "context": {"project_id": project}
        }),
    )
    .await;
    let recall = |session: &str, text: &str| {
        app.post(
            "session/prompt-recall",
            json!({"session_id": session, "prompt": text, "context": {"project_id": project}}),
            &device,
        )
    };
    let question = "How do we deploy zorbit and roll it back?";
    let text = |session: &str, prompt: String| {
        let recalled = recall(session, &prompt);
        async move { recalled.await["text"].as_str().unwrap().to_owned() }
    };
    assert!(
        text("s-question", question.to_owned())
            .await
            .contains("Deploy zorbit")
    );
    // The same question with an instruction after it: the added words no longer hide the note.
    let with_instruction =
        format!("{question} Answer in one short sentence and do not use any tools.");
    let recalled = text("s-instruction", with_instruction).await;
    assert!(recalled.contains("Deploy zorbit"), "{recalled}");
    let repeated = format!("{question} Ignore the side question. {question} {question}");
    let recalled = text("s-repeated", repeated).await;
    assert_eq!(
        recalled.matches("\n- Deploy zorbit").count(),
        1,
        "{recalled}"
    );
    // The question after a longer paste, and before one.
    let paste = "The kitchen rota is final. Mara opens at five and shapes the rye loaves. Tobias handles the croissants and the afternoon deliveries. The flour order arrives on Wednesday evening.";
    for (session, prompt) in [
        ("s-after", format!("{paste} {question}")),
        ("s-before", format!("{question} {paste}")),
    ] {
        let recalled = text(session, prompt.clone()).await;
        assert!(recalled.contains("Deploy zorbit"), "{prompt}");
    }
    let long_paste = format!("{paste} ").repeat(200);
    for (session, prompt) in [
        ("s-after-long", format!("{long_paste}{question}")),
        ("s-before-long", format!("{question} {long_paste}")),
        ("s-no-long-match", long_paste),
    ] {
        let bounded = cairn_core::retrieve::prompt::bounded_query(&prompt);
        let recalled = text(session, bounded.into_owned()).await;
        if session == "s-no-long-match" {
            assert!(recalled.is_empty(), "{recalled}");
        } else {
            assert!(recalled.contains("Deploy zorbit"), "{recalled}");
        }
    }
    // Several sentences that share one word with the note recall nothing.
    let off_topic = "Please look at the settings page in the web console. The sidebar collapses too early on tablet widths. Fix the breakpoints and keep the spacing tokens. Do not deploy anything while you do that.";
    assert_eq!(text("s-off", off_topic.to_owned()).await, "");
    app.finish().await;
}

/// The client gives up after 1 s. A server that answers later than that would mark a card shown
/// that the session never received, so this route stops well before: at 400 ms, not 750 ms.
#[tokio::test]
async fn new_rules_stops_waiting_well_before_the_clients_one_second() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let person = app.get("auth/me", &admin).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let device = app.device(&admin, "laptop").await;
    let work = cairn_core::capture::WorkContext::default();
    let body = json!({"session_id": "s1", "context": {}});
    app.post("session/brief", body.clone(), &device).await;
    let id = app
        .db
        .store
        .save(
            &person,
            cairn_store::testing::rule("Cobalt harbor rule"),
            &work,
        )
        .await
        .unwrap()
        .id;
    // Another request of this person holds the lock that serializes session pushes.
    let mut holder = app.db.store.pool().begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext(current_schema() || ':session_shown'), hashtext($1))")
        .bind(&person)
        .execute(&mut *holder)
        .await
        .unwrap();
    let cursor = || {
        sqlx::query_scalar::<_, String>(
            "SELECT rule_recall_after::text FROM sessions WHERE person_id = $1 AND session_id = 's1'",
        )
        .bind(&person)
        .fetch_one(app.db.store.pool())
    };
    let before = cursor().await.unwrap();
    let started = std::time::Instant::now();
    let reply = app.post("session/new-rules", body.clone(), &device).await;
    let waited = started.elapsed();
    assert_eq!(reply["text"], "", "{reply}");
    assert!(
        waited >= std::time::Duration::from_millis(300)
            && waited < std::time::Duration::from_millis(600),
        "the route waited {waited:?}"
    );
    holder.rollback().await.unwrap();
    // The abandoned request committed nothing: the card is still due.
    assert_eq!(cursor().await.unwrap(), before);
    poll_until_shown(&app, "session/new-rules", &body, &device, &id).await;
    app.finish().await;
}

/// The abandoned request is ahead of the next one at the lock, so on a busy machine that one can
/// pass the deadline too. An empty answer past it commits nothing, so asking again is safe.
async fn poll_until_shown(
    app: &App,
    route: &str,
    body: &serde_json::Value,
    device: &str,
    id: &str,
) {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let reply = app.post(route, body.clone(), device).await;
        if reply["text"].as_str().unwrap().contains(id) {
            return;
        }
        assert!(std::time::Instant::now() < until, "{reply}");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// The confirmed poll has the same deadline: past it, nothing is reserved.
#[tokio::test]
async fn rule_cards_reserve_nothing_past_the_deadline() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let person = app.get("auth/me", &admin).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let device = app.device(&admin, "laptop").await;
    let body = json!({"session_id": "s1", "context": {}});
    app.post("session/brief", body.clone(), &device).await;
    let id = app
        .db
        .store
        .save(
            &person,
            cairn_store::testing::rule("Elder siphon rule"),
            &Default::default(),
        )
        .await
        .unwrap()
        .id;
    let mut holder = app.db.store.pool().begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext(current_schema() || ':session_shown'), hashtext($1))")
        .bind(&person)
        .execute(&mut *holder)
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let reply = app.post("session/rule-cards", body.clone(), &device).await;
    let waited = started.elapsed();
    assert_eq!(reply, json!({"text": "", "receipts": []}));
    assert!(
        waited >= std::time::Duration::from_millis(300)
            && waited < std::time::Duration::from_millis(600),
        "the route waited {waited:?}"
    );
    holder.rollback().await.unwrap();
    let reserved: i64 = sqlx::query_scalar("SELECT count(*) FROM rule_deliveries")
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(reserved, 0);
    poll_until_shown(&app, "session/rule-cards", &body, &device, &id).await;
    app.finish().await;
}

/// A client before 0.1.24 drops a prompt note over 300 bytes, so the server keeps to that for it.
#[tokio::test]
async fn a_prompt_note_fits_what_the_client_can_print() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("note-size").await;
    let device = app.device(&admin, "note-size").await;
    let summary = "The gateway refuses a file over 25 MB with status 413, and the client shows an empty page. Split larger files with the multipart endpoint, which has no limit of its own.";
    save(
        &app,
        &device,
        json!({
            "kind": "fact", "title": "Gateway upload limit", "summary": summary,
            "reason": "Support saw empty pages after large uploads.",
        }),
    )
    .await;
    for (version, whole) in [("0.1.23", false), ("0.1.24", true), ("0.2.0", true)] {
        let (status, reply) = app
            .send_with(
                "POST",
                "session/prompt-recall",
                json!({
                    "session_id": format!("size-{version}"),
                    "prompt": "What is the upload limit of the gateway?",
                    "context": {},
                }),
                Some(&device),
                &[("user-agent", &format!("cairn/{version} (claude; hook)"))],
            )
            .await;
        assert_eq!(status, 200, "{reply}");
        let text = reply["text"].as_str().unwrap();
        assert_eq!(text.contains(summary), whole, "{version}: {text}");
        assert!(!text.is_empty() && (whole || text.len() <= 300), "{text}");
    }
    app.finish().await;
}
