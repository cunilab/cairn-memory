//! A computer with an agent, for the tests of 0.2.0.
#![allow(dead_code)]

use super::{Agent, Server, checkout, device_token, with_stdin};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;

/// One computer with an agent that works in a project.
pub struct Desk {
    pub agent: Agent,
    pub dir: PathBuf,
    /// The browser session of its person.
    web: Rc<cairn_client::Client>,
}

impl Desk {
    pub fn new(server: &Server, name: &str) -> Self {
        let team = super::team(&server.url, name);
        let agent = Agent::setup(
            &format!("{name}-v2"),
            &server.url,
            &device_token(&team.owner_web, "v2"),
        );
        let desk = Self {
            agent,
            dir: checkout(name),
            web: Rc::new(team.owner_web),
        };
        desk.ok(&["init", "Shop", "--yes"]);
        desk
    }

    /// Another computer of the same person, which reaches the server at `url`.
    pub fn another(&self, url: &str, name: &str) -> Self {
        let token = device_token(&self.web, name);
        super::register_real(url.to_owned());
        Self {
            agent: Agent::setup(&format!("{name}-v2"), url, &token),
            dir: checkout(name),
            web: self.web.clone(),
        }
    }

    pub fn config(&self) -> PathBuf {
        self.agent.home.join("cairn/config.json")
    }

    /// The browser of its person, who is the administrator.
    pub fn web(&self) -> &cairn_client::Client {
        &self.web
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = super::command(&self.agent.home);
        command
            .env("CAIRN_V2", "1")
            // A test on a busy computer doesn't measure how fast it is.
            .env("CAIRN_TEST_RECALL_TIMEOUT_MS", "30000")
            .current_dir(&self.dir)
            .args(args);
        command
    }

    pub fn ok(&self, args: &[&str]) -> String {
        let output = self.command(args).output().unwrap();
        let (out, err) = (
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        assert!(output.status.success(), "{args:?}: {err}");
        out.into_owned()
    }

    pub fn fails(&self, args: &[&str]) -> String {
        let output = self.command(args).output().unwrap();
        assert!(
            !output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    /// An event of Claude Code. `wait` leaves the message on this computer.
    pub fn hook(&self, event: &str, body: Value, wait: bool) -> String {
        self.hook_of("claude", event, body, wait)
    }

    /// The text that an agent gets at an event, or nothing.
    pub fn gets(&self, agent: &str, event: &str, body: Value) -> String {
        let out = self.hook_of(agent, event, body, false);
        if out.trim().is_empty() {
            return String::new();
        }
        let out: Value = serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"));
        let found = [
            "/hookSpecificOutput/additionalContext",
            "/hookSpecificOutput/permissionDecisionReason",
            "/injectSteps/0/systemMessage/systemMessage",
            "/reason",
            "/message",
        ]
        .iter()
        .find_map(|path| out.pointer(path));
        found.and_then(Value::as_str).unwrap_or_default().to_owned()
    }

    pub fn hook_of(&self, agent: &str, event: &str, body: Value, wait: bool) -> String {
        let mut body = body;
        body["cwd"] = json!(self.dir);
        let mut command = self.command(&["hook", event, "--agent", agent]);
        if wait {
            command.env("CAIRN_TEST_NO_DRAIN", "1");
        }
        let output = with_stdin(&mut command, &body.to_string());
        assert!(output.status.success());
        if output.stdout.is_empty() {
            // Shown only when the test fails: a hook that couldn't say anything names the reason here.
            let why = String::from_utf8_lossy(&output.stderr);
            println!("{agent} {event} said nothing. {why}");
        }
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    pub fn says(&self, session: &str, text: &str) {
        self.hook(
            "UserPromptSubmit",
            json!({"session_id": session, "prompt": text}),
            false,
        );
    }

    pub fn git(&self, args: &[&str]) {
        git(&self.dir, args);
    }

    pub fn write(&self, path: &str, text: &str) {
        let file = self.dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    pub fn commit(&self, path: &str, text: &str) {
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
pub fn code(saved: &str) -> String {
    let code = saved
        .strip_prefix("Saved as ")
        .unwrap_or_else(|| panic!("{saved}"));
    code.chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect()
}

/// `cairn mcp` of a Claude Code session, which names the session only through its hook.
pub struct Claude<'a> {
    desk: &'a Desk,
    session: String,
    child: Child,
    lines: BufReader<std::process::ChildStdout>,
    calls: u32,
}

impl<'a> Claude<'a> {
    pub fn start(desk: &'a Desk, session: &str) -> Self {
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

    pub fn ask(&mut self, method: &str, params: Value) -> Value {
        self.calls += 1;
        let line = json!({"jsonrpc": "2.0", "id": self.calls, "method": method, "params": params});
        writeln!(self.child.stdin.as_mut().unwrap(), "{line}").unwrap();
        let mut answer = String::new();
        self.lines.read_line(&mut answer).unwrap();
        serde_json::from_str(&answer).unwrap()
    }

    /// The text of the answer, and if it is a refusal.
    pub fn tool(&mut self, name: &str, arguments: Value) -> (String, bool) {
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

/// What happens at a desk, in the words of a test.
impl Desk {
    pub fn keep(&self, answer: &str, more: &[&str]) -> String {
        let mut words = vec!["save", answer, "--topic", "Shop"];
        words.extend(more);
        code(&self.ok(&words))
    }

    pub fn starts(&self, agent: &str, session: &str, source: &str) -> String {
        self.gets(
            agent,
            "SessionStart",
            json!({"session_id": session, "source": source}),
        )
    }

    pub fn message(&self, agent: &str, session: &str, text: &str) -> String {
        self.gets(
            agent,
            "UserPromptSubmit",
            json!({"session_id": session, "prompt": text}),
        )
    }

    pub fn runs(&self, agent: &str, session: &str, command: &str, result: Value) -> String {
        let body = json!({"session_id": session, "tool_name": "Bash", "tool_input": {"command": command}, "tool_response": result,
                          "inject_result": true});
        self.gets(agent, "PostToolUse", body)
    }

    pub fn wants(&self, agent: &str, session: &str, command: &str) -> String {
        let body =
            json!({"session_id": session, "tool_name": "Bash", "tool_input": {"command": command}});
        self.gets(agent, "PreToolUse", body)
    }

    pub fn reads(&self, session: &str, path: &str) -> String {
        let body = json!({"session_id": session, "tool_name": "Read", "tool_input": {"file_path": self.dir.join(path)}});
        self.gets("claude", "PostToolUse", body)
    }

    /// A rule in the person's own words.
    pub fn rule(&self, session: &str, answer: &str, more: Value) -> String {
        self.says(session, answer);
        let mut body = json!({"answer": answer, "topic": "Rules", "rule": true, "said": answer});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let (text, refused) = Claude::start(self, session).tool("memory_save", body);
        assert!(!refused, "{text}");
        code(&text)
    }
}
