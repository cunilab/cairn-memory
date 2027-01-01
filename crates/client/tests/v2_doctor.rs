//! `cairn doctor` of 0.2.0: each fault in its list is repaired, tried, and put back when that fails.
#![cfg(unix)]

mod common;

use common::{Server, desk::Desk};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

/// The lines without `ok`, and whether it ended well.
fn doctor(desk: &Desk) -> (Vec<String>, bool, String) {
    let output = desk.command(&["doctor"]).output().unwrap();
    let all = String::from_utf8(output.stdout).unwrap();
    let wrong = all
        .lines()
        .filter(|line| !line.starts_with("ok "))
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    (wrong, output.status.success(), all)
}

fn page(desk: &Desk) -> Vec<String> {
    let page = desk.web().get("/cairn-memory/v2/repairs").unwrap();
    page.as_array()
        .unwrap()
        .iter()
        .map(|it| {
            format!(
                "{} {} {}",
                it["place"].as_str().unwrap(),
                it["worked"],
                it["did"].as_str().unwrap()
            )
        })
        .collect()
}

fn read(path: &PathBuf) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn each_fault_of_a_computer_is_repaired_and_told() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "doctor-v2");
    let home = desk.agent.home.clone();
    for agent in ["claude", "grok", "antigravity"] {
        desk.ok(&["setup", "--agent", agent]);
    }
    let (wrong, well, all) = doctor(&desk);
    assert!(wrong.is_empty() && well, "{all}");
    assert!(
        all.contains("Claude Code, Grok Build, Antigravity CLI"),
        "{all}"
    );
    assert!(page(&desk).is_empty());

    // Another program wrote the settings of Claude Code, and its own hook stays.
    let settings = home.join(".claude/settings.json");
    let whole = fs::read(&settings).unwrap();
    fs::write(&settings, json!({"model": "x", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "mine"}]}]}}).to_string()).unwrap();
    // Somebody removed the tools of Grok Build, and the hooks of Antigravity are of an older version.
    let grok = home.join(".grok/config.toml");
    let tools = fs::read_to_string(&grok).unwrap();
    fs::write(&grok, "").unwrap();
    let hooks = home.join(".gemini/config/hooks.json");
    let text = fs::read_to_string(&hooks).unwrap();
    fs::write(&hooks, text.replacen("\"timeout\": ", "\"timeout\": 4", 1)).unwrap();
    // And everybody here could read the key.
    let config = desk.config();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o644)).unwrap();

    let (wrong, well, all) = doctor(&desk);
    assert!(well, "{all}");
    assert_eq!(
        wrong,
        [
            "repaired settings others on this computer could read the key. Now only you can",
            "repaired agents Claude Code: its hooks were missing. Written again. Restart Claude Code",
            "repaired agents Grok Build: its tools were missing. Written again. Restart Grok Build",
            "repaired agents Antigravity CLI: its entries were old. Written again. Restart Antigravity CLI",
        ],
        "{all}"
    );
    assert_eq!(
        config.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(read(&hooks), serde_json::from_str::<Value>(&text).unwrap());
    assert_eq!(fs::read_to_string(&grok).unwrap().trim(), tools.trim());
    let now = read(&settings);
    assert_eq!(now["model"], "x");
    assert_eq!(now["hooks"]["Stop"][0]["hooks"][0]["command"], "mine");
    assert_eq!(
        now["hooks"]["SessionStart"],
        serde_json::from_slice::<Value>(&whole).unwrap()["hooks"]["SessionStart"]
    );
    let told = page(&desk);
    assert_eq!(told.len(), 4, "{told:?}");
    assert!(
        told.contains(&"v2 true Grok Build: its tools were missing. Written again".to_owned()),
        "{told:?}"
    );
    let (wrong, ..) = doctor(&desk);
    assert!(wrong.is_empty(), "{wrong:?}");
    assert_eq!(page(&desk).len(), 4);
}

#[test]
fn a_repair_that_does_not_work_is_taken_back() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "doctor-back");
    desk.ok(&["setup", "--agent", "claude"]);
    let settings = desk.agent.home.join(".claude/settings.json");
    let mine = "{\n  // my comment\n  \"model\": \"x\"\n}\n".replace("  // my comment\n", "");
    fs::write(&settings, &mine).unwrap();
    // The agent starts hooks with a shell, and here it has none that works.
    let bin = desk.agent.home.join("broken");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("sh"), "#!/bin/false\n").unwrap();
    fs::set_permissions(bin.join("sh"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let output = desk
        .command(&["doctor"])
        .env("PATH", path)
        .output()
        .unwrap();
    let all = String::from_utf8(output.stdout).unwrap();
    assert!(
        all.contains("you") && all.contains("Claude Code: its hooks were missing, and the repair failed, so its files are as before"),
        "{all}"
    );
    assert_eq!(fs::read_to_string(&settings).unwrap(), mine);
    assert!(page(&desk)[0].starts_with("v2 false Claude Code: its hooks were missing"));
}

#[test]
fn what_waited_is_sent_and_a_server_that_is_away_is_named() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "doctor-outbox");
    desk.hook(
        "UserPromptSubmit",
        json!({"prompt": "Move the cart to the new API"}),
        true,
    );
    let (wrong, _, all) = doctor(&desk);
    assert!(
        wrong.is_empty(),
        "one that was written a moment ago is no fault: {all}"
    );
    assert!(all.contains("everything is on the server"), "{all}");
    let away = desk.another("http://127.0.0.1:1", "away");
    let (wrong, well, all) = doctor(&away);
    assert!(
        !well && wrong[0].starts_with("you server http://127.0.0.1:1 doesn't answer"),
        "{all}"
    );
}
