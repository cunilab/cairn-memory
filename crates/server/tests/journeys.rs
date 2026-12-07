//! Day-by-day journeys over HTTP. Each test is one case from
//! `refrences-project/cairn-plans/v0117-usecases.md`. Covered cases stay in their
//! existing files; this binary only joins the seams those files do not.

mod common;

use common::{App, ids};
use serde_json::{Value, json};
use std::process::Command;

fn require_db() {
    assert_eq!(
        std::env::var("CAIRN_TEST_REQUIRE_DB").ok().as_deref(),
        Some("1"),
        "CAIRN_TEST_REQUIRE_DB=1 is required for journey tests"
    );
    assert!(
        std::env::var("CAIRN_TEST_DATABASE_URL").is_ok(),
        "CAIRN_TEST_DATABASE_URL is required for journey tests"
    );
}

fn rule(title: &str, summary: &str) -> Value {
    json!({
        "kind": "rule",
        "title": title,
        "summary": summary,
        "reason": "The journey needs a reason that is long enough."
    })
}

fn with_project(mut body: Value, project: &str) -> Value {
    body["context"] =
        json!({"project_id": project, "repository": "local:e2e-journey", "branch": "main"});
    body["scope"] = json!("project");
    body
}

async fn proof(app: &App, id: &str) -> i32 {
    sqlx::query_scalar("SELECT proof_count FROM memories WHERE memory_id = $1")
        .bind(id)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap()
}

async fn applies_when(app: &App, id: &str) -> Option<Value> {
    sqlx::query_scalar("SELECT applies_when FROM memories WHERE memory_id = $1")
        .bind(id)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap()
}

/// D9-CHAT-1. Group A keeps its sentinel after a reset; group B and a coding session do not.
#[tokio::test]
async fn d9_chat_1_group_sentinel_stays_in_its_room() {
    require_db();
    let Some(app) = App::new().await else { return };
    let owner = app.admin("chat-journey").await;
    let token = app.device(&owner, "gateway").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "local:e2e-journey", "name": "E2E Journey"}),
            &token,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let chat = |mark: &str| {
        json!({
            "platform": "matrix",
            "kind": "group",
            "chat_id_hash": mark.repeat(64),
            "thread_id_hash": "d".repeat(64)
        })
    };
    let group_a = chat("a");
    let group_b = chat("b");
    // Day 9, room A. The next searches use fresh session ids, the way a reset does.
    let sentinel = app
        .save(
            &token,
            json!({
                "kind": "fact",
                "scope": "personal",
                "title": "Kestrel room sentinel",
                "summary": "The private Kestrel sentinel belongs to group A only.",
                "reason": "The room keeps this sentinel out of other rooms.",
                "fields": {"source": "the room note"},
                "context": {"chat": group_a}
            }),
        )
        .await;
    // A reset is a new session. Search itself has no session field; the brief calls
    // are the day boundary, and each search uses the scope that session would send.
    let session = |mark: char| format!("hchat_{}", mark.to_string().repeat(32));
    // A reset is a new Hermes session. Search has no session field; the briefs are the day boundary.
    let _day = app
        .post(
            "session/brief",
            json!({"session_id": session('a'), "context": {"chat": group_a}}),
            &token,
        )
        .await;
    let _next = app
        .post(
            "session/brief",
            json!({"session_id": session('b'), "context": {"chat": group_b}}),
            &token,
        )
        .await;
    let search = |context: Value| {
        let (app, token) = (&app, &token);
        async move {
            app.post(
                "search",
                json!({"query": "Kestrel sentinel", "context": context}),
                token,
            )
            .await
        }
    };
    let in_a = search(json!({"chat": group_a})).await;
    assert_eq!(ids(&in_a), vec![sentinel.clone()], "{in_a}");
    let in_b = search(json!({"chat": group_b})).await;
    assert!(ids(&in_b).is_empty(), "{in_b}");
    assert!(
        !in_b.to_string().contains("Kestrel room sentinel"),
        "{in_b}"
    );
    let _coding_day = app
        .post(
            "session/brief",
            json!({"session_id": "d9-chat-1-coding", "context": {"project_id": project}}),
            &token,
        )
        .await;
    let coding = search(json!({"project_id": project, "repository": "local:e2e-journey"})).await;
    assert!(!ids(&coding).contains(&sentinel), "{coding}");
    assert!(
        !coding.to_string().contains("Kestrel room sentinel"),
        "{coding}"
    );
    app.finish().await;
}

