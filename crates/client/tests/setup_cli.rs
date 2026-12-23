//! `cairn setup` options, the flows that need no terminal and the per-command help: the real
//! binary against a temporary home with stand-in agent CLIs. The checklist itself is in
//! `setup_checklist.rs`. Nothing here needs a server.

mod common;

use common::{command, temp_dir, with_stdin};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const TOKEN: &str = "device-secret-value";
const URL: &str = "http://127.0.0.1:9";
const OTHER_URL: &str = "http://127.0.0.1:10";

struct Home {
    dir: PathBuf,
}

impl Home {
    /// `clis` go on `PATH`: `codex` and `opencode` as working stand-ins, the others as files
    /// that only have to exist. `codex:broken` is a `codex` whose native commands all fail.
    fn new(name: &str, clis: &[&str]) -> Self {
        let dir = temp_dir(&format!("setup-cli-{name}"));
        fs::create_dir_all(dir.join("bin")).unwrap();
        let home = Self { dir };
        for cli in clis {
            match *cli {
                "codex:broken" => home.cli("codex", b"#!/bin/sh\nexit 1\n"),
                "codex" | "opencode" => home.cli(cli, include_bytes!("fixtures/native_mcp.sh")),
                _ => home.cli(cli, b"#!/bin/sh\n"),
            }
        }
        home
    }

    fn cli(&self, name: &str, script: &[u8]) {
        let file = self.dir.join("bin").join(name);
        fs::write(&file, script).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }

    fn config(&self) -> PathBuf {
        self.dir.join(".config/cairn/config.json")
    }

    fn saved(&self) -> Option<Value> {
        let raw = fs::read_to_string(self.config()).ok()?;
        Some(serde_json::from_str(&raw).unwrap())
    }

    fn write_config(&self, value: Value) {
        fs::create_dir_all(self.config().parent().unwrap()).unwrap();
        fs::write(self.config(), value.to_string()).unwrap();
    }

    fn configured(self) -> Self {
        self.write_config(json!({"url": URL, "token": TOKEN}));
        self
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = command(&self.dir.join(".config"));
        cmd.env("HOME", &self.dir)
            .env("USERPROFILE", &self.dir)
            .env("PATH", self.dir.join("bin"))
            .env("CODEX_HOME", self.dir.join(".codex"))
            .current_dir(&self.dir)
            .args(args);
        cmd
    }

    /// Runs with no terminal and nothing on stdin.
    fn run(&self, args: &[&str]) -> Output {
        no_token(self.command(args).stdin(Stdio::null()).output().unwrap())
    }

    fn run_with(&self, args: &[&str], stdin: &str) -> Output {
        no_token(with_stdin(&mut self.command(args), stdin))
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {}", text(&output));
        text(&output)
    }

    fn fails(&self, args: &[&str], needle: &str) -> String {
        let output = self.run(args);
        let all = text(&output);
        assert!(
            !output.status.success() && all.contains(needle),
            "{args:?} wants {needle:?}: {all}"
        );
        all
    }

    fn installed(&self, agent: &str) -> bool {
        let file = match agent {
            "claude" => ".claude/settings.json",
            "codex" => ".codex/hooks.json",
            "opencode" => ".config/opencode/plugins/cairn/index.js",
            "grok" => ".grok/hooks/cairn.json",
            "antigravity" => ".gemini/config/hooks.json",
            _ => ".hermes/plugins/cairn-memory/__init__.py",
        };
        fs::read_to_string(self.dir.join(file)).is_ok_and(|text| text.contains("--cairn-managed"))
    }

    /// Every file under the home, for before/after comparison.
    fn snapshot(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = Vec::new();
        let mut stack = vec![self.dir.clone()];
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            } else {
                found.push((path.clone(), fs::read(&path).unwrap()));
            }
        }
        found.sort();
        found
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The token is never printed, whatever the command did.
fn no_token(output: Output) -> Output {
    let all = text(&output);
    assert!(
        !all.contains(TOKEN) && !all.contains("SECRET"),
        "printed a token: {all}"
    );
    output
}

