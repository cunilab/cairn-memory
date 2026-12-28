//! A developer session and a later Orca worker in the same checkout.

use super::common::{Agent, PASSWORD, checkout, device_token, web};
use super::{hook_at, injected, require_db};
use serde_json::json;

const ORCA_WORKER_PROMPT: &str =
    "You are working inside Orca, a multi-agent IDE. You are a dispatched worker.";

#[test]
fn open_session_gets_new_rules_once_on_its_next_context_hook() {
    require_db();
    let server = super::common::Server::start().expect("database");
    let boot = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({
                "email": "new-rules@example.test", "password": PASSWORD
            }),
        )
        .unwrap();
    let token = device_token(
        &web(&server.url, boot["token"].as_str().unwrap()),
        "new-rules",
    );
    let home = Agent::setup("new-rules", &server.url, &token);
    let repo = checkout("new-rules-repo");
    super::init_project(&home.home, &repo, &["init", "E2E Journey"]);
    let hook = |session, event, payload| {
        injected(&hook_at(
            &home.home, &repo, "claude", event, session, payload,
        ))
    };
    let prompt = |session| hook(session, "UserPromptSubmit", json!({"prompt": "ok"}));
    prompt("writer");
    prompt("reader");
    let client = web(&server.url, &token);
    for title in [
        "first kumquat rule",
        "second kumquat rule",
        "third kumquat rule",
        "latest kumquat rule",
    ] {
        client.post("/cairn-memory/remember", &json!({
            "kind": "rule", "title": title, "summary": "Keep the portable citrus crate sealed.",
            "reason": "It keeps fruit fresh.", "session_id": "writer",
            "context": {"project_id": super::project_id(&repo)}
        })).unwrap();
    }
    assert!(prompt("writer").is_empty());
    let card = hook(
        "reader",
        "PostToolUse",
        json!({
            "tool_name": "Read",
            "tool_input": {"file_path": repo.join("src/lib.rs")}
        }),
    );
    assert!(card.contains("latest kumquat rule"), "{card}");
    assert!(card.contains("Keep the portable"), "{card}");
    assert!(card.contains("more: memory_search kind=rule"), "{card}");
    assert!(card.len() <= 300, "{card}");
    // The cursor stays 10 s behind the newest rule shown, so the two that did not fit arrive on
    // the next poll, once each.
    let rest = prompt("reader");
    assert!(rest.contains("second kumquat rule"), "{rest}");
    assert!(prompt("reader").is_empty());
}

/// The late personal rule travels between two running sessions in different projects.
#[test]
fn deepseek_question_command_and_prompt_replay_one_late_rule() {
    require_db();
    let server = super::common::Server::start().expect("database");
    let boot = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({
                "email": "deepseek-replay@example.test", "password": PASSWORD
            }),
        )
        .unwrap();
    let token = device_token(
        &web(&server.url, boot["token"].as_str().unwrap()),
        "deepseek-replay",
    );
    let home = Agent::setup("deepseek-replay", &server.url, &token);
    let p1 = checkout("deepseek-p1");
    let p2 = checkout("deepseek-p2");
    super::init_project(&home.home, &p1, &["init", "E2E Aequitas"]);
    super::init_project(&home.home, &p2, &["init", "E2E Cairn"]);
    let hook = |repo: &std::path::Path, session, event, payload| {
        injected(&hook_at(
            &home.home, repo, "claude", event, session, payload,
        ))
    };
    for (repo, session) in [(&p1, "s1"), (&p2, "s2")] {
        hook(repo, session, "SessionStart", json!({"source": "startup"}));
        hook(repo, session, "UserPromptSubmit", json!({"prompt": "ok"}));
    }
    const TITLE: &str = "OpenCode DeepSeek: one small task per session";
    let rule = web(&server.url, &token).post("/cairn-memory/remember", &json!({
        "kind": "rule", "scope": "personal", "title": TITLE,
        "summary": "For OpenCode DeepSeek V4.1 Flash 1214 Free max, give each session one small task.",
        "reason": "The worker stays focused.",
        "session_id": "s1", "context": {"project_id": super::project_id(&p1)}
    })).unwrap();
    let id = rule["id"].as_str().unwrap();
    let answer = |text| {
        json!({
            "tool_name": "AskUserQuestion",
            "tool_input": {"questions": [{"question": "Choose a worker model"}]},
            "tool_response": {"answers": {"Choose a worker model": text}}
        })
    };
    let shell = |command| json!({"tool_name": "Bash", "tool_input": {"command": command}});
    let command = "orca orchestration worker-start --from sender --spec 'one small task' --worktree current --agent opencode --model 'opencode/deepseek-v4.1-flash-free#max' --json";
    for ordinary in ["cargo test", "git status", "ls", "npm run build"] {
        assert!(hook(&p2, "negative", "PreToolUse", shell(ordinary)).is_empty());
    }
    assert!(
        hook(
            &p2,
            "negative",
            "PostToolUse",
            answer("Use the default beige background")
        )
        .is_empty()
    );
    let replay = |repo: &std::path::Path, session| {
        [
            hook(
                repo,
                session,
                "PostToolUse",
                answer("opencode DeepSeek V4.1 Flash 1214 Free max"),
            ),
            hook(repo, session, "PreToolUse", shell(command)),
            hook(
                repo,
                session,
                "UserPromptSubmit",
                json!({"prompt": "Continue with OpenCode DeepSeek V4.1 Flash max"}),
            ),
        ]
    };
    let second = replay(&p2, "s2");
    assert!(second[0].contains(id), "{second:?}");
    assert_eq!(
        second.iter().filter(|text| text.contains(id)).count(),
        1,
        "{second:?}"
    );
    let writer = replay(&p1, "s1");
    assert!(writer.iter().all(|text| !text.contains(id)), "{writer:?}");
    let ledger = server.block_on(async {
        sqlx::query_as::<_, (String, String)>(
            "SELECT session_id, source FROM session_shown WHERE memory_id = $1",
        )
        .bind(id)
        .fetch_all(server.store.pool())
        .await
        .unwrap()
    });
    assert_eq!(ledger.len(), 1, "{ledger:?}");
    assert_eq!(ledger[0].0, "s2");
}