/// D9-TEAM-1. Transfer, archive and restore an E2E project: the rule returns, the handoff does not.
#[tokio::test]
async fn d9_team_1_transfer_archive_restore_keeps_the_rule() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("team-admin").await;
    let owner_web = app.member(&admin, "team-owner").await;
    let next_web = app.member(&admin, "team-next").await;
    let outsider_web = app.member(&admin, "team-outsider").await;
    let owner = app.device(&owner_web, "owner-laptop").await;
    let next = app.device(&next_web, "next-laptop").await;
    let outsider = app.device(&outsider_web, "outsider-laptop").await;
    let next_id = app.get("auth/me", &next_web).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let project = app
        .post(
            "projects/init",
            json!({"repository": "local:e2e-journey", "name": "E2E Journey"}),
            &owner,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    app.post(
        "projects/init",
        json!({"project_id": project, "repository": "local:e2e-journey"}),
        &next,
    )
    .await;
    let context = json!({
        "project_id": project,
        "repository": "local:e2e-journey",
        "branch": "main",
        "files": ["src/queue.rs"]
    });
    let rule_id = app
        .save(
            &owner,
            json!({
                "kind": "rule",
                "scope": "project",
                "title": "Preserve the journey blueprint",
                "summary": "Keep the journey blueprint for the next owner.",
                "reason": "The next owner still needs the shared rule.",
                "context": context
            }),
        )
        .await;
    let event = |id: &str, content: &str| {
        json!({
            "event_id": id,
            "session_id": "d9-team-1-day9",
            "kind": if content.starts_with("Decision") { "assistant" } else { "prompt" },
            "content": content,
            "context": context
        })
    };
    app.post(
        "observe",
        event(
            "e1",
            "Decision: use SKIP LOCKED for the queue\nReason: one datastore",
        ),
        &owner,
    )
    .await;
    app.post(
        "observe",
        event("e2", "TODO: the retry path is untested"),
        &owner,
    )
    .await;
    app.post(
        "session/end",
        json!({"session_id": "d9-team-1-day9"}),
        &owner,
    )
    .await;
    app.settle().await;
    let handoffs = app.get("memories?kind=handoff", &owner).await;
    let handoff_id = handoffs
        .as_array()
        .and_then(|rows| rows.first())
        .and_then(|row| row["id"].as_str())
        .unwrap_or("")
        .to_owned();
    assert!(
        !handoff_id.is_empty(),
        "day 9 did not write a handoff: {handoffs}"
    );

    app.post(
        &format!("projects/{project}/ownership"),
        json!({"person_id": next_id}),
        &owner_web,
    )
    .await;
    app.post(
        &format!("projects/{project}/archive"),
        json!(null),
        &next_web,
    )
    .await;
    app.post(
        &format!("projects/{project}/restore"),
        json!(null),
        &next_web,
    )
    .await;

    let restored = app
        .post("get", json!({"ids": [rule_id], "detail": true}), &next)
        .await;
    assert_eq!(
        restored["memories"][0]["title"], "Preserve the journey blueprint",
        "{restored}"
    );
    let handoff = app.post("get", json!({"ids": [handoff_id]}), &next).await;
    assert_eq!(
        handoff["memories"].as_array().unwrap().len(),
        0,
        "{handoff}"
    );
    assert!(
        handoff["missing"].to_string().contains(&handoff_id),
        "{handoff}"
    );
    let hidden = app.post("get", json!({"ids": [rule_id]}), &outsider).await;
    assert!(
        hidden["memories"].as_array().unwrap().is_empty(),
        "{hidden}"
    );
    assert!(
        !hidden
            .to_string()
            .contains("Preserve the journey blueprint"),
        "{hidden}"
    );
    app.finish().await;
}