#[test]
fn the_old_url_form_still_reads_the_token_from_stdin() {
    let home = Home::new("old-url", &[]);
    let output = home.run_with(&["setup", URL], TOKEN);
    assert!(output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("Cairn configured for http://127.0.0.1:9"));
    assert_eq!(home.saved(), Some(json!({"url": URL, "token": TOKEN})));
}

#[test]
fn flags_work_in_any_order() {
    for (name, args) in [
        (
            "a",
            ["setup", "--agent", "grok", "--url", URL, "--token", TOKEN],
        ),
        (
            "b",
            ["setup", "--token", TOKEN, "--agent", "grok", "--url", URL],
        ),
        (
            "c",
            ["setup", "--url", URL, "--token", TOKEN, "--agent", "grok"],
        ),
    ] {
        let home = Home::new(&format!("order-{name}"), &[]);
        home.ok(&args);
        assert_eq!(home.saved(), Some(json!({"url": URL, "token": TOKEN})));
        assert!(home.installed("grok"), "{args:?}");
        home.ok(&["setup", "--remove", "--agent", "grok"]);
        assert!(!home.installed("grok"));
    }
    let home = Home::new("order-old", &[]);
    let output = home.run_with(&["setup", "--agent", "grok", URL], TOKEN);
    assert!(output.status.success(), "{}", text(&output));
    assert!(home.installed("grok"));
}

#[test]
fn url_only_keeps_the_saved_token_and_warns() {
    let home = Home::new("url-keeps", &[]);
    home.write_config(json!({"url": URL, "token": TOKEN, "nudge": false}));
    let out = home.ok(&["setup", "--url", OTHER_URL]);
    assert!(
        out.contains("cairn: warning:") && out.contains("--token"),
        "{out}"
    );
    assert_eq!(
        home.saved(),
        Some(json!({"url": OTHER_URL, "token": TOKEN, "nudge": false}))
    );
}

#[test]
fn url_only_without_a_saved_token_leaves_it_empty_and_warns() {
    let home = Home::new("url-empty", &[]);
    // A trailing slash and a pasted /cairn-memory are dropped, as for the positional URL.
    let out = home.ok(&["setup", "--url", &format!("{URL}/cairn-memory/")]);
    assert!(
        out.contains("cairn: warning:") && out.contains("--token"),
        "{out}"
    );
    assert_eq!(home.saved(), Some(json!({"url": URL})));
    // A second URL change still has no token to keep.
    let out = home.ok(&["setup", "--url", OTHER_URL]);
    assert!(out.contains("no device token is saved"), "{out}");
    assert_eq!(home.saved(), Some(json!({"url": OTHER_URL})));
    // Setting up an agent later names the token, not the URL that is already saved.
    home.fails(
        &["setup", "--agent", "codex"],
        "cairn setup --token <token>",
    );
}

#[test]
fn token_only_needs_a_saved_url() {
    let home = Home::new("token-only", &[]);
    home.fails(&["setup", "--token", TOKEN], "--url");
    assert_eq!(home.saved(), None);

    home.write_config(json!({"url": URL}));
    home.ok(&["setup", "--token", TOKEN]);
    assert_eq!(home.saved(), Some(json!({"url": URL, "token": TOKEN})));
    home.write_config(json!({"url": URL, "token": "old", "nudge": false}));
    home.ok(&["setup", "--token", TOKEN]);
    assert_eq!(
        home.saved(),
        Some(json!({"url": URL, "token": TOKEN, "nudge": false}))
    );
}

#[test]
fn url_and_token_save_both_without_asking() {
    let home = Home::new("both", &[]);
    let out = home.ok(&["setup", "--url", URL, "--token", TOKEN]);
    assert!(
        !out.contains("warning") && !out.contains("Device token ("),
        "{out}"
    );
    assert_eq!(home.saved(), Some(json!({"url": URL, "token": TOKEN})));
}

