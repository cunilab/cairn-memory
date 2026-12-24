//! `cairn setup` options, the flows that need no terminal and the per-command help: the real
//! binary against a temporary home with stand-in agent CLIs. The checklist itself is in
//! `setup_checklist.rs`. Nothing here needs a server.

mod common;

use common::home::{Home, TOKEN, URL, text};
use serde_json::{Value, json};
use std::fs;

const OTHER_URL: &str = "http://127.0.0.1:10";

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
    home.write_config(json!({"url": URL, "token": "old", "nudge": false, "note": "mine"}));
    home.ok(&["setup", "--token", TOKEN]);
    let kept = json!({"url": URL, "token": TOKEN, "nudge": false, "note": "mine"});
    assert_eq!(home.saved(), Some(kept.clone()));
    home.fails(&["setup", "--token", "  "], "device token is empty");
    assert_eq!(home.saved(), Some(kept));
    // A file that holds no object is replaced when both are given.
    home.write_config(json!(["not", "a", "config"]));
    home.fails(&["setup", "--token", TOKEN], "--url");
    home.ok(&["setup", "--url", URL, "--token", TOKEN]);
    assert_eq!(home.saved(), Some(json!({"url": URL, "token": TOKEN})));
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
    // Without a token no agent is set up: Claude's memory guard would block its own memory while
    // Cairn cannot save either. The URL is still saved, and removing needs no token.
    let bare = Home::new("save-url-agent", &["grok"]);
    for args in [
        &["setup", "--url", URL, "--agent", "grok"][..],
        &["setup", "--url", URL, "--agent", "--all", "--yes"],
    ] {
        let out = bare.fails(
            args,
            "no device token is saved; run `cairn setup --token <token>`",
        );
        assert_eq!(bare.saved(), Some(json!({"url": URL})), "{out}");
        assert!(!bare.installed("grok"), "{out}");
    }
    bare.ok(&["setup", "--url", OTHER_URL, "--agent", "grok", "--remove"]);
    assert_eq!(bare.saved(), Some(json!({"url": OTHER_URL})));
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
            "write --token <value>, without =",
        ),
        (&["setup", "--url=SECRET"], "write --url <value>, without ="),
        (
            &["setup", "--agent=SECRET"],
            "write --agent <value>, without =",
        ),
        (
            &["setup", "--force=SECRET"],
            "unexpected option \"--force\"",
        ),
        (
            &["search", "--token=SECRET"],
            "unexpected option \"--token\"",
        ),
        (
            &["hook", "Stop", "--token=SECRET"],
            "unexpected hook option \"--token\"",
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

/// Codex set up, then its command uninstalled; `config.toml` replaced with `config`.
fn codex_without_its_command(name: &str, config: &str) -> Home {
    let home = Home::new(name, &["codex"]).configured();
    home.ok(&["setup", "--agent", "codex"]);
    fs::remove_file(home.dir.join("bin/codex")).unwrap();
    fs::write(home.dir.join(".codex/config.toml"), config).unwrap();
    home
}

const CODEX_ENTRY: &str = r#"[mcp_servers.cairn]
command = "/old/cairn"
args = ["mcp"]
default_tools_approval_mode = "approve"

[mcp_servers.cairn.env]
CAIRN_SETUP_MANAGED = "1"
"#;

#[test]
fn removing_codex_without_its_command_takes_out_only_cairns_entry() {
    let kept = [
        "# my settings",
        "model = \"x\"",
        "# model = \"old\"",
        "# above the cairn entry",
        "# another server",
        "[mcp_servers.other]",
        "command = \"other\" # stays",
    ];
    let config = format!(
        "{}\n{}\n{}\n\n{}\n{CODEX_ENTRY}\n{}\n{}\n{}\n",
        kept[0], kept[1], kept[2], kept[3], kept[4], kept[5], kept[6]
    );
    let home = codex_without_its_command("codex-gone", &config);
    let out = home.ok(&["setup", "--agent", "codex", "--remove"]);
    assert!(!out.contains("not removed"), "{out}");
    assert!(!home.installed("codex"), "{out}");
    let after = fs::read_to_string(home.dir.join(".codex/config.toml")).unwrap();
    assert!(!after.contains("mcp_servers.cairn"), "{after}");
    assert!(!after.contains("CAIRN_SETUP_MANAGED"), "{after}");
    for line in kept {
        assert!(after.contains(line), "{line:?} is gone:\n{after}");
    }

    // Nothing but Cairn's entry: the file goes, as after `codex mcp remove`.
    let only = codex_without_its_command("codex-gone-only", CODEX_ENTRY);
    only.ok(&["setup", "--agent", "codex", "--remove"]);
    assert!(!only.dir.join(".codex/config.toml").exists());
}

/// Only Cairn's lines go, however the entry is written: comments above them, other entries and the
/// file's line endings stay as they are.
#[test]
fn removing_codex_without_its_command_keeps_every_other_byte() {
    let header = r#"# my settings
model = "x"

# above the cairn entry
[mcp_servers.cairn]
command = "/old/cairn"
args = ["mcp"]

[mcp_servers.cairn.env]
CAIRN_SETUP_MANAGED = "1"

# another server
[mcp_servers.other]
command = "other" # stays
"#;
    let header_left = r#"# my settings
model = "x"

# above the cairn entry

# another server
[mcp_servers.other]
command = "other" # stays
"#;
    // A sub-table of the entry may follow another server.
    let split = r#"# above the cairn entry
[mcp_servers.cairn]
command = "/old/cairn"

[mcp_servers.other]
command = "other" # stays
# above the cairn env
[mcp_servers.cairn.env]
CAIRN_SETUP_MANAGED = "1"
"#;
    let split_left = r#"# above the cairn entry

[mcp_servers.other]
command = "other" # stays
# above the cairn env
"#;
    let inline = r#"[mcp_servers]
# above the cairn entry
cairn = { command = "/old/cairn", args = ["mcp"], env = { CAIRN_SETUP_MANAGED = "1" } }
other = { command = "other" } # stays
"#;
    let inline_left = r#"[mcp_servers]
# above the cairn entry
other = { command = "other" } # stays
"#;
    let dotted = r#"[mcp_servers]
# above the cairn entry
cairn.command = "/old/cairn"
cairn.args = [
  "mcp",
]
cairn.env.CAIRN_SETUP_MANAGED = "1"
other.command = "other" # stays
"#;
    let dotted_left = r#"[mcp_servers]
# above the cairn entry
other.command = "other" # stays
"#;
    // All servers on one line: there is no line of Cairn's own to take out.
    let one_line = r#"# above
mcp_servers = { cairn = { env = { CAIRN_SETUP_MANAGED = "1" } }, other = { command = "other" } }
model = "x" # stays
"#;
    let one_line_left = r#"# above
mcp_servers = { other = { command = "other" } }
model = "x" # stays
"#;
    let marked = "\u{feff}[mcp_servers.cairn.env]\nCAIRN_SETUP_MANAGED = \"1\"\n\n[other]\n";
    for (name, before, left) in [
        ("header", header, header_left),
        ("split", split, split_left),
        ("inline", inline, inline_left),
        ("dotted", dotted, dotted_left),
        ("one-line", one_line, one_line_left),
        ("byte-order-mark", marked, "\u{feff}\n[other]\n"),
    ] {
        for (ending, kind) in [("\n", "lf"), ("\r\n", "crlf")] {
            let home = codex_without_its_command(
                &format!("codex-gone-{name}-{kind}"),
                &before.replace('\n', ending),
            );
            home.ok(&["setup", "--agent", "codex", "--remove"]);
            let config = home.dir.join(".codex/config.toml");
            assert_eq!(
                fs::read_to_string(config).unwrap(),
                left.replace('\n', ending),
                "{name} {kind}"
            );
        }
    }
}

#[test]
fn removing_codex_without_its_command_leaves_an_entry_that_is_not_cairns() {
    let mine = "[mcp_servers.cairn]\ncommand = \"mine\"\n";
    let home = codex_without_its_command("codex-gone-mine", mine);
    // Setup also records the hook paths under the state folder; only Codex's files matter here.
    let codex_files = || {
        let mut files = home.snapshot();
        files.retain(|(path, _)| path.starts_with(home.dir.join(".codex")));
        files
    };
    let before = codex_files();
    home.fails(
        &["setup", "--agent", "codex", "--remove"],
        "an unmarked cairn MCP entry exists",
    );
    assert_eq!(codex_files(), before);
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
    let token_text = token.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        token_text.contains("shell history")
            && token_text.contains("hidden input on macOS and Linux"),
        "{token}"
    );
    let all = home.ok(&["setup", "--all", "--help"]);
    assert!(
        all.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .contains("An agent that is not found and not set up cannot be ticked."),
        "{all}"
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