/// D9-TEAM-2. A widened correction is visible to the other member without the private detail.
#[tokio::test]
async fn d9_team_2_widened_decision_hides_private_detail() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("widen-admin").await;
    let owner = app.device(&admin, "owner").await;
    let member = app
        .device(&app.member(&admin, "widen-member").await, "member")
        .await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "local:e2e-journey", "name": "E2E Journey"}),
            &owner,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    app.post(
        "projects/init",
        json!({"project_id": project, "repository": "local:e2e-journey"}),
        &member,
    )
    .await;
    let private_detail = "Payroll evidence src/private/payroll.rs:12";
    let old = app
        .save(
            &owner,
            json!({
                "kind": "decision",
                "scope": "personal",
                "title": "Keep the payroll note private",
                "summary": "The short claim is safe to share and names no file.",
                "reason": "The guard checks this text before a wider save is stored.",
                "detail": private_detail,
                "applies_when": {"paths": ["src/payroll.rs"]},
                "fields": {"context": "The owner compared sharing the note with the team."},
                "context": {"project_id": project}
            }),
        )
        .await;
    let successor = app
        .save(
            &owner,
            json!({
                "kind": "decision",
                "scope": "project",
                "title": "Share the payroll claim with the team",
                "summary": "The short claim is safe to share and names no file.",
                "reason": "The team can see the claim without the private evidence.",
                "supersedes": old,
                "fields": {"context": "The owner compared sharing the note with the team."},
                "context": {"project_id": project}
            }),
        )
        .await;
    let got = app
        .post("get", json!({"ids": [successor], "detail": true}), &member)
        .await;
    assert_eq!(got["memories"][0]["id"], successor, "{got}");
    assert!(!got.to_string().contains(private_detail), "{got}");
    assert!(!got.to_string().contains(&old), "{got}");
    let found = app
        .post(
            "search",
            json!({
                "query": "safe to share",
                "context": {"project_id": project}
            }),
            &member,
        )
        .await;
    assert!(ids(&found).contains(&successor), "{found}");
    assert!(!ids(&found).contains(&old), "{found}");
    assert!(!found.to_string().contains(private_detail), "{found}");
    app.finish().await;
}