/// Developer then worker. The next session finds the developer's handoff.
#[test]
fn orca_worker_session_keeps_the_developer_handoff() {
    require_db();
    let server = super::common::Server::start().expect("database");
    let boot = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": "orca-handoff@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let token = device_token(&web(&server.url, boot["token"].as_str().unwrap()), "laptop");
    let home = Agent::setup("orca-handoff", &server.url, &token);
    let repo = checkout("orca-handoff-repo");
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
    let person: String = server.block_on(async {
        sqlx::query_scalar("SELECT person_id FROM accounts LIMIT 1")
            .fetch_one(server.store.pool())
            .await
            .unwrap()
    });
    let hook = |event: &str, session: &str, extra| {
        hook_at(&home.home, &repo, "claude", event, session, extra)
    };
    let edit = |session: &str, path: &str, id: &str| {
        hook(
            "PostToolUse",
            session,
            json!({
                "tool_name": "Edit",
                "tool_input": {"file_path": path, "old_string": "a", "new_string": "b"},
                "tool_response": {"success": true},
                "tool_use_id": id
            }),
        )
    };

    hook(
        "UserPromptSubmit",
        "orca-dev",
        json!({"prompt": "Prepare the harbor release notes"}),
    );
    edit("orca-dev", "src/harbor.rs", "harbor-edit");
    hook(
        "Stop",
        "orca-dev",
        json!({"stop_hook_active": true, "last_assistant_message": "Done.\nNext: publish the harbor notes"}),
    );
    hook("SessionEnd", "orca-dev", json!({}));
    server.distill(&person, "orca-dev");

    hook(
        "UserPromptSubmit",
        "orca-worker",
        json!({"prompt": format!("{ORCA_WORKER_PROMPT}\nDecision: keep the worker harbor note\nReason: the worker still records what it learned")}),
    );
    edit("orca-worker", "src/worker.rs", "worker-edit");
    hook(
        "Stop",
        "orca-worker",
        json!({"stop_hook_active": true, "last_assistant_message": "Done.\nNext: ship the worker page"}),
    );
    hook("SessionEnd", "orca-worker", json!({}));
    let worker_notes = server.distill(&person, "orca-worker");
    assert!(worker_notes > 0, "the worker's note was dropped");
    let handoffs: i64 = server.block_on(async {
        sqlx::query_scalar("SELECT count(*) FROM memories WHERE kind = 'handoff'")
            .fetch_one(server.store.pool())
            .await
            .unwrap()
    });
    assert_eq!(handoffs, 1, "the worker wrote a handoff");

    let brief = injected(&hook(
        "UserPromptSubmit",
        "orca-next",
        json!({"prompt": "hello"}),
    ));
    assert!(!brief.contains("publish the harbor notes"), "{brief}");
    let found = home.mcp_in(&repo).ok(
        "memory_search",
        json!({"query": "where did we stop", "kind": "handoff"}),
    );
    let found = found.to_string();
    assert!(found.contains("publish the harbor notes"), "{found}");
    assert!(!found.contains("ship the worker page"), "{found}");
}