#[test]
fn saving_and_setting_up_an_agent_happens_in_one_command() {
    let home = Home::new("save-then-agent", &[]);
    home.write_config(json!({"url": URL, "token": TOKEN}));
    let out = home.ok(&["setup", "--url", OTHER_URL, "--agent", "grok"]);
    assert!(out.contains("Cairn grok integration installed"), "{out}");
    assert_eq!(home.saved().unwrap()["url"], OTHER_URL);
    assert!(home.installed("grok"));
    // The agent is set up even while the token is still missing; the warning says so.
    let bare = Home::new("save-url-agent", &[]);
    let out = bare.ok(&["setup", "--url", URL, "--agent", "grok"]);
    assert!(out.contains("no device token is saved"), "{out}");
    assert!(bare.installed("grok"));
}

#[test]
fn an_agent_alone_uses_the_saved_config() {
    let home = Home::new("agent-alone", &[]);
    home.fails(&["setup", "--agent", "grok"], "not configured");
    home.fails(&["setup", "--agent", "--all", "--yes"], "not configured");
    assert!(!home.installed("grok"));
    let home = home.configured();
    home.ok(&["setup", "--agent", "grok"]);
    assert!(home.installed("grok"));
    assert_eq!(home.saved(), Some(json!({"url": URL, "token": TOKEN})));
}

#[test]
fn the_claude_memory_choice_survives_a_plain_agent_setup() {
    let home = Home::new("keep-memory", &[]).configured();
    let guarded = || {
        let raw = fs::read_to_string(home.dir.join(".claude/settings.json")).unwrap();
        let settings: Value = serde_json::from_str(&raw).unwrap();
        let matcher = &settings["hooks"]["PreToolUse"][0]["matcher"];
        matcher.as_str().unwrap().contains("NotebookEdit")
    };
    home.ok(&["setup", "--agent", "claude"]);
    assert!(guarded());
    home.ok(&["setup", "--keep-native-memory", "--agent", "claude"]);
    assert!(!guarded());
    home.ok(&["setup", "--agent", "claude"]);
    assert!(!guarded(), "a plain setup keeps the opt-out");
}

#[test]
fn argument_errors_come_before_any_change() {
    let home = Home::new("bad-args", &["grok"]).configured();
    let before = home.snapshot();
    let cases: &[(&[&str], &str)] = &[
        (&["setup", "--agent"], "--agent needs a name or --all"),
        (&["setup", "--all"], "--all goes with --agent"),
        (&["setup", "--agent", "grok", "--all"], "not both"),
        (&["setup", "--agent", "codx"], "agent must be one of"),
        (&["setup", "--agent", "codex", "--agent", "grok"], "twice"),
        (&["setup", "--url"], "--url needs a value"),
        (&["setup", "--url", URL, "--url", URL], "twice"),
        (&["setup", "--token"], "--token needs a value"),
        (&["setup", "--token", "--url"], "--token needs a value"),
        (&["setup", URL, "--url", URL], "server URL once"),
        (&["setup", "codex", "--agent", "grok"], "agent once"),
        (&["setup", "--remove"], "--remove needs --agent <name>"),
        (
            &["setup", "--agent", "--all", "--remove"],
            "--remove needs --agent <name>",
        ),
        (
            &["setup", "--agent", "codex", "--gateway"],
            "--gateway applies only to Hermes Agent",
        ),
        (
            &["setup", "--agent", "codex", "--keep-native-memory"],
            "applies only to Claude Code",
        ),
        (
            &[
                "setup",
                "--agent",
                "claude",
                "--remove",
                "--keep-native-memory",
            ],
            "only one of",
        ),
        (&["setup", "--agent", "grok", "--yes"], "--yes applies only"),
        (&["setup", "--url", URL, "--yes"], "--yes applies only"),
        (
            &["setup", "--url", "ftp://example.com"],
            "invalid server URL",
        ),
        (&["setup", "--force"], "unexpected option"),
        (&["setup", URL, URL], "unexpected argument"),
        (
            &["setup", "--token=SECRET"],
            "unexpected option \"--token\"",
        ),
        (
            &["doctor", "--token=SECRET"],
            "unexpected option \"--token\"",
        ),
        // A mistyped flag leaves its value behind; it is never echoed.
        (&["setup", "--tokn", "SECRET"], "unexpected option"),
        (&["setup", "SECRET"], "invalid server URL"),
    ];
    for (args, needle) in cases {
        let out = home.fails(args, needle);
        assert!(
            !out.contains("Device token ("),
            "{args:?} asked first: {out}"
        );
        assert_eq!(home.snapshot(), before, "{args:?} changed something");
    }
}