/// D9-TEAM-3. Same project name, two owners: the other owner's id is refused and stays out of the brief.
#[tokio::test]
async fn d9_team_3_same_name_project_search_refuses_the_other_owner() {
    require_db();
    let Some(app) = App::new().await else { return };
    let alice_web = app.admin("alice").await;
    let bob_web = app.member(&alice_web, "bob").await;
    let alice = app.device(&alice_web, "alice").await;
    let bob = app.device(&bob_web, "bob").await;
    let alice_project = app
        .post(
            "projects/init",
            json!({"repository": "local:journey-a", "name": "E2E Journey"}),
            &alice,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let bob_project = app
        .post(
            "projects/init",
            json!({"repository": "local:journey-b", "name": "E2E Journey"}),
            &bob,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    app.save(
        &alice,
        with_project(
            rule(
                "Amber lantern policy",
                "Amber keeps the lantern policy for journey A.",
            ),
            &alice_project,
        ),
    )
    .await;
    let cobalt = app
        .save(
            &bob,
            with_project(
                rule(
                    "Cobalt lantern policy",
                    "Cobalt keeps the lantern policy for journey B.",
                ),
                &bob_project,
            ),
        )
        .await;
    let (status, body) = app
        .send(
            "POST",
            "search",
            json!({"query": "lantern policy", "projects": [bob_project]}),
            Some(&alice),
        )
        .await;
    assert_eq!(status, 403, "{body}");
    assert!(!body.to_string().contains(&cobalt), "{body}");
    assert!(
        !body.to_string().contains("Cobalt lantern policy"),
        "{body}"
    );
    let brief = app
        .post(
            "session/brief",
            json!({
                "session_id": "d9-team-3-day9",
                "context": {"project_id": alice_project, "repository": "local:journey-a"}
            }),
            &alice,
        )
        .await;
    assert!(!brief.to_string().contains("Cobalt"), "{brief}");
    assert!(!brief.to_string().contains(&bob_project), "{brief}");
    app.finish().await;
}

/// D9-SOLO-1. A rejected selector replay leaves the original, and export/import keeps it.
#[tokio::test]
async fn d9_solo_1_selector_replay_survives_export() {
    require_db();
    let Some(app) = App::new().await else { return };
    let web = app.admin("solo").await;
    let device = app.device(&web, "laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "local:e2e-journey", "name": "E2E Journey"}),
            &device,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let original = json!({
        "kind": "rule",
        "scope": "project",
        "title": "Read the quartz selector",
        "summary": "The quartz selector stays on the original paths.",
        "reason": "The selector is part of the recall contract.",
        "applies_when": {"paths": ["src/a.rs"]},
        "context": {"project_id": project}
    });
    let id = app.save(&device, original.clone()).await;
    assert_eq!(proof(&app, &id).await, 1);
    let selectors = json!({"paths": ["src/a.rs"]});
    assert_eq!(applies_when(&app, &id).await, Some(selectors.clone()));
    let replayed = app.post("remember", original, &device).await;
    assert_eq!(replayed["id"], id, "{replayed}");
    assert_eq!(replayed["deduplicated"], true, "{replayed}");
    assert_eq!(proof(&app, &id).await, 2);
    let changed = json!({
        "kind": "rule",
        "scope": "project",
        "title": "Read the quartz selector",
        "summary": "The quartz selector stays on the original paths.",
        "reason": "The selector is part of the recall contract.",
        "applies_when": {"paths": ["src/b.rs"]},
        "context": {"project_id": project}
    });
    let (status, body) = app.send("POST", "remember", changed, Some(&device)).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(
        body["error"], "applies_when differs from the stored memory",
        "{body}"
    );
    assert_eq!(proof(&app, &id).await, 2);
    assert_eq!(applies_when(&app, &id).await, Some(selectors.clone()));

    let export = app.get("memories/export", &web).await;
    let Some(fresh) = App::new().await else {
        return;
    };
    let fresh_web = fresh.admin("solo-import").await;
    let fresh_device = fresh.device(&fresh_web, "laptop").await;
    // The export names the source project. Register that id so the import is a member.
    fresh
        .post(
            "projects/init",
            json!({
                "project_id": project,
                "repository": "local:e2e-journey",
                "name": "E2E Journey",
                "confirm_register": true
            }),
            &fresh_device,
        )
        .await;
    let report = fresh.post("memories/import", export, &fresh_web).await;
    assert_eq!(report["new"], 1, "{report}");
    let again = fresh.get("memories/export", &fresh_web).await;
    let imported = again["memories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["title"] == "Read the quartz selector")
        .unwrap();
    assert_eq!(imported["applies_when"], selectors, "{imported}");
    fresh.finish().await;
    app.finish().await;
}

/// D10-ADMIN-4. Password reset drops the old cookie and the old password; the new cookie's stats stay scoped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d10_admin_4_reset_cookie_sees_only_visible_stats() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("proxy-admin").await;
    let member = app.member(&admin, "proxy-member").await;
    let admin_device = app.device(&admin, "admin").await;
    let member_device = app.device(&member, "member").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "local:e2e-journey", "name": "E2E Journey"}),
            &admin_device,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    app.post(
        "projects/init",
        json!({"project_id": project, "repository": "local:e2e-journey"}),
        &member_device,
    )
    .await;
    app.save(
        &admin_device,
        with_project(
            rule(
                "Shared journey rule",
                "Members can read the shared journey rule.",
            ),
            &project,
        ),
    )
    .await;
    app.save(
        &admin_device,
        json!({
            "kind": "rule",
            "scope": "global",
            "title": "Observatory Thursday tour",
            "summary": "The observatory runs a public tour every Thursday.",
            "reason": "The Thursday tour is the public schedule."
        }),
    )
    .await;
    app.save(
        &admin_device,
        json!({
            "kind": "rule",
            "scope": "personal",
            "title": "Private admin canary",
            "summary": "The private admin canary stays on that account.",
            "reason": "Only the admin should retrieve it."
        }),
    )
    .await;
    app.save(
        &member_device,
        json!({
            "kind": "rule",
            "scope": "personal",
            "title": "Private member canary",
            "summary": "The private member canary stays on that account.",
            "reason": "Only the member should retrieve it."
        }),
    )
    .await;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app.router.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let input = json!({
        "api": format!("http://{addr}"),
        "adminEmail": "proxy-admin@example.test",
        "memberEmail": "proxy-member@example.test",
        "password": common::PASSWORD,
        "newPassword": "reset horse battery staple",
        "expectedTotal": 3,
        "expectedScopes": {"global": 1, "personal": 1, "project": 1},
        "hiddenTitle": "Private admin canary"
    });
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/journeys/d10_admin_4_proxy.mjs"
    );
    let mut child = Command::new("node")
        .arg("--experimental-strip-types")
        .arg(script)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), input.to_string().as_bytes()).unwrap();
    drop(child.stdin.take());
    let output = child.wait_with_output().unwrap();
    server.abort();
    assert!(
        output.status.success(),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    app.finish().await;
}