/// An Orca worker's note stays out of search until the developer saves the same text.
#[test]
fn held_worker_note_is_found_only_after_the_developer_saves_it() {
    require_db();
    let server = super::common::Server::start().expect("database");
    let boot = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": "held-note@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let token = device_token(&web(&server.url, boot["token"].as_str().unwrap()), "laptop");
    let home = Agent::setup("held-note", &server.url, &token);
    let repo = checkout("held-note-repo");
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
    let person: String = server.block_on(async {
        sqlx::query_scalar("SELECT person_id FROM accounts LIMIT 1")
            .fetch_one(server.store.pool())
            .await
            .unwrap()
    });
    let hook = |event: &str, session: &str, extra| {
        hook_at(&home.home, &repo, "claude", event, session, extra)
    };
    hook(
        "UserPromptSubmit",
        "held-worker",
        json!({"prompt": format!("{ORCA_WORKER_PROMPT}\nDecision: keep the quartzlatch shut tight\nReason: the latch stops a second writer")}),
    );
    hook(
        "PostToolUse",
        "held-worker",
        json!({
            "tool_name": "Edit",
            "tool_input": {"file_path": "src/quartzlatch.rs", "old_string": "a", "new_string": "b"},
            "tool_response": {"success": true},
            "tool_use_id": "quartz-edit"
        }),
    );
    hook(
        "Stop",
        "held-worker",
        json!({"stop_hook_active": true, "last_assistant_message": "Done."}),
    );
    hook("SessionEnd", "held-worker", json!({}));
    assert!(
        server.distill(&person, "held-worker") > 0,
        "the worker wrote no note"
    );
    let row: (String, String, String, String) = server.block_on(async {
        sqlx::query_as(
            "SELECT memory_id, title, summary, reason FROM memories
              WHERE owner_id = $1 AND kind = 'decision'",
        )
        .bind(&person)
        .fetch_one(server.store.pool())
        .await
        .unwrap()
    });
    let (held_id, title, summary, reason) = row;
    let brief = injected(&hook(
        "UserPromptSubmit",
        "held-dev",
        json!({"prompt": "where is the quartzlatch"}),
    ));
    assert!(!brief.contains("quartzlatch"), "{brief}");
    let mut mcp = home.mcp_in(&repo);
    let missed = mcp.ok("memory_search", json!({"query": "quartzlatch"}));
    let missed_ids: Vec<&str> = missed["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|card| card["id"].as_str())
        .collect();
    assert!(!missed_ids.contains(&held_id.as_str()), "{missed}");
    let got = mcp.ok("memory_get", json!({"ids": [held_id], "detail": false}));
    let shown = got.to_string();
    assert!(shown.contains("held"), "{got}");
    let saved = mcp.ok(
        "memory_save",
        json!({
            "kind": "decision",
            "title": title,
            "summary": summary,
            "reason": reason,
            "scope": "project",
        }),
    );
    assert_eq!(saved["id"], held_id);
    assert_eq!(saved["deduplicated"], true);
    let found = mcp.ok("memory_search", json!({"query": "quartzlatch"}));
    let found_ids: Vec<&str> = found["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|card| card["id"].as_str())
        .collect();
    assert!(found_ids.contains(&held_id.as_str()), "{found}");
}

/// Two overlapping sessions in one checkout. The later handoff names the other one.
#[test]
fn overlapping_sessions_point_at_the_other_handoff() {
    require_db();
    let server = super::common::Server::start().expect("database");
    let boot = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": "pointer@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let token = device_token(&web(&server.url, boot["token"].as_str().unwrap()), "laptop");
    let home = Agent::setup("pointer", &server.url, &token);
    let repo = checkout("pointer-repo");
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
    let person: String = server.block_on(async {
        sqlx::query_scalar("SELECT person_id FROM accounts LIMIT 1")
            .fetch_one(server.store.pool())
            .await
            .unwrap()
    });
    let hook = |event: &str, session: &str, extra| {
        hook_at(&home.home, &repo, "claude", event, session, extra)
    };
    let edit = |session: &str| {
        hook(
            "PostToolUse",
            session,
            json!({
                "tool_name": "Edit",
                "tool_input": {"file_path": "src/harbor.rs", "old_string": "a", "new_string": "b"},
                "tool_response": {"success": true},
                "tool_use_id": format!("{session}-edit")
            }),
        )
    };
    hook(
        "UserPromptSubmit",
        "pointer-a",
        json!({"prompt": "Prepare the quartz harbor notes"}),
    );
    hook(
        "UserPromptSubmit",
        "pointer-b",
        json!({"prompt": "Prepare the amber harbor notes"}),
    );
    edit("pointer-a");
    hook(
        "Stop",
        "pointer-a",
        json!({"stop_hook_active": true, "last_assistant_message": "Done.\nNext: publish the quartz notes"}),
    );
    hook("SessionEnd", "pointer-a", json!({}));
    server.distill(&person, "pointer-a");
    edit("pointer-b");
    hook(
        "Stop",
        "pointer-b",
        json!({"stop_hook_active": true, "last_assistant_message": "Done.\nNext: publish the amber notes"}),
    );
    hook("SessionEnd", "pointer-b", json!({}));
    server.distill(&person, "pointer-b");
    let brief = injected(&hook(
        "UserPromptSubmit",
        "pointer-next",
        json!({"prompt": "hello"}),
    ));
    assert!(!brief.contains("handoff:"), "{brief}");
    let mut mcp = home.mcp_in(&repo);
    let newest = mcp.ok(
        "memory_search",
        json!({"query": "where did we stop", "kind": "handoff"}),
    );
    let newest = mcp.ok(
        "memory_get",
        json!({"ids": [newest["results"][0]["id"]], "detail": true}),
    );
    let text = newest.to_string();
    assert!(
        text.contains("Another session also left a handoff") && text.contains("quartz"),
        "{newest}"
    );
    let pointed = newest["memories"][0]["fields"]["replaced_handoff"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(pointed.starts_with("mem_"), "{newest}");
    let got = mcp.ok("memory_get", json!({"ids": [pointed], "detail": true}));
    let shown = got.to_string();
    assert!(
        shown.contains("quartz") && shown.contains("handoff"),
        "{got}"
    );
}

/// A final `Dead end:` line is stored on the handoff.
#[test]
fn a_handoff_keeps_the_agents_dead_end() {
    require_db();
    let server = super::common::Server::start().expect("database");
    let boot = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": "dead-end@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let token = device_token(&web(&server.url, boot["token"].as_str().unwrap()), "laptop");
    let home = Agent::setup("dead-end", &server.url, &token);
    let repo = checkout("dead-end-repo");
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
    let person: String = server.block_on(async {
        sqlx::query_scalar("SELECT person_id FROM accounts LIMIT 1")
            .fetch_one(server.store.pool())
            .await
            .unwrap()
    });
    let hook = |event: &str, session: &str, extra| {
        hook_at(&home.home, &repo, "claude", event, session, extra)
    };
    hook(
        "UserPromptSubmit",
        "dead-end",
        json!({"prompt": "Prepare the latch release notes"}),
    );
    hook(
        "PostToolUse",
        "dead-end",
        json!({
            "tool_name": "Edit",
            "tool_input": {"file_path": "src/latch.rs", "old_string": "a", "new_string": "b"},
            "tool_response": {"success": true},
            "tool_use_id": "latch-edit"
        }),
    );
    hook(
        "Stop",
        "dead-end",
        json!({"stop_hook_active": true, "last_assistant_message": "Done.\nNext: publish the latch\nDead end: retry the latch - the lock timed out"}),
    );
    hook("SessionEnd", "dead-end", json!({}));
    server.distill(&person, "dead-end");
    let id: String = server.block_on(async {
        sqlx::query_scalar(
            "SELECT memory_id FROM memories WHERE owner_id = $1 AND kind = 'handoff' AND status = 'active'",
        )
        .bind(&person)
        .fetch_one(server.store.pool())
        .await
        .unwrap()
    });
    let mut mcp = home.mcp_in(&repo);
    let got = mcp.ok("memory_get", json!({"ids": [id], "detail": true}));
    let shown = got.to_string();
    assert!(
        shown.contains("dead_ends") && shown.contains("retry the latch - the lock timed out"),
        "{got}"
    );
}

/// The same session id, after SessionEnd, is still a worker. Its notes stay held.
#[test]
fn resumed_worker_keeps_the_mark_and_the_developer_handoff() {
    require_db();
    let server = super::common::Server::start().expect("database");
    let boot = web(&server.url, "none")
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": "resumed-worker@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let token = device_token(&web(&server.url, boot["token"].as_str().unwrap()), "laptop");
    let home = Agent::setup("resumed-worker", &server.url, &token);
    let repo = checkout("resumed-worker-repo");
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
    let person: String = server.block_on(async {
        sqlx::query_scalar("SELECT person_id FROM accounts LIMIT 1")
            .fetch_one(server.store.pool())
            .await
            .unwrap()
    });
    let hook = |agent: &str, event: &str, session: &str, extra| {
        hook_at(&home.home, &repo, agent, event, session, extra)
    };
    hook(
        "claude",
        "UserPromptSubmit",
        "harbor-dev",
        json!({"prompt": "Prepare the harbor release notes"}),
    );
    hook(
        "claude",
        "PostToolUse",
        "harbor-dev",
        json!({
            "tool_name": "Edit",
            "tool_input": {"file_path": "src/harbor.rs", "old_string": "a", "new_string": "b"},
            "tool_response": {"success": true},
            "tool_use_id": "harbor-edit"
        }),
    );
    hook(
        "claude",
        "Stop",
        "harbor-dev",
        json!({"stop_hook_active": true, "last_assistant_message": "Done.\nNext: publish the harbor notes"}),
    );
    hook("claude", "SessionEnd", "harbor-dev", json!({}));
    server.distill(&person, "harbor-dev");

    let cases = [
        ("claude", "claude-worker", "violetlatch", false),
        ("grok", "grok-worker", "amberlatch", true),
        ("hermes", "hermes-worker", "cobaltlatch", false),
    ];
    for (agent, session, token, compact) in cases {
        let preamble = format!("{ORCA_WORKER_PROMPT}\nPrepare the {token} notes");
        let first = if agent == "hermes" {
            json!({"user_message": preamble})
        } else {
            json!({"prompt": preamble})
        };
        hook(agent, "UserPromptSubmit", session, first);
        if compact {
            hook(agent, "PreCompact", session, json!({"source": "manual"}));
            hook(agent, "SessionEnd", session, json!({"reason": "shutdown"}));
        } else {
            hook(agent, "SessionEnd", session, json!({}));
        }
        if agent == "hermes" {
            hook(agent, "SessionStart", session, json!({}));
        }
        if agent == "claude" {
            hook(agent, "SessionStart", session, json!({"source": "resume"}));
        }
        let decision = format!(
            "Decision: keep the {token} shut tight\nReason: the latch stops a second writer"
        );
        let again = if agent == "hermes" {
            json!({"user_message": decision})
        } else {
            json!({"prompt": decision})
        };
        hook(agent, "UserPromptSubmit", session, again);
        let stop = if agent == "hermes" {
            json!({"assistant_response": format!("Done.\nNext: ship the {token}")})
        } else {
            json!({"stop_hook_active": true, "last_assistant_message": format!("Done.\nNext: ship the {token}")})
        };
        hook(agent, "Stop", session, stop);
        hook(agent, "SessionEnd", session, json!({}));
        assert!(
            server.distill(&person, session) > 0,
            "{agent} wrote no note"
        );
        let status: String = server.block_on(async {
            sqlx::query_scalar(
                "SELECT status FROM memories WHERE owner_id = $1 AND kind = 'decision' AND title ILIKE $2",
            )
            .bind(&person)
            .bind(format!("%{token}%"))
            .fetch_one(server.store.pool())
            .await
            .unwrap()
        });
        assert_eq!(status, "held", "{agent}");
    }
    let handoffs: Vec<String> = server.block_on(async {
        sqlx::query_scalar("SELECT summary FROM memories WHERE kind = 'handoff'")
            .fetch_all(server.store.pool())
            .await
            .unwrap()
    });
    assert_eq!(handoffs.len(), 1, "{handoffs:?}");
    assert!(
        handoffs[0].contains("publish the harbor notes"),
        "{handoffs:?}"
    );
    assert!(
        !handoffs[0].contains("violetlatch")
            && !handoffs[0].contains("amberlatch")
            && !handoffs[0].contains("cobaltlatch"),
        "{handoffs:?}"
    );
}