#[test]
fn without_a_terminal_and_without_yes_nothing_changes() {
    let home = Home::new("no-terminal", &["grok"]).configured();
    let before = home.snapshot();
    for args in [
        &["setup"][..],
        &["setup", "--agent", "--all"],
        &["setup", "--url", OTHER_URL, "--agent", "--all"],
        &["setup", URL, "--agent", "--all"],
    ] {
        let out = home.fails(args, "--yes");
        assert!(out.contains("--agent <name>"), "{out}");
        assert_eq!(home.snapshot(), before, "{args:?}");
    }
}

#[test]
fn yes_sets_up_every_agent_found_and_removes_none() {
    let home = Home::new("yes", &["claude", "codex", "grok"]).configured();
    // Set up earlier; its CLI is not on this PATH any more, so it is left as it is.
    home.ok(&["setup", "--agent", "hermes"]);
    let out = home.ok(&["setup", "--agent", "--all", "--yes"]);
    for agent in ["claude", "codex", "grok", "hermes"] {
        assert!(home.installed(agent), "{agent}: {out}");
    }
    for agent in ["opencode", "antigravity"] {
        assert!(!home.installed(agent), "{agent}: {out}");
    }
    for line in [
        "Cairn claude integration installed",
        "Cairn codex integration installed",
        "Cairn grok integration installed",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(out.contains("/hooks in Codex"), "{out}");
    assert!(out.contains("CAIRN_SESSION_ORIGIN=automation"), "{out}");
    assert!(out.contains("hermes: left as is"), "{out}");
    assert!(!out.contains("removed"), "{out}");
}

#[test]
fn one_agent_failing_does_not_stop_the_others() {
    let home = Home::new("one-fails", &["claude", "codex:broken", "grok"]).configured();
    let out = home.fails(
        &["setup", "--yes", "--agent", "--all"],
        "1 agent failed: codex",
    );
    assert!(
        out.contains("codex: ") && out.contains("codex MCP command failed"),
        "{out}"
    );
    assert!(home.installed("claude") && home.installed("grok"), "{out}");
    assert!(!home.installed("codex"));
}

#[test]
fn guided_yes_uses_the_saved_config_or_names_what_is_missing() {
    let home = Home::new("guided-yes", &["grok"]);
    let before = home.snapshot();
    home.fails(&["setup", "--yes"], "--url <server-url> --token <token>");
    assert_eq!(home.snapshot(), before);
    let home = home.configured();
    home.ok(&["setup", "--yes"]);
    assert!(home.installed("grok"));
}

#[test]
fn a_machine_with_no_agent_says_so() {
    let home = Home::new("no-agent", &[]).configured();
    let out = home.ok(&["setup", "--yes"]);
    assert!(out.contains("No supported agent found"), "{out}");
    assert!(out.contains("--agent <name>"), "{out}");
}

#[test]
fn doctor_asks_for_setup_only_where_the_agent_cli_is_found() {
    let home = Home::new("doctor", &[]).configured();
    for folder in [".grok", ".claude", ".codex"] {
        fs::create_dir_all(home.dir.join(folder)).unwrap();
    }
    let report = |home: &Home| text(&home.run(&["doctor"]));
    let out = report(&home);
    assert!(!out.contains("has no Cairn"), "{out}");
    home.cli("grok", b"#!/bin/sh\n");
    let out = report(&home);
    assert!(out.contains("grok has no Cairn MCP entry"), "{out}");
    assert!(!out.contains("claude has no"), "{out}");
    // Set up, then the CLI is gone: what is installed is still checked.
    home.ok(&["setup", "--agent", "grok"]);
    fs::remove_file(home.dir.join("bin/grok")).unwrap();
    let out = report(&home);
    assert!(out.contains("grok MCP entry present"), "{out}");
}

const COMMANDS: [&str; 15] = [
    "setup", "init", "import", "fixes", "doctor", "mcp", "outbox", "hook", "update", "version",
    "search", "get", "save", "feedback", "forget",
];

#[test]
fn every_command_has_a_help_page() {
    let home = Home::new("help", &[]);
    let main = home.ok(&["--help"]);
    assert!(
        main.contains("Usage:") && main.contains("cairn help <command>"),
        "{main}"
    );
    assert_eq!(home.ok(&["-h"]), main);
    assert_eq!(home.ok(&["help"]), main);
    for name in COMMANDS {
        let page = home.ok(&[name, "--help"]);
        assert!(page.contains(&format!("cairn {name}")), "{name}: {page}");
        assert!(page.contains("Examples:"), "{name}: {page}");
        assert!(
            !page.contains("cairn help <command>"),
            "{name} shows the main page: {page}"
        );
        assert_eq!(home.ok(&[name, "-h"]), page, "{name} -h");
        assert_eq!(home.ok(&["help", name]), page, "help {name}");
    }
    assert_eq!(
        home.ok(&["--version", "--help"]),
        home.ok(&["version", "--help"])
    );
    // A command page says what each of its options does.
    let setup = home.ok(&["setup", "--help"]);
    assert!(
        setup.contains("--url <server-url>") && setup.contains("Save the server URL only."),
        "{setup}"
    );
    assert!(!setup.contains("The token is not asked for"), "{setup}");
}

#[test]
fn option_help_describes_that_option() {
    let home = Home::new("option-help", &[]);
    for (command, option) in [
        ("setup", "--agent"),
        ("setup", "--all"),
        ("setup", "--url"),
        ("setup", "--token"),
        ("setup", "--remove"),
        ("setup", "--gateway"),
        ("setup", "--keep-native-memory"),
        ("setup", "--yes"),
        ("init", "--yes"),
        ("init", "--about"),
        ("import", "--yes"),
        ("update", "--check"),
        ("search", "--kind"),
        ("search", "--limit"),
        ("get", "--detail"),
    ] {
        let page = home.ok(&[command, option, "--help"]);
        assert!(
            page.starts_with(&format!("cairn {command} {option}")),
            "{command} {option}: {page}"
        );
        assert_eq!(home.ok(&["help", command, option]), page);
    }
    let token = home.ok(&["setup", "--token", "--help"]);
    assert!(
        token.contains("shell history") && token.contains("hidden"),
        "{token}"
    );
    // The value given to a flag does not change which page is shown, and is not printed.
    assert_eq!(home.ok(&["setup", "--token", "SECRET", "--help"]), token);
    assert_eq!(
        home.ok(&["setup", "--agent", "codex", "-h"]),
        home.ok(&["setup", "--agent", "--help"])
    );
}

#[test]
fn help_changes_nothing_and_asks_nothing() {
    let home = Home::new("help-quiet", &["grok"]).configured();
    let before = home.snapshot();
    for args in [
        &["setup", "--url", OTHER_URL, "--token", "SECRET", "--help"][..],
        &["setup", OTHER_URL, "--agent", "grok", "--help"],
        &["setup", "--agent", "--all", "--yes", "-h"],
        &["init", "--about", "text", "--help"],
        &["save", "--help"],
    ] {
        home.ok(args);
        assert_eq!(home.snapshot(), before, "{args:?}");
    }
}
