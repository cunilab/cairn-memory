//! Batch B hook journeys: an outage of observe and the brief together, a truncated
//! session file, and thirty projects that share one name.

use super::common::{Agent, PASSWORD, checkout, device_token, web};
use super::require_db;
use super::{Live, hook_at, injected, join_checkout, project_id, unsent_ids};
use cairn_client::{Client, Config};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

/// D12-OFF-6. Observe and the first brief fail together. The fallback shows once,
/// the queued event replays, and the session brief shows once after reconnect.
#[test]
fn d12_off_6_outage_replays_the_brief_once() {
    require_db();
    let Some(live) = Live::start_gated(true) else {
        return;
    };
    let session = web(&live.url, "none");
    let boot = session
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": "off6@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let token = device_token(&web(&live.url, boot["token"].as_str().unwrap()), "laptop");
    let home = Agent::setup("d12-off-6", &live.url, &token);
    let repo = checkout("d12-off-6-repo");
    let init = super::command(&home.home)
        .current_dir(&repo)
        .args(["init", "E2E Journey"])
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    live.open.store(true, Ordering::SeqCst);
    let edited = hook_at(
        &home.home,
        &repo,
        "claude",
        "PostToolUse",
        "d12-off-6-day1",
        json!({
            "tool_name": "Edit",
            "tool_input": {"file_path": "src/lease.rs", "old_string": "a", "new_string": "b"},
            "tool_response": {"success": true},
            "tool_use_id": "edit-1"
        }),
    );
    assert!(edited.status.success());
    let ended = hook_at(
        &home.home,
        &repo,
        "claude",
        "SessionEnd",
        "d12-off-6-day1",
        json!({}),
    );
    assert!(ended.status.success());
    let person: String = live.handle.block_on(async {
        sqlx::query_scalar("SELECT person_id FROM accounts LIMIT 1")
            .fetch_one(live.store.pool())
            .await
            .unwrap()
    });
    let report = live.handle.block_on(async {
        live.store
            .distill_session(&person, "d12-off-6-day1")
            .await
            .unwrap()
    });
    assert!(
        report.handoff,
        "day 1 wrote notes={} kept={}",
        report.notes, report.handoff_kept
    );
    let title: String = live.handle.block_on(async {
        sqlx::query_scalar("SELECT title FROM memories WHERE kind = 'handoff' LIMIT 1")
            .fetch_one(live.store.pool())
            .await
            .unwrap()
    });
    let rule = "Renew the journey lease";
    Client::new(Config::new(&live.url, &token).unwrap())
        .post(
            "/cairn-memory/remember",
            &json!({
                "kind": "rule",
                "scope": "project",
                "title": rule,
                "summary": "Renew it before it ends.",
                "reason": "The brief after the outage has to carry something.",
                "context": {"project_id": project_id(&repo)}
            }),
        )
        .unwrap();
    live.open.store(false, Ordering::SeqCst);
    let failed = hook_at(
        &home.home,
        &repo,
        "claude",
        "UserPromptSubmit",
        "d12-off-6-day2",
        json!({"prompt": "Explain the quartz latch"}),
    );
    let failed_text = injected(&failed);
    let fallback = cairn_core::instructions::DEFAULT_SESSION_INSTRUCTION;
    assert!(failed_text.contains(fallback), "{failed_text}");
    assert!(!failed_text.contains(rule), "{failed_text}");
    assert_eq!(failed_text.matches(fallback).count(), 1, "{failed_text}");
    assert!(
        !unsent_ids(&home.home, &live).is_empty(),
        "the observe was not queued"
    );
    live.open.store(true, Ordering::SeqCst);
    // The outage held the session behind a wall-clock backoff; a test does not sleep through it.
    super::common::expire_backoff(&home.home, "d12-off-6-day2");
    let _ = std::fs::remove_file(home.home.join("cairn/server-down.json"));
    // The hook's brief request stops at 2s and, once the fallback was shown,
    // injects nothing. Parallel load missed a memory that was already stored.
    // The brief text is what that request injects.
    let (repository, branch, worktree, project_id): (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = live.handle.block_on(async {
        sqlx::query_as(
            "SELECT repo, repo_branch, repo_worktree, project_id
               FROM memories WHERE kind = 'handoff' LIMIT 1",
        )
        .fetch_one(live.store.pool())
        .await
        .unwrap()
    });
    let context = cairn_core::capture::WorkContext {
        repository,
        branch,
        worktree,
        project_id,
        ..cairn_core::capture::WorkContext::default()
    };
    let brief_of = |context: cairn_core::capture::WorkContext| {
        let person = person.clone();
        live.handle.block_on(async {
            live.store
                .brief(
                    &person,
                    &context,
                    Some("d12-off-6-day2"),
                    cairn_core::retrieve::brief::BriefBudget::Extended,
                )
                .await
                .unwrap()
                .text
        })
    };
    let brief_text = brief_of(context.clone());
    assert_eq!(brief_text.matches(rule).count(), 1, "{brief_text}");
    // A handoff is found by search, not listed.
    assert!(!brief_text.contains(&title), "{brief_text}");
    let again = brief_of(context);
    assert!(!again.contains(rule), "{again}");
    let recovered = hook_at(
        &home.home,
        &repo,
        "claude",
        "UserPromptSubmit",
        "d12-off-6-day2",
        json!({"prompt": "Explain the quartz latch"}),
    );
    let recovered_text = injected(&recovered);
    assert!(!recovered_text.contains(fallback), "{recovered_text}");
    let later = hook_at(
        &home.home,
        &repo,
        "claude",
        "UserPromptSubmit",
        "d12-off-6-day2",
        json!({"prompt": "Explain the quartz latch again"}),
    );
    let later_text = injected(&later);
    assert!(!later_text.contains(rule), "{later_text}");
    assert!(!later_text.contains(fallback), "{later_text}");
    // The repeated prompt is not sent again. The next different prompt replays the queue.
    assert!(
        unsent_ids(&home.home, &live).is_empty(),
        "still queued: {:?}",
        unsent_ids(&home.home, &live)
    );
}

/// D12-OFF-7. A truncated session file starts empty. The hook still exits 0.
/// Whether the earlier card is injected again is printed.
#[test]
fn d12_off_7_truncated_state_starts_empty() {
    require_db();
    let Some(server) = super::common::Server::start() else {
        return;
    };
    let boot = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": "off7@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let token = device_token(&web(&server.url, boot["token"].as_str().unwrap()), "laptop");
    let home = Agent::setup("d12-off-7", &server.url, &token);
    let repo = checkout("d12-off-7-repo");
    let client = Client::new(Config::new(&server.url, &token).unwrap());
    let title = "Quartz card may repeat";
    client
        .post(
            "/cairn-memory/remember",
            &json!({
                "kind": "rule",
                "scope": "personal",
                "title": title,
                "summary": "This rule is the card the truncated state might show again.",
                "reason": "The journey needs a card that prompt recall can repeat."
            }),
        )
        .unwrap();
    let first = hook_at(
        &home.home,
        &repo,
        "claude",
        "UserPromptSubmit",
        "d12-off-7",
        json!({"prompt": "Please show the quartz card now"}),
    );
    let first_text = injected(&first);
    let state_dir = home.home.join("cairn/hook-state");
    let state_file = std::fs::read_dir(&state_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .expect("a session state file");
    let before = std::fs::read_to_string(&state_file).unwrap();
    assert!(serde_json::from_str::<Value>(&before).is_ok(), "{before}");
    std::fs::write(&state_file, b"{").unwrap();
    assert!(serde_json::from_str::<Value>(&std::fs::read_to_string(&state_file).unwrap()).is_err());
    let second = hook_at(
        &home.home,
        &repo,
        "claude",
        "UserPromptSubmit",
        "d12-off-7",
        json!({"prompt": "Please show the quartz card now"}),
    );
    assert!(second.status.success());
    let after = std::fs::read_to_string(&state_file).unwrap();
    assert!(serde_json::from_str::<Value>(&after).is_ok(), "{after}");
    let second_text = injected(&second);
    println!(
        "D12-OFF-7 card_repeated={} first_had_title={} second_had_title={}",
        second_text.contains(title),
        first_text.contains(title),
        second_text.contains(title)
    );
}

/// D15-TEAM-5. Thirty projects share a name. Name recall only offers joined ones.
/// The tie winner is observed, not asserted. An explicit project id is that project.
#[test]
fn d15_team_5_shared_name_keeps_unjoined_projects_out() {
    require_db();
    let Some(server) = super::common::Server::start() else {
        return;
    };
    let admin_boot = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": "team5-admin@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let admin_web = web(&server.url, admin_boot["token"].as_str().unwrap());
    admin_web
        .post(
            "/cairn-memory/auth/register",
            &json!({"email": "team5-member@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let member_login = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/login",
            &json!({"email": "team5-member@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let owner = Client::new(Config::new(&server.url, &device_token(&admin_web, "owner")).unwrap());
    let member_token = device_token(
        &web(&server.url, member_login["token"].as_str().unwrap()),
        "member",
    );
    let member = Client::new(Config::new(&server.url, &member_token).unwrap());
    let mut joined = Vec::new();
    for index in 0..30 {
        let about = format!("tie-about-{index:02}");
        let created = owner
            .post(
                "/cairn-memory/projects/init",
                &json!({
                    "repository": format!("local:e2e-journey-{index:02}"),
                    "name": "E2E Journey",
                    "about": about
                }),
            )
            .unwrap();
        let id = created["project_id"].as_str().unwrap().to_owned();
        if index < 8 {
            member
                .post(
                    "/cairn-memory/projects/init",
                    &json!({"project_id": id, "repository": format!("local:e2e-journey-{index:02}")}),
                )
                .unwrap();
            joined.push((id, about));
        }
    }
    let outsider_boot = admin_web
        .post(
            "/cairn-memory/auth/register",
            &json!({"email": "team5-out@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let _ = outsider_boot;
    let outsider_login = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/login",
            &json!({"email": "team5-out@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let outsider = Client::new(
        Config::new(
            &server.url,
            &device_token(
                &web(&server.url, outsider_login["token"].as_str().unwrap()),
                "out",
            ),
        )
        .unwrap(),
    );
    for index in 0..3 {
        outsider
            .post(
                "/cairn-memory/projects/init",
                &json!({
                    "repository": format!("local:outsider-{index}"),
                    "name": "E2E Journey",
                    "about": format!("outsider-about-{index}")
                }),
            )
            .unwrap();
    }
    let home = Agent::setup("d15-team-5", &server.url, &member_token);
    let explicit = &joined[3];
    let repo = join_checkout(&home.home, "d15-team-5-explicit", &explicit.0);
    let named = hook_at(
        &home.home,
        &repo,
        "claude",
        "UserPromptSubmit",
        "d15-team-5-name",
        json!({"prompt": "open E2E Journey today"}),
    );
    let text = injected(&named);
    assert!(text.contains("E2E Journey"), "{text}");
    for index in 8..30 {
        assert!(!text.contains(&format!("tie-about-{index:02}")), "{text}");
    }
    for index in 0..3 {
        assert!(!text.contains(&format!("outsider-about-{index}")), "{text}");
    }
    let winner = joined.iter().find(|(_, about)| text.contains(about));
    println!(
        "D15-TEAM-5 tie_winner={}",
        winner.map(|(_, about)| about.as_str()).unwrap_or("none")
    );
    assert!(
        winner.is_some() && winner.unwrap().0 != explicit.0,
        "{text}"
    );
    let recorded: Option<String> = server.block_on({
        let store = server.store.clone();
        async move {
            sqlx::query_scalar(
                "SELECT project_id FROM sessions WHERE session_id = 'd15-team-5-name'",
            )
            .fetch_optional(store.pool())
            .await
            .unwrap()
        }
    });
    assert_eq!(
        recorded.as_deref(),
        Some(explicit.0.as_str()),
        "{recorded:?}"
    );
}