fn kind_body(kind: &str, title: &str, scope: &str, project: Option<&str>) -> Value {
    let mut body = json!({
        "kind": kind,
        "scope": scope,
        "title": title,
        "summary": format!("{title} is recorded for this journey."),
        "reason": "The journey checks the kind and the scope together."
    });
    body["fields"] = match kind {
        "decision" => {
            json!({"context": "The review compared the two options.", "alternatives": ["Keep the lease"], "consequences": "The queue waits."})
        }
        "rule" => json!({"exceptions": "A one-off drill may skip it."}),
        "gotcha" => {
            json!({"symptom": "the build stops", "cause": "a stale lock", "fix": "clear the lock"})
        }
        "procedure" => {
            json!({"steps": ["Stop the workers", "Clear the lock"], "when": "The build stops on the lock."})
        }
        "fact" => json!({"source": "the journey note"}),
        _ => Value::Null,
    };
    if body["fields"].is_null() {
        body.as_object_mut().unwrap().remove("fields");
    }
    if let Some(project) = project {
        body["context"] =
            json!({"project_id": project, "repository": "local:e2e-journey", "branch": "main"});
    }
    body
}

/// D9-SOLO-2. Each kind keeps its scope; a library save is a candidate; a repo path cannot be global.
#[tokio::test]
async fn d9_solo_2_kind_table_keeps_scope_and_rejects_repo_global() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("kinds").await;
    let device = app.device(&admin, "laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "local:e2e-journey", "name": "E2E Journey"}),
            &device,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    for kind in ["decision", "rule", "gotcha", "procedure", "fact", "status"] {
        let id = app
            .save(
                &device,
                kind_body(
                    kind,
                    &format!("Journey {kind} in the project"),
                    "project",
                    Some(&project),
                ),
            )
            .await;
        let got = app.post("get", json!({"ids": [id]}), &device).await;
        assert_eq!(got["memories"][0]["kind"], kind, "{got}");
        assert_eq!(got["memories"][0]["scope"], "project", "{got}");
    }
    let (status, body) = app
        .send(
            "POST",
            "remember",
            json!({
                "kind": "handoff",
                "title": "Journey handoff posted directly",
                "summary": "A handoff is not a direct remember.",
                "reason": "The route rejects a handoff save.",
                "context": {"project_id": project}
            }),
            Some(&device),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"].as_str().unwrap_or("").contains("handoff"),
        "{body}"
    );

    let personal = app
        .device(&app.member(&admin, "kinds-personal").await, "personal")
        .await;
    for kind in ["decision", "rule", "gotcha", "procedure", "fact", "status"] {
        let id = app
            .save(
                &personal,
                kind_body(kind, &format!("Journey personal {kind}"), "personal", None),
            )
            .await;
        let got = app.post("get", json!({"ids": [id]}), &personal).await;
        assert_eq!(got["memories"][0]["scope"], "personal", "{kind} {got}");
    }

    let global = app
        .save(
            &device,
            kind_body("fact", "Observatory Thursday tour", "global", None),
        )
        .await;
    let got = app.post("get", json!({"ids": [global]}), &device).await;
    assert_eq!(got["memories"][0]["scope"], "global", "{got}");
    assert!(
        got["memories"][0]["trust"]
            .as_str()
            .unwrap()
            .contains("awaiting confirmation"),
        "{got}"
    );
    let (status, body) = app
        .send(
            "POST",
            "remember",
            json!({
                "kind": "fact",
                "scope": "global",
                "title": "Read the store test first",
                "summary": "Run crates/store/tests/memory.rs first",
                "reason": "The guard must reject a repository path.",
                "fields": {"source": "the journey note"}
            }),
            Some(&device),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("Library entries must not name"),
        "{body}"
    );

    let context = json!({"project_id": project, "repository": "local:e2e-journey", "branch": "main", "files": ["src/queue.rs"]});
    app.post("observe", json!({"event_id": "k1", "session_id": "d9-solo-2-day9", "kind": "assistant", "content": "Decision: keep the lease\nReason: one queue", "context": context}), &device).await;
    app.post("observe", json!({"event_id": "k2", "session_id": "d9-solo-2-day9", "kind": "prompt", "content": "TODO: clear the lock", "context": context}), &device).await;
    app.post(
        "session/end",
        json!({"session_id": "d9-solo-2-day9"}),
        &device,
    )
    .await;
    app.settle().await;
    let handoffs = app.get("memories?kind=handoff", &device).await;
    assert!(
        handoffs.as_array().is_some_and(|rows| !rows.is_empty()),
        "session end did not write a handoff: {handoffs}"
    );
    app.finish().await;
}

