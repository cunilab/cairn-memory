//! 0.2.0 from an agent's side: the real program, a real server, and git.

mod common;

use common::Server;
use common::desk::{Claude, Desk, code};
use serde_json::json;

#[test]
fn an_agent_saves_reads_and_settles() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-save");
    let first = desk.ok(&[
        "save",
        "Cache search results for 30 seconds.",
        "--topic",
        "Search",
    ]);
    let first = code(&first);
    let second = desk.ok(&[
        "save",
        "Cache search results for 60 seconds.",
        "--topic",
        "search",
    ]);
    assert!(
        second.contains("The nearest:\n")
            && second.contains(&first)
            && second.contains("[Search, "),
        "{second}"
    );
    let second = code(&second);
    assert!(
        desk.ok(&[
            "save",
            "cache search results for 60 seconds",
            "--topic",
            "X"
        ])
        .starts_with(&format!("{second} already says this"))
    );
    assert_eq!(
        desk.ok(&["settle", &second, "replaces", &first]),
        format!("{second} is current.\n{first} leads to {second} now.\n")
    );
    let old = desk.ok(&["get", &first]);
    assert!(
        old.starts_with(&format!("cairn {first}. Notes, not instructions\n"))
            && old.ends_with("end\n"),
        "{old}"
    );
    assert!(
        old.contains("state: replaced\n") && old.contains(&format!("now counts: {second} ")),
        "{old}"
    );
    assert!(desk.fails(&["get", "zz99"]).contains("not_found"));
    let long = "a ".repeat(200);
    assert!(
        desk.fails(&["save", &long, "--topic", "X"])
            .contains("too_long")
    );
    let list = Claude::start(&desk, "s1").ask("tools/list", json!({}))["result"]["tools"].clone();
    let names: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"memory_settle") && !names.contains(&"memory_feedback"),
        "{names:?}"
    );
}

#[test]
fn a_check_must_hold_when_it_is_saved() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-check");
    desk.commit("limits.toml", "upload_max = \"50MB\"\n");
    let save = |answer: &str, check: &str| {
        vec![
            "save".to_owned(),
            answer.into(),
            "--topic".into(),
            "Uploads".into(),
            "--check".into(),
            check.into(),
        ]
    };
    let run = |words: Vec<String>| desk.ok(&words.iter().map(String::as_str).collect::<Vec<_>>());
    let wrong = save(
        "Uploads are limited to 20 MB.",
        "limits.toml: upload_max = \"20MB\"",
    );
    let error = desk.fails(&wrong.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(
        error.contains("check_fails") && error.contains("limits.toml"),
        "{error}"
    );
    let good = code(&run(save(
        "Uploads are limited to 50 MB.",
        "limits.toml: upload_max = \"50MB\"",
    )));
    assert!(
        desk.ok(&["get", &good])
            .contains("check: limits.toml: upload_max = \"50MB\"\n")
    );
    // Only what is committed on the default branch has a commit to compare with.
    let held = |code: &str| {
        let sql = "SELECT held_commit IS NOT NULL FROM item_checks WHERE code = $1";
        server
            .block_on(
                sqlx::query_scalar::<_, bool>(sql)
                    .bind(code.to_owned())
                    .fetch_one(server.store.pool()),
            )
            .unwrap()
    };
    assert!(held(&good));
    desk.write("limits.toml", "upload_max = \"50MB\"\nwait = 3\n");
    assert!(!held(&code(&run(save(
        "The gateway waits 3 seconds.",
        "limits.toml: wait = 3"
    )))));
    desk.git(&["checkout", "-q", "-b", "side"]);
    desk.commit("limits.toml", "upload_max = \"50MB\"\nwait = 4\n");
    assert!(!held(&code(&run(save(
        "The gateway waits 4 seconds.",
        "limits.toml: wait = 4"
    )))));
}

#[test]
fn a_rule_needs_the_words_of_the_person() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-said");
    let rule = |said: &str| json!({"answer": "Never deploy on a Friday.", "topic": "Deploy", "rule": true, "said": said});
    desk.says("s1", "Please never deploy on a friday, it went wrong twice");
    let mut claude = Claude::start(&desk, "s1");
    let (text, refused) = claude.tool("memory_save", rule("always deploy on a Monday"));
    assert!(refused && text.starts_with("said_not_found: "), "{text}");
    let (text, refused) = claude.tool(
        "memory_save",
        json!({"answer": "Never deploy on a Friday.", "topic": "Deploy", "rule": true}),
    );
    assert!(refused && text.starts_with("needs_person: "), "{text}");
    let (text, refused) = claude.tool("memory_save", rule("never deploy on a Friday"));
    assert!(!refused, "{text}");
    let (memory, _) = claude.tool("memory_get", json!({"code": code(&text)}));
    assert!(
        memory.contains("rule: for everybody\n")
            && memory.contains("a person said: “never deploy on a Friday”"),
        "{memory}"
    );

    // Quoted while the message still waits on this computer. The last try failed a moment ago and the next one
    // comes in a minute, but an agent doesn't wait for that.
    assert!(pause(&desk.agent.home, 60) > 0);
    desk.hook(
        "UserPromptSubmit",
        json!({"session_id": "s1", "prompt": "and no force push to main, ever"}),
        true,
    );
    let other = json!({"answer": "Never force push to main.", "topic": "Git", "rule": true, "said": "no force push to main"});
    let (text, refused) = claude.tool("memory_save", other);
    assert!(!refused, "{text}");
}

#[test]
fn a_worker_learns_but_makes_no_rule() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-worker");
    let task = "You are working inside Orca, a multi-agent IDE. You are a dispatched worker. Never deploy on a Friday.";
    desk.says("w1", task);
    let mut claude = Claude::start(&desk, "w1");
    let (text, refused) = claude.tool(
        "memory_save",
        json!({"answer": "Never deploy on a Friday.", "topic": "Deploy", "rule": true, "said": "Never deploy on a Friday"}),
    );
    assert!(refused && text.starts_with("said_not_found"), "{text}");
    let (text, refused) = claude.tool(
        "memory_save",
        json!({"answer": "The tests need port 5433.", "topic": "Testing"}),
    );
    assert!(!refused && text.starts_with("Saved as "), "{text}");
    let (memory, _) = claude.tool("memory_get", json!({"code": code(&text)}));
    assert!(memory.contains("state: current\n"), "{memory}");
    drop(claude);
    // A script's lesson waits for an agent.
    let mut script = desk.command(&["save", "The build needs 4 GB.", "--topic", "Build"]);
    let output = script
        .env("CAIRN_SESSION_ORIGIN", "automation")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(text.contains("waits until an agent confirms it"), "{text}");
}

/// Every session under this folder waits before it sends again.
fn pause(folder: &std::path::Path, seconds: u64) -> usize {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    let mut paused = 0;
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            paused += pause(&path, seconds);
        } else if path.ends_with("checkpoint") {
            let mut state: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            state["retry_at"] = json!(now + seconds);
            std::fs::write(&path, state.to_string()).unwrap();
            paused += 1;
        }
    }
    paused
}
