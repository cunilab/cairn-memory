//! 0.2.0 from an agent's side: the real program, a real server, and git.

mod common;

use common::{Agent, Server, checkout, device_token, with_stdin};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// One computer with an agent that works in a project.
struct Desk {
    agent: Agent,
    dir: PathBuf,
}

impl Desk {
    fn new(server: &Server, name: &str) -> Self {
        let team = common::team(&server.url, name);
        let agent = Agent::setup(
            &format!("{name}-v2"),
            &server.url,
            &device_token(&team.owner_web, "v2"),
        );
        let desk = Self {
            agent,
            dir: checkout(name),
        };
        desk.ok(&["init", "Shop", "--yes"]);
        desk
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = common::command(&self.agent.home);
        command
            .env("CAIRN_V2", "1")
            .current_dir(&self.dir)
            .args(args);
        command
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.command(args).output().unwrap();
        let (out, err) = (
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        assert!(output.status.success(), "{args:?}: {err}");
        out.into_owned()
    }

    fn fails(&self, args: &[&str]) -> String {
        let output = self.command(args).output().unwrap();
        assert!(
            !output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    /// An event of Claude Code. `wait` leaves the message on this computer.
    fn hook(&self, event: &str, body: Value, wait: bool) -> String {
        let mut body = body;
        body["cwd"] = json!(self.dir);
        let mut command = self.command(&["hook", event, "--agent", "claude"]);
        if wait {
            command.env("CAIRN_TEST_NO_DRAIN", "1");
        }
        let output = with_stdin(&mut command, &body.to_string());
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn says(&self, session: &str, text: &str) {
        self.hook(
            "UserPromptSubmit",
            json!({"session_id": session, "prompt": text}),
            false,
        );
    }

    fn git(&self, args: &[&str]) {
        git(&self.dir, args);
    }

    fn write(&self, path: &str, text: &str) {
        let file = self.dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn commit(&self, path: &str, text: &str) {
        self.write(path, text);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "x"]);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The code in `Saved as x2fa.`
fn code(saved: &str) -> String {
    let code = saved
        .strip_prefix("Saved as ")
        .unwrap_or_else(|| panic!("{saved}"));
    code.chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect()
}

/// `cairn mcp` of a Claude Code session, which names the session only through its hook.
struct Claude<'a> {
    desk: &'a Desk,
    session: String,
    child: Child,
    lines: BufReader<std::process::ChildStdout>,
    calls: u32,
}

impl<'a> Claude<'a> {
    fn start(desk: &'a Desk, session: &str) -> Self {
        let mut child = desk
            .command(&["mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap());
        let mut claude = Self {
            desk,
            session: session.into(),
            child,
            lines,
            calls: 0,
        };
        claude.ask("initialize", json!({"protocolVersion": "2025-06-18", "clientInfo": {"name": "claude-code", "version": "1"}}));
        claude
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.calls += 1;
        let line = json!({"jsonrpc": "2.0", "id": self.calls, "method": method, "params": params});
        writeln!(self.child.stdin.as_mut().unwrap(), "{line}").unwrap();
        let mut answer = String::new();
        self.lines.read_line(&mut answer).unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    /// The text of the answer, and if it is a refusal.
    fn tool(&mut self, name: &str, arguments: Value) -> (String, bool) {
        let id = format!("toolu_{}_{}", self.session, self.calls);
        let event = json!({"session_id": self.session, "tool_name": format!("mcp__cairn__{name}"), "tool_use_id": id,
                           "tool_input": arguments});
        self.desk.hook("PreToolUse", event, true);
        let params =
            json!({"name": name, "arguments": arguments, "_meta": {"claudecode/toolUseId": id}});
        let result = self.ask("tools/call", params)["result"].clone();
        (
            result["content"][0]["text"].as_str().unwrap().to_owned(),
            result["isError"] == true,
        )
    }
}

impl Drop for Claude<'_> {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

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

    // Quoted while the message still waits on this computer.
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