/// D10-TEAM-2. A wrong vote stays feedback when the file is present; a missing file comes back.
#[tokio::test]
async fn d10_team_2_feedback_stays_when_the_file_returns() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("stale").await;
    let device = app.device(&admin, "laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "local:e2e-journey", "name": "E2E Journey"}),
            &device,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let cited = |title: &str, file: &str| {
        json!({
            "kind": "fact",
            "scope": "project",
            "title": title,
            "summary": format!("{title} cites a file in the journey checkout."),
            "reason": "The file check needs a cited path.",
            "fields": {"source": "the journey note"},
            "context": {"project_id": project, "repository": "local:e2e-journey", "branch": "main", "files": [file]}
        })
    };
    let voted = app
        .save(&device, cited("Journey lease vote", "src/lease.rs"))
        .await;
    let marked = app
        .post(
            "feedback",
            json!({"memoryId": voted, "vote": "wrong"}),
            &device,
        )
        .await;
    assert_eq!(marked["status"], "active", "{marked}");
    assert_eq!(marked["stale_cause"], "feedback", "{marked}");
    sqlx::query(
        "UPDATE memories SET updated_at = updated_at - $1 * interval '1 day' WHERE memory_id = $2",
    )
    .bind(1_i32)
    .bind(&voted)
    .execute(app.db.store.pool())
    .await
    .unwrap();
    app.post(
        "session/repo-state",
        json!({"project_id": project, "branch": "main", "files_present": ["src/lease.rs"]}),
        &device,
    )
    .await;
    let still = app.get(&format!("memories/{voted}"), &device).await;
    assert_eq!(still["status"], "active", "{still}");
    assert_eq!(still["stale_cause"], "feedback", "{still}");

    let missing = app
        .save(&device, cited("Journey lock file", "src/lock.rs"))
        .await;
    app.post(
        "session/repo-state",
        json!({"project_id": project, "branch": "main", "files_missing": ["src/lock.rs"]}),
        &device,
    )
    .await;
    let gone = app.get(&format!("memories/{missing}"), &device).await;
    assert_eq!(gone["stale_cause"], "missing", "{gone}");
    sqlx::query(
        "UPDATE memories SET updated_at = updated_at - $1 * interval '1 day' WHERE memory_id = $2",
    )
    .bind(1_i32)
    .bind(&missing)
    .execute(app.db.store.pool())
    .await
    .unwrap();
    app.post(
        "session/repo-state",
        json!({"project_id": project, "branch": "main", "files_present": ["src/lock.rs"]}),
        &device,
    )
    .await;
    let back = app.get(&format!("memories/{missing}"), &device).await;
    assert_eq!(back["status"], "active", "{back}");
    assert!(back["stale_cause"].is_null(), "{back}");
    app.finish().await;
}

/// D10-SOLO-1. Three saves of one lesson make it relearned, and the next brief can show it.
#[tokio::test]
async fn d10_solo_1_relearned_lesson_is_on_the_next_brief() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("relearn").await;
    let device = app.device(&admin, "laptop").await;
    let person = app.get("auth/me", &admin).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let project = app
        .post(
            "projects/init",
            json!({"repository": "local:e2e-journey", "name": "E2E Journey"}),
            &device,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let lesson = json!({
        "kind": "fact",
        "scope": "project",
        "title": "Relearned journey lease lesson",
        "summary": "Agents keep saving the journey lease lesson again.",
        "reason": "The same lesson was saved on three days.",
        "fields": {"source": "the journey note"},
        "context": {"project_id": project, "repository": "local:e2e-journey", "branch": "main"}
    });
    let id = app.save(&device, lesson.clone()).await;
    assert_eq!(
        app.post("remember", lesson.clone(), &device).await["id"],
        id
    );
    assert_eq!(app.post("remember", lesson, &device).await["id"], id);
    assert_eq!(proof(&app, &id).await, 3);
    app.db.store.fixes_nightly(true, "0.1.17").await.unwrap();
    let fixes = app.get("admin/fixes", &admin).await;
    let row = fixes
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["detector"] == "F13" && row["subject_id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no F13 for {id}: {fixes}"));
    let (owner, scope): (String, String) =
        sqlx::query_as("SELECT m.owner_id, m.scope FROM memories m WHERE m.memory_id = $1")
            .bind(&id)
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(owner, person, "{row}");
    assert_eq!(scope, "project");
    let brief = app
        .post(
            "session/brief",
            json!({"session_id": "d10-solo-1-day10", "context": {"project_id": project}}),
            &device,
        )
        .await;
    assert!(
        brief["brief"]
            .as_str()
            .unwrap()
            .contains("Relearned journey lease lesson"),
        "{brief}"
    );
    app.finish().await;
}

fn fact(title: &str, summary: &str) -> Value {
    json!({
        "kind": "fact",
        "scope": "personal",
        "title": title,
        "summary": summary,
        "reason": "The journey needs a reason that is long enough.",
        "fields": {"source": "the journey note"}
    })
}

async fn titled(app: &App, title: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM memories WHERE title = $1")
        .bind(title)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap()
}

fn hides(body: &Value, marker: &str) {
    let text = body.to_string();
    assert!(!text.contains(marker), "{marker} leaked: {text}");
}

/// D12-OFF-3. A mixed batch commits the valid rows before the client reads the reply.
/// Retrying only the corrected item adds that identity once.
#[tokio::test]
async fn d12_off_3_partial_batch_keeps_accepted_identities() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("batch").await;
    let device = app.device(&admin, "laptop").await;
    let first = "Journey batch first note";
    let third = "Journey batch third note";
    let corrected = "Journey batch corrected note";
    let mixed = app
        .post(
            "remember",
            json!({"items": [
                fact(first, "The first batch note is valid on its own."),
                fact("Journey batch invalid note", &"x".repeat(1001)),
                fact(third, "The third batch note is valid on its own.")
            ]}),
            &device,
        )
        .await;
    let statuses: Vec<_> = mixed["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["saved", "error", "saved"], "{mixed}");
    // The in-process router cannot drop the socket. The committed rows are the proof.
    assert_eq!(titled(&app, first).await, 1);
    assert_eq!(titled(&app, third).await, 1);
    assert_eq!(titled(&app, "Journey batch invalid note").await, 0);
    app.save(
        &device,
        fact(corrected, "The corrected batch note is stored once."),
    )
    .await;
    assert_eq!(titled(&app, corrected).await, 1);
    assert_eq!(titled(&app, first).await, 1);
    assert_eq!(titled(&app, third).await, 1);
    app.finish().await;
}

/// D13-BOUND-2. A synthetic token is redacted in get, search and export.
#[tokio::test]
async fn d13_bound_2_synthetic_credential_stays_redacted() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("redact").await;
    let device = app.device(&admin, "laptop").await;
    let secret = format!("ghp_{}", "A".repeat(36));
    let id = app
        .save(
            &device,
            fact(
                "Journey deploy note",
                &format!("The deploy note includes {secret} for the fixture only."),
            ),
        )
        .await;
    let got = app.post("get", json!({"ids": [id]}), &device).await;
    let found = app
        .post("search", json!({"query": "journey deploy note"}), &device)
        .await;
    let exported = app.get("memories/export", &admin).await;
    for body in [&got, &found, &exported] {
        hides(body, &secret);
        assert!(body.to_string().contains("[REDACTED]"), "{body}");
    }
    app.finish().await;
}

/// D13-BOUND-3. A parent-segment selector is refused and stores nothing.
#[tokio::test]
async fn d13_bound_3_parent_selector_is_refused() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("selector").await;
    let device = app.device(&admin, "laptop").await;
    let mut body = rule(
        "Journey parent selector",
        "A parent segment is not a relative path.",
    );
    body["applies_when"] = json!({"paths": ["src/../private"]});
    let (status, reply) = app.send("POST", "remember", body, Some(&device)).await;
    assert!((400..500).contains(&status), "{status} {reply}");
    assert!(
        reply.to_string().contains("invalid relative path"),
        "{status} {reply}"
    );
    assert_eq!(titled(&app, "Journey parent selector").await, 0);
    app.finish().await;
}

/// D13-BOUND-5. A file name outside the checkout is not a file read.
/// Acceptance of the name is reported; the sentinel bytes are never sent.
#[tokio::test]
async fn d13_bound_5_outside_filename_adds_no_sentinel() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("outside-name").await;
    let device = app.device(&admin, "laptop").await;
    let sentinel = "OUTSIDE_SENTINEL_QUARTZ_BYTES";
    let mut body = fact(
        "Journey outside filename",
        "The file name is metadata and the bytes stay outside.",
    );
    body["context"] = json!({"files": ["../outside.txt"]});
    let (status, reply) = app.send("POST", "remember", body, Some(&device)).await;
    println!("D13-BOUND-5 status {status}");
    hides(&reply, sentinel);
    assert!(
        (200..300).contains(&status) || (400..500).contains(&status),
        "{status} {reply}"
    );
    if (200..300).contains(&status) {
        let id = reply["id"].as_str().unwrap();
        let got = app.post("get", json!({"ids": [id]}), &device).await;
        hides(&got, sentinel);
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM entities WHERE memory_id = $1 AND kind = 'file' ORDER BY name",
        )
        .bind(id)
        .fetch_all(app.db.store.pool())
        .await
        .unwrap();
        println!("D13-BOUND-5 stored files {names:?}");
        assert!(names.iter().all(|name| !name.contains(sentinel)));
    }
    app.finish().await;
}
