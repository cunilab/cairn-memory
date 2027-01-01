//! `cairn setup --agent`: the real binary against a temporary home, with shell stand-ins for the
//! native `codex` and `opencode` CLIs. No test needs Python or a server.

mod common;

use common::{command, temp_dir, with_stdin};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::process::Output;

const EXE: &str = env!("CARGO_BIN_EXE_cairn");
const SECRET: &str = "device-secret-value";

struct Home {
    dir: PathBuf,
    path: std::ffi::OsString,
}

impl Home {
    /// `with_cli`: `codex` and `opencode` stand-ins come first on `PATH`; otherwise `PATH` holds
    /// an empty folder only.
    fn new(name: &str, with_cli: bool) -> Self {
        let dir = temp_dir(&format!("setup-{name}"));
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        if with_cli {
            for cli in ["codex", "opencode"] {
                let file = bin.join(cli);
                fs::write(&file, include_bytes!("fixtures/native_mcp.sh")).unwrap();
                #[cfg(unix)]
                fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                    .unwrap();
            }
        }
        Self {
            path: bin.into_os_string(),
            dir,
        }
    }

    fn config(&self) -> PathBuf {
        self.dir.join(".config/cairn/config.json")
    }

    fn doctor(&self) -> std::process::Command {
        let mut cmd = command(&self.dir.join(".config"));
        cmd.env("HOME", &self.dir)
            .env("USERPROFILE", &self.dir)
            .current_dir(&self.dir)
            .arg("doctor");
        cmd
    }

    fn setup(&self, agent: &str, remove: bool) -> Output {
        let mut cmd = self.command(agent, remove);
        cmd.env("CLAUDE_CONFIG_DIR", self.dir.join(".claude"));
        with_stdin(&mut cmd, SECRET)
    }

    /// Like `setup`, but without `CLAUDE_CONFIG_DIR`: Claude's files are the default
    /// `~/.claude/settings.json` and `~/.claude.json`.
    fn setup_default_claude(&self, remove: bool) -> Output {
        let mut cmd = self.command("claude", remove);
        cmd.env_remove("CLAUDE_CONFIG_DIR");
        with_stdin(&mut cmd, SECRET)
    }

    fn command(&self, agent: &str, remove: bool) -> std::process::Command {
        let mut cmd = command(&self.dir.join(".config"));
        cmd.env("HOME", &self.dir)
            .env("USERPROFILE", &self.dir)
            .env("PATH", &self.path)
            .env("CODEX_HOME", self.dir.join(".codex"))
            .args(["setup", "http://127.0.0.1:9", "--agent", agent]);
        if remove {
            cmd.arg("--remove");
        }
        cmd
    }

    fn ok(&self, agent: &str, remove: bool) {
        let output = self.setup(agent, remove);
        assert!(
            output.status.success(),
            "{agent}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn err(&self, agent: &str, needle: &str) {
        let output = self.setup(agent, false);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains(needle),
            "{stderr}"
        );
    }

    fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.dir.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn json(&self, relative: &str) -> Value {
        serde_json::from_str(&fs::read_to_string(self.dir.join(relative)).unwrap()).unwrap()
    }

    /// Every file under `relative`, by path, for before/after comparison.
    fn snapshot(&self, relative: &str) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = Vec::new();
        let mut stack = vec![self.dir.join(relative)];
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

fn command_of(entry: &Value) -> &str {
    entry["hooks"][0]["command"].as_str().unwrap()
}

fn expected(event: &str, agent: &str, home: &Home) -> String {
    format!(
        "{EXE} hook {event} --agent {agent} --config {} --cairn-managed",
        home.config().display()
    )
}

#[test]
fn grok_setup_round_trips_config_hooks_and_instructions() {
    let home = Home::new("grok", false);
    let original = concat!(
        "# Keep this comment\n",
        "[permission]\nallow = [\"Read\"]\ndeny = [\"Bash(rm *)\"]\n",
        "[mcp_servers.other]\ncommand = \"user-mcp\"\n",
    );
    let config = home.write(".grok/config.toml", original);
    let hooks = home.write(".grok/hooks/user.json", r#"{"hooks":{"Stop":[]}}"#);
    let instructions = home.write(".grok/AGENTS.md", "Grok user instructions\n");
    home.ok("grok", false);

    let read_config = || fs::read_to_string(&config).unwrap();
    let installed = read_config().parse::<toml_edit::DocumentMut>().unwrap();
    let server = &installed["mcp_servers"]["cairn"];
    assert_eq!(server["command"].as_str(), Some(EXE));
    assert_eq!(server["args"][0].as_str(), Some("mcp"));
    assert_eq!(server["env"]["CAIRN_SETUP_MANAGED"].as_str(), Some("1"));
    assert_eq!(
        server["env"]["XDG_CONFIG_HOME"].as_str(),
        home.dir.join(".config").to_str()
    );
    let allow = installed["permission"]["allow"].as_array().unwrap();
    assert_eq!(
        allow
            .iter()
            .filter_map(toml_edit::Value::as_str)
            .collect::<Vec<_>>(),
        ["Read", "MCPTool(cairn__*)"]
    );
    let installed = home.json(".grok/hooks/cairn.json");
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "Stop",
        "PreCompact",
        "SessionEnd",
    ] {
        assert_eq!(
            command_of(&installed["hooks"][event][0]),
            expected(event, "grok", &home)
        );
    }
    assert!(
        fs::read_to_string(&instructions)
            .unwrap()
            .contains(cairn_client::tools::instructions())
    );
    check_existing_setup(&home, "grok", ".grok");
    assert_eq!(read_config().trim_end(), original.trim_end());
    assert_eq!(
        fs::read_to_string(hooks).unwrap(),
        r#"{"hooks":{"Stop":[]}}"#
    );
    assert_eq!(
        fs::read_to_string(instructions).unwrap(),
        "Grok user instructions\n"
    );
    assert!(!home.dir.join(".grok/hooks/cairn.json").exists());
}

#[test]
fn antigravity_setup_round_trips_config_hooks_and_instructions() {
    let home = Home::new("antigravity", false);
    let mcp = ".gemini/config/mcp_config.json";
    let hooks = ".gemini/config/hooks.json";
    let settings = ".gemini/antigravity-cli/settings.json";
    let user_mcp = json!({"mcpServers": {"other": {"command": "user-mcp", "disabled": true}}});
    let user_hooks = json!({"user-hook": {"Stop": [{"command": "user-hook"}]}});
    let user_settings = json!({"toolPermission": "request-review", "permissions": {
        "allow": ["mcp(other/*)"], "deny": ["mcp(cairn/memory_forget)"]
    }});
    home.write(mcp, &user_mcp.to_string());
    home.write(hooks, &user_hooks.to_string());
    home.write(settings, &user_settings.to_string());
    let rules = home.write(
        ".gemini/config/AGENTS.md",
        "Antigravity user instructions\n",
    );
    home.ok("antigravity", false);

    let server = &home.json(mcp)["mcpServers"]["cairn"];
    assert_eq!(server["command"], EXE);
    assert_eq!(server["args"], json!(["mcp"]));
    assert_eq!(server["env"]["CAIRN_SETUP_MANAGED"], "1");
    assert_eq!(
        server["env"]["XDG_CONFIG_HOME"],
        json!(home.dir.join(".config"))
    );
    assert_eq!(
        home.json(settings)["permissions"],
        json!({
            "allow": ["mcp(other/*)", "mcp(cairn/*)"], "deny": ["mcp(cairn/memory_forget)"]
        })
    );
    let installed = home.json(hooks);
    for event in ["SessionStart", "PreInvocation", "Stop"] {
        assert_eq!(
            installed["cairn"][event][0]["command"],
            expected(event, "antigravity", &home)
        );
    }
    for event in ["PreToolUse", "PostToolUse"] {
        assert_eq!(
            command_of(&installed["cairn"][event][0]),
            expected(event, "antigravity", &home)
        );
    }
    assert_eq!(
        installed["cairn"]["PreToolUse"][0]["matcher"],
        "^run_command$"
    );
    assert!(
        fs::read_to_string(&rules)
            .unwrap()
            .contains(cairn_client::tools::instructions())
    );
    check_existing_setup(&home, "antigravity", ".gemini");
    assert_eq!(home.json(mcp), user_mcp);
    assert_eq!(home.json(hooks), user_hooks);
    assert_eq!(home.json(settings), user_settings);
    assert_eq!(
        fs::read_to_string(rules).unwrap(),
        "Antigravity user instructions\n"
    );
}

#[test]
fn hermes_setup_preserves_existing_settings_and_removes_only_cairn() {
    let home = Home::new("hermes", false);
    let original = "+model: test-model
approvals:
  mode: manual
plugins:
  enabled: [code-review]
  disabled: [scheduler]
mcp_servers:
  other:
    command: other
    trust: untrusted
";
    let config = home.write(".hermes/config.yaml", original);
    let soul = home.write(".hermes/SOUL.md", "User personality\n");
    let other = home.write(
        ".hermes/plugins/code-review/plugin.yaml",
        "name: code-review\n",
    );
    let load = || yaml_serde::from_str::<Value>(&fs::read_to_string(&config).unwrap()).unwrap();
    let initial = load();
    home.ok("hermes", false);
    let mut installed = load();
    // Cairn's provider tools replace the MCP entry; the plugin settings hold what remove needs.
    assert!(installed["mcp_servers"]["cairn"].is_null());
    assert_eq!(installed["memory"], json!({"provider": "cairn-memory"}));
    assert_eq!(
        installed["plugins"]["entries"]["cairn-memory"]["settings"],
        json!({"CAIRN_SETUP_PLUGIN_ENABLED": true, "previous_memory_provider": []})
    );
    assert_eq!(
        installed["plugins"]["enabled"],
        json!(["code-review", "cairn-memory"])
    );
    let object = installed.as_object_mut().unwrap();
    object.remove("memory");
    object["plugins"].as_object_mut().unwrap().remove("entries");
    installed["plugins"]["enabled"] = json!(["code-review"]);
    assert_eq!(installed, initial);
    assert!(
        fs::read_to_string(&soul)
            .unwrap()
            .contains("<!-- cairn:begin -->")
    );
    let plugin = home.dir.join(".hermes/plugins/cairn-memory");
    let script = fs::read_to_string(plugin.join("__init__.py")).unwrap();
    assert!(script.contains(EXE));
    assert!(script.contains("register_memory_provider") && script.contains("GATEWAY = False"));
    let manifest = fs::read_to_string(plugin.join("plugin.yaml")).unwrap();
    // Without an explicit kind, Hermes would load a provider file only as the memory provider.
    assert!(manifest.contains("\nkind: standalone\n"));
    for event in [
        "post_tool_call",
        "transform_tool_result",
        "on_session_end",
        "on_session_finalize",
    ] {
        assert!(manifest.contains(event), "{event}");
        assert!(script.contains(event), "{event}");
    }
    for event in ["pre_tool_call", "pre_llm_call", "post_llm_call"] {
        assert!(!manifest.contains(event), "{event}");
    }
    assert!(!home.snapshot(".hermes").iter().any(|(_, text)| {
        text.windows(SECRET.len())
            .any(|part| part == SECRET.as_bytes())
    }));

    check_existing_setup(&home, "hermes", ".hermes");
    assert_eq!(load(), initial);
    assert_eq!(fs::read_to_string(&soul).unwrap(), "User personality\n");
    assert_eq!(fs::read_to_string(&other).unwrap(), "name: code-review\n");
    assert!(!plugin.join("__init__.py").exists());
    assert!(!plugin.join("plugin.yaml").exists());
}

#[test]
fn hermes_provider_replaces_the_previous_provider_and_remove_restores_it() {
    let home = Home::new("hermes-provider", false);
    let profile = home.dir.join("profile");
    let config = profile.join("config.yaml");
    let run = |remove| {
        let mut cmd = home.command("hermes", remove);
        cmd.env("HERMES_HOME", &profile);
        let output = with_stdin(&mut cmd, SECRET);
        assert!(output.status.success(), "{output:?}");
    };
    let yaml = || yaml_serde::from_str::<Value>(&fs::read_to_string(&config).unwrap()).unwrap();
    let without_plugins = |mut value: Value| {
        value.as_object_mut().unwrap().remove("plugins");
        value
    };
    fs::create_dir_all(&profile).unwrap();
    for previous in [
        "memory:\n  provider: honcho\n  memory_enabled: true\n  user_profile_enabled: false\n",
        "memory:\n  provider: none\n",
        "memory:\n  provider: ''\n",
        "memory:\n  provider: null\n",
        "model: test-model\n",
    ] {
        fs::write(&config, previous).unwrap();
        let original = yaml();
        run(false);
        let installed = yaml();
        assert_eq!(
            installed["memory"]["provider"], "cairn-memory",
            "{previous}"
        );
        for flag in ["memory_enabled", "user_profile_enabled"] {
            assert_eq!(
                installed["memory"][flag], original["memory"][flag],
                "{previous}"
            );
        }
        let before = home.snapshot("profile");
        run(false);
        assert_eq!(home.snapshot("profile"), before, "setup is idempotent");
        run(true);
        assert_eq!(without_plugins(yaml()), original, "{previous}");
    }

    // A provider the person picked after setup stays on removal.
    fs::write(&config, "memory:\n  provider: honcho\n").unwrap();
    run(false);
    let mut changed = yaml();
    changed["memory"]["provider"] = json!("mem0");
    fs::write(&config, yaml_serde::to_string(&changed).unwrap()).unwrap();
    run(true);
    assert_eq!(yaml()["memory"], json!({"provider": "mem0"}));

    // An install from before the provider: its managed MCP entry goes, plugin ownership stays.
    fs::write(
        &config,
        "plugins:\n  enabled: [cairn-memory]\nmcp_servers:\n  cairn:\n    command: cairn\n    env:\n      CAIRN_SETUP_MANAGED: '1'\n      CAIRN_SETUP_PLUGIN_ENABLED: '1'\n  other:\n    command: other\n",
    )
    .unwrap();
    run(false);
    let migrated = yaml();
    assert_eq!(
        migrated["mcp_servers"],
        json!({"other": {"command": "other"}})
    );
    assert_eq!(
        migrated["plugins"]["entries"]["cairn-memory"]["settings"]["CAIRN_SETUP_PLUGIN_ENABLED"],
        true
    );
    run(true);
    assert_eq!(
        yaml(),
        json!({"plugins": {"enabled": []}, "mcp_servers": {"other": {"command": "other"}}})
    );
}

#[test]
fn hermes_setup_and_doctor_warn_about_old_or_unknown_hermes() {
    let home = Home::new("hermes-version", false);
    let root = home.dir.join("hermes root");
    let profile = root.join("profiles/work");
    let setup = || {
        let mut cmd = home.command("hermes", false);
        cmd.env("HERMES_HOME", &profile);
        let output = with_stdin(&mut cmd, SECRET);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let doctor = || {
        let output = home.doctor().env("HERMES_HOME", &profile).output().unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    let lost = "Cairn needs Hermes v2026.4.23 or newer; older Hermes never delivers command warnings or failed-command recall, and gateway chat memory is off";

    let unknown = setup();
    assert!(
        unknown.contains(&format!("cairn: warning: Hermes version unknown (no hermes-agent/hermes_cli/__init__.py found). {lost}.")),
        "{unknown}"
    );
    assert!(doctor().contains("warn  hermes  Hermes version unknown"));

    // The installer's checkout sits next to the profiles folder.
    let stamp = root.join("hermes-agent/hermes_cli/__init__.py");
    fs::create_dir_all(stamp.parent().unwrap()).unwrap();
    fs::write(
        &stamp,
        "import sys\n\n__version__ = \"0.10.0\"\n__release_date__ = \"2026.4.16\"\n",
    )
    .unwrap();
    let old = setup();
    assert!(
        old.contains(&format!(
            "cairn: warning: Hermes v2026.4.16 found. {lost}. Run hermes update."
        )),
        "{old}"
    );
    assert!(doctor().contains(&format!("warn  hermes  Hermes v2026.4.16 found. {lost}.")));

    for current in ["2026.4.23", "2026.9.24", "2027.1.2"] {
        fs::write(&stamp, format!("__release_date__ = \"{current}\"\n")).unwrap();
        assert!(!setup().contains("warning"), "{current}");
        assert!(!doctor().contains("warn  hermes"), "{current}");
    }
    fs::write(&stamp, "__release_date__ = \"unreleased\"\n").unwrap();
    assert!(setup().contains("Hermes version unknown"));
}

#[test]
fn remove_leaves_no_empty_files_or_plugin_folders_behind() {
    // (agent, instruction file, files and folders setup creates that removal deletes)
    let agents = [
        (
            "hermes",
            ".hermes/SOUL.md",
            &[".hermes/plugins/cairn-memory", ".hermes/plugins"][..],
        ),
        (
            "grok",
            ".grok/AGENTS.md",
            &[".grok/hooks/cairn.json", ".grok/config.toml", ".grok"][..],
        ),
        (
            "antigravity",
            ".gemini/config/AGENTS.md",
            &[
                ".gemini/config/mcp_config.json",
                ".gemini/config/hooks.json",
                ".gemini/antigravity-cli/settings.json",
                ".gemini",
            ][..],
        ),
        ("claude", ".claude/CLAUDE.md", &[".claude.json"][..]),
        (
            "codex",
            ".codex/AGENTS.md",
            &[".codex/config.toml", ".codex/hooks.json", ".codex"][..],
        ),
        (
            "opencode",
            ".config/opencode/AGENTS.md",
            &[".config/opencode/plugins"][..],
        ),
    ];
    for (agent, instructions, created) in agents {
        // Created by setup: removal deletes it.
        let home = Home::new(&format!("leftovers-{agent}"), true);
        home.ok(agent, false);
        if agent == "hermes" {
            // Hermes's Python writes this when it loads the plugin.
            home.write(
                ".hermes/plugins/cairn-memory/__pycache__/__init__.cpython-314.pyc",
                "bytecode",
            );
        }
        assert!(home.dir.join(instructions).exists(), "{agent}");
        home.ok(agent, true);
        for path in std::iter::once(instructions).chain(created.iter().copied()) {
            assert!(!home.dir.join(path).exists(), "{agent} left {path}");
        }

        // Empty before setup: removal deletes it, since an empty instruction file carries nothing.
        let home = Home::new(&format!("leftovers-empty-{agent}"), true);
        home.write(instructions, "");
        home.ok(agent, false);
        home.ok(agent, true);
        assert!(!home.dir.join(instructions).exists(), "{agent}");

        // User content keeps the file, byte for byte.
        let home = Home::new(&format!("leftovers-user-{agent}"), true);
        let file = home.write(instructions, "User instructions\n\n");
        home.ok(agent, false);
        home.ok(agent, true);
        assert_eq!(
            fs::read_to_string(file).unwrap(),
            "User instructions\n\n",
            "{agent}"
        );

        // An empty file Cairn never touched stays: remove changes nothing it did not write.
        let home = Home::new(&format!("leftovers-untouched-{agent}"), true);
        let file = home.write(instructions, "  \n");
        home.ok(agent, true);
        assert_eq!(fs::read_to_string(file).unwrap(), "  \n", "{agent}");
    }

    // Host configs that still hold anything after removal stay: other keys, even empty ones, or
    // what setup keeps by design (Claude's permissions container, Hermes's plugins list,
    // OpenCode's mcp.servers from its CLI).
    let kept = [
        ("hermes", ".hermes/config.yaml", None),
        ("claude", ".claude/settings.json", None),
        ("opencode", ".config/opencode/opencode.json", None),
        ("claude", ".claude.json", Some("{\"theme\": {}}\n")),
        ("claude", ".claude/settings.json", Some("{\"env\": {}}\n")),
        (
            "antigravity",
            ".gemini/config/mcp_config.json",
            Some("{\"other\": {}}\n"),
        ),
        (
            "antigravity",
            ".gemini/config/hooks.json",
            Some("{\"user-hooks\": {}}\n"),
        ),
        (
            "antigravity",
            ".gemini/antigravity-cli/settings.json",
            Some("{\"theme\": \"dark\"}\n"),
        ),
        ("grok", ".grok/config.toml", Some("model = \"grok-test\"\n")),
        (
            "codex",
            ".codex/config.toml",
            Some("model = \"codex-test\"\n"),
        ),
        ("hermes", ".hermes/config.yaml", Some("model: test-model\n")),
    ];
    for (index, (agent, path, original)) in kept.into_iter().enumerate() {
        let home = Home::new(&format!("kept-{index}-{agent}"), true);
        if let Some(original) = original {
            home.write(path, original);
        }
        home.ok(agent, false);
        home.ok(agent, true);
        let after = fs::read_to_string(home.dir.join(path))
            .unwrap_or_else(|_| panic!("{agent} deleted {path}"));
        if let Some(original) = original {
            let key = original
                .split(['"', ' ', ':'])
                .find(|part| part.len() > 1)
                .unwrap();
            assert!(after.contains(key), "{agent} {path}: {after}");
        }
    }

    // A plugin folder holding the user's own file stays with that file.
    let home = Home::new("leftovers-plugin-user-file", false);
    home.ok("hermes", false);
    let note = home.write(".hermes/plugins/cairn-memory/notes.txt", "mine\n");
    let cache = ".hermes/plugins/cairn-memory/__pycache__";
    home.write(&format!("{cache}/__init__.cpython-314.pyc"), "bytecode");
    let user_cache = home.write(&format!("{cache}/notes.cpython-314.pyc"), "mine");
    home.ok("hermes", true);
    assert_eq!(fs::read_to_string(note).unwrap(), "mine\n");
    assert_eq!(fs::read_to_string(user_cache).unwrap(), "mine");
    assert!(
        !home
            .dir
            .join(cache)
            .join("__init__.cpython-314.pyc")
            .exists()
    );
    assert!(
        !home
            .dir
            .join(".hermes/plugins/cairn-memory/__init__.py")
            .exists()
    );
}

/// Git on Windows checks files out with CRLF, and setup embeds the plugin files as they are, so
/// a Windows build writes them with CRLF. They are still Cairn's to update and remove.
#[test]
fn plugin_files_written_with_crlf_are_still_cairns() {
    let agents = [
        (
            "hermes",
            &[
                ".hermes/plugins/cairn-memory/__init__.py",
                ".hermes/plugins/cairn-memory/plugin.yaml",
            ][..],
        ),
        ("opencode", &[".config/opencode/plugins/cairn/index.js"][..]),
    ];
    for (agent, files) in agents {
        let home = Home::new(&format!("crlf-{agent}"), true);
        home.ok(agent, false);
        let read = |file: &str| fs::read_to_string(home.dir.join(file)).unwrap();
        let installed: Vec<String> = files.iter().map(|file| read(file)).collect();
        let to_crlf = || {
            for (file, text) in files.iter().zip(&installed) {
                home.write(file, &text.replace('\n', "\r\n"));
            }
        };

        to_crlf();
        home.ok(agent, false);
        for (file, text) in files.iter().zip(&installed) {
            assert_eq!(&read(file), text, "{file}");
        }

        to_crlf();
        home.ok(agent, true);
        for file in files {
            assert!(!home.dir.join(file).exists(), "{file}");
        }
    }
}

/// Only a Windows setup writes `commandWindows`. A handler that has one is still Cairn's: it is
/// replaced, not doubled, and removed.
#[cfg(unix)]
#[test]
fn a_codex_handler_with_a_windows_command_is_replaced_and_removed() {
    let home = Home::new("codex-windows", true);
    home.ok("codex", false);
    let path = ".codex/hooks.json";
    let installed = fs::read_to_string(home.dir.join(path)).unwrap();
    assert!(!installed.contains("commandWindows"), "{installed}");
    let written_on_windows = installed.replace(
        "\"timeout\"",
        "\"commandWindows\": \"cairn.exe hook\", \"timeout\"",
    );
    assert_ne!(written_on_windows, installed);

    home.write(path, &written_on_windows);
    home.ok("codex", false);
    assert_eq!(
        home.json(path),
        serde_json::from_str::<Value>(&installed).unwrap()
    );

    home.write(path, &written_on_windows);
    home.ok("codex", true);
    assert!(!home.dir.join(path).exists());
}

#[cfg(unix)]
#[test]
fn remove_never_follows_links_out_of_the_managed_folders() {
    use std::os::unix::fs::symlink;
    // A plugin cache linked to another package's cache: removal leaves that cache untouched.
    let home = Home::new("remove-linked-cache", false);
    home.ok("hermes", false);
    let outside = temp_dir("remove-linked-cache-target");
    let foreign = outside.join("__init__.cpython-314.pyc");
    fs::write(&foreign, "foreign").unwrap();
    let cache = home.dir.join(".hermes/plugins/cairn-memory/__pycache__");
    symlink(&outside, &cache).unwrap();
    home.ok("hermes", true);
    assert_eq!(fs::read_to_string(&foreign).unwrap(), "foreign");
    assert!(cache.symlink_metadata().unwrap().file_type().is_symlink());

    // A linked agent folder: Cairn's file goes, but no folder behind the link is pruned.
    let home = Home::new("remove-linked-ancestor", true);
    let outside = temp_dir("remove-linked-ancestor-target");
    symlink(&outside, home.dir.join(".grok")).unwrap();
    home.ok("grok", false);
    assert!(outside.join("hooks/cairn.json").exists());
    home.ok("grok", true);
    assert!(!outside.join("hooks/cairn.json").exists());
    assert!(outside.join("hooks").is_dir());
}

#[test]
fn hermes_custom_home_preserves_unowned_entries_and_plugin_preferences() {
    let home = Home::new("hermes-custom", false);
    let profile = home.dir.join("custom profile");
    let config = home.write(
        "custom profile/config.yaml",
        "plugins:\n  enabled: [cairn-memory]\n",
    );
    let run = |remove| {
        let mut cmd = home.command("hermes", remove);
        cmd.env("HERMES_HOME", &profile);
        with_stdin(&mut cmd, SECRET)
    };
    for remove in [false, true] {
        let output = run(remove);
        assert!(output.status.success(), "{output:?}");
    }
    assert!(!home.dir.join(".hermes").exists());
    let read = || fs::read_to_string(&config).unwrap();
    let remaining: Value = yaml_serde::from_str(&read()).unwrap();
    assert_eq!(remaining, json!({"plugins": {"enabled": ["cairn-memory"]}}));

    for (input, expected) in [
        (
            "mcp_servers:\n  cairn:\n    command: user-owned\n",
            "unmarked cairn MCP entry",
        ),
        (
            "plugins:\n  disabled: [cairn-memory]\n",
            "disabled in Hermes plugins.disabled",
        ),
    ] {
        fs::write(&config, input).unwrap();
        let before = home.snapshot("custom profile");
        let output = run(false);
        assert!(
            !output.status.success() && String::from_utf8_lossy(&output.stderr).contains(expected),
            "{output:?}"
        );
        assert_eq!(home.snapshot("custom profile"), before);
    }
}

fn check_existing_setup(home: &Home, agent: &str, folder: &str) {
    let command = || {
        let mut cmd = command(&home.dir.join(".config"));
        cmd.env("HOME", &home.dir).env("USERPROFILE", &home.dir);
        cmd
    };
    let before = home.snapshot(folder);
    assert!(
        command()
            .args(["setup", agent])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(home.snapshot(folder), before);
    let doctor = command().arg("doctor").output().unwrap();
    let doctor = String::from_utf8(doctor.stdout).unwrap();
    let tools = if agent == "hermes" {
        "memory provider"
    } else {
        "MCP entry"
    };
    assert!(
        doctor.contains(&format!("{agent} {tools} present")),
        "{doctor}"
    );
    assert!(
        doctor.contains(&format!("{agent} hook present")),
        "{doctor}"
    );
    assert!(!doctor.contains("warn  instructions"), "{doctor}");
    let removed = command()
        .args(["setup", agent, "--remove"])
        .output()
        .unwrap();
    assert!(removed.status.success(), "{removed:?}");
}

#[test]
fn doctor_checks_managed_instructions_in_the_hermes_profile() {
    let home = Home::new("doctor-instructions", false);
    let profile = home.dir.join("custom profile");
    let soul = home.write("custom profile/SOUL.md", "User personality\n");
    let mut setup = home.command("hermes", false);
    setup.env("HERMES_HOME", &profile);
    let setup = with_stdin(&mut setup, SECRET);
    assert!(setup.status.success(), "{setup:?}");

    let doctor = || {
        let before = home.snapshot(".");
        let output = home.doctor().env("HERMES_HOME", &profile).output().unwrap();
        assert_eq!(home.snapshot("."), before);
        String::from_utf8(output.stdout).unwrap()
    };
    let clean = fs::read_to_string(&soul).unwrap();
    fs::write(&soul, format!("{clean}\nAnother user instruction\n")).unwrap();
    assert!(!doctor().contains("warn  instructions"));

    let instructions = cairn_client::tools::instructions();
    for (content, issue) in [
        (None, "Cairn instruction block is missing"),
        (
            Some("User personality\n".to_owned()),
            "Cairn instruction block is missing",
        ),
        (
            Some(clean.replace(instructions.trim_end(), "Older Cairn instructions")),
            "Cairn instruction block is edited or stale",
        ),
        (
            Some(clean.replace("<!-- cairn:end -->", "")),
            "malformed Cairn markers; repair the marked block first",
        ),
    ] {
        if let Some(content) = content {
            fs::write(&soul, content).unwrap();
        } else {
            fs::remove_file(&soul).unwrap();
        }
        let text = doctor();
        assert!(
            text.contains(&format!(
                "warn  instructions  hermes {}: {issue}; run cairn setup hermes",
                soul.display()
            )),
            "{text}"
        );
    }
}

#[test]
fn doctor_warns_when_an_instruction_file_is_longer_than_the_agent_reads() {
    let home = Home::new("doctor-instruction-length", true);
    home.ok("codex", false);
    let agents = home.dir.join(".codex/AGENTS.md");
    let block = fs::read_to_string(&agents).unwrap();
    let doctor = || {
        let before = home.snapshot(".");
        let output = home.doctor().output().unwrap();
        assert_eq!(home.snapshot("."), before, "doctor is read-only");
        String::from_utf8(output.stdout).unwrap()
    };
    let line = |text: &str, level: &str| {
        text.lines()
            .find(|line| line.starts_with(level) && line.contains("Codex reads at most"))
            .unwrap_or_else(|| panic!("{text}"))
            .to_owned()
    };

    let under = line(&doctor(), "ok");
    assert!(
        under.contains("32 KiB of AGENTS.md by default (its docs)"),
        "{under}"
    );
    assert!(under.contains("the Cairn block starts at"), "{under}");

    fs::write(&agents, format!("{block}{}", "x".repeat(32 * 1024))).unwrap();
    let over = line(&doctor(), "warn");
    assert!(
        over.contains("32 KiB of AGENTS.md by default (its docs)"),
        "{over}"
    );
    assert!(over.contains("the Cairn block starts at 0 bytes"), "{over}");

    fs::write(&agents, format!("{}{block}", "y".repeat(35 * 1024))).unwrap();
    let past = line(&doctor(), "warn");
    assert!(
        past.contains("this file is") && past.contains("the Cairn block starts at 35 KiB"),
        "{past}"
    );

    let config = home.dir.join(".codex/config.toml");
    let existing = fs::read_to_string(&config).unwrap();
    // A key after the MCP table would belong to that table. The documented key is top-level.
    fs::write(
        &config,
        format!("project_doc_max_bytes = 65536\n{existing}"),
    )
    .unwrap();
    let raised = line(&doctor(), "ok");
    assert!(
        raised.contains("64 KiB of AGENTS.md (project_doc_max_bytes in its config)"),
        "{raised}"
    );
}

#[test]
fn doctor_checks_the_claude_index_unless_native_memory_is_kept() {
    let home = Home::new("doctor-claude-memory", false);
    let profile = home.dir.join("custom claude");
    let settings = home.write(
        "custom claude/settings.json",
        "{\"autoMemoryEnabled\": true}\n",
    );
    let install = |keep: bool| {
        let mut setup = home.command("claude", false);
        setup.env("CLAUDE_CONFIG_DIR", &profile);
        if keep {
            setup.arg("--keep-native-memory");
        }
        let output = with_stdin(&mut setup, SECRET);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            home.json("custom claude/settings.json")["autoMemoryEnabled"],
            true
        );
    };
    let command = |args: &[&str]| {
        let mut cmd = command(&home.dir.join(".config"));
        cmd.env("HOME", &home.dir)
            .env("USERPROFILE", &home.dir)
            .env("CLAUDE_CONFIG_DIR", &profile)
            .env("CLAUDE_CODE_PROJECT_DIR_NAME", "test-checkout")
            .current_dir(&home.dir)
            .args(args)
            .output()
            .unwrap()
    };
    let doctor = || {
        let before = home.snapshot(".");
        let output = command(&["doctor"]);
        assert_eq!(home.snapshot("."), before);
        String::from_utf8(output.stdout).unwrap()
    };
    install(false);
    assert!(!doctor().contains("warn  claude-memory"));

    let folder = profile.join("projects/test-checkout/memory");
    fs::create_dir_all(&folder).unwrap();
    let index = folder.join("MEMORY.md");
    let warning = format!(
        "warn  claude-memory  {} is missing the Cairn pointer; run cairn import claude-memory",
        index.display()
    );
    let text = doctor();
    assert!(text.contains(&warning), "{text}");

    let imported = command(&["import", "claude-memory", "--yes"]);
    assert!(imported.status.success(), "{imported:?}");
    assert!(!doctor().contains("warn  claude-memory"));

    fs::write(&index, "# Native memory\n").unwrap();
    let text = doctor();
    assert!(text.contains(&warning), "{text}");

    install(true);
    let text = fs::read_to_string(&settings).unwrap();
    fs::write(settings, format!("// User settings\n{text}")).unwrap();
    assert!(!doctor().contains("warn  claude-memory"));
}

#[test]
fn new_hosts_keep_preexisting_grants_and_refuse_unmarked_servers() {
    let grok = Home::new("grok-existing", false);
    let agy = Home::new("antigravity-existing", false);
    let allow = "[permission]\nallow = [\"MCPTool(cairn__*)\"]\n";
    let toml = grok.write(".grok/config.toml", allow);
    let permissions = r#"{"permissions":{"allow":["mcp(cairn/*)"]}}"#;
    let agy_settings = agy.write(".gemini/antigravity-cli/settings.json", permissions);
    for (home, agent) in [(&grok, "grok"), (&agy, "antigravity")] {
        home.ok(agent, false);
        home.ok(agent, true);
    }
    assert_eq!(
        fs::read_to_string(&toml).unwrap().trim_end(),
        allow.trim_end()
    );
    assert_eq!(fs::read_to_string(agy_settings).unwrap(), permissions);

    let other_grok = "[mcp_servers.cairn]\ncommand = \"user-mcp\"\n";
    fs::write(&toml, other_grok).unwrap();
    let other_agy = r#"{"mcpServers":{"cairn":{"command":"user-mcp"}}}"#;
    let mcp = agy.write(".gemini/config/mcp_config.json", other_agy);
    grok.err("grok", "unmarked cairn MCP entry");
    agy.err("antigravity", "unmarked cairn MCP entry");
    assert_eq!(fs::read_to_string(toml).unwrap(), other_grok);
    assert_eq!(fs::read_to_string(mcp).unwrap(), other_agy);
}

#[test]
fn claude_install_remove_keeps_others() {
    let home = Home::new("claude", false);
    let instructions = "User's Claude instructions.\n";
    let global = home.write(".claude/CLAUDE.md", instructions);
    let other = json!({"matcher": "Read", "hooks": [{"type": "command", "command": "my-helper"}]});
    let permissions = json!({
        "allow": ["WebFetch", "mcp__another__*"],
        "deny": ["Read(./.env)"]
    });
    let original =
        json!({"theme": "dark", "hooks": {"PostToolUse": [other]}, "permissions": permissions});
    home.write(".claude/settings.json", &original.to_string());
    home.write(
        ".claude/.claude.json",
        r#"{"mcpServers":{"other":{"command":"other"}}}"#,
    );
    home.ok("claude", false);

    let settings = home.json(".claude/settings.json");
    assert_eq!(settings.as_object().unwrap().len(), 3);
    assert_eq!(
        settings["permissions"],
        json!({"allow": ["WebFetch", "mcp__another__*", "mcp__cairn"], "deny": ["Read(./.env)"]})
    );
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUseFailure",
        "Stop",
        "PreCompact",
        "SessionEnd",
    ] {
        assert_eq!(
            command_of(&settings["hooks"][event][0]),
            expected(event, "claude", &home),
            "{event}"
        );
    }
    assert_eq!(
        settings["hooks"]["PreToolUse"][0]["matcher"],
        "Bash|Write|Edit|MultiEdit|NotebookEdit|mcp__cairn__memory_save"
    );
    let block = fs::read_to_string(&global).unwrap();
    assert!(block.starts_with(instructions));
    assert!(block.contains(cairn_client::tools::instructions()));
    assert!(block.contains("The Cairn hook supplies the full instruction."));
    let post = settings["hooks"]["PostToolUse"].as_array().unwrap();
    assert_eq!(post[0], other);
    assert_eq!(
        command_of(&post[1]),
        expected("PostToolUse", "claude", &home)
    );
    assert_eq!(
        post[1]["matcher"],
        "Bash|bash|Edit|edit|Write|write|MultiEdit|apply_patch|Read|read|mcp__cairn__memory_save|mcp__cairn__memory_search|mcp__cairn__memory_get|mcp__cairn__memory_feedback|AskUserQuestion"
    );
    let mcp = &home.json(".claude/.claude.json")["mcpServers"];
    assert_eq!(mcp["cairn"]["command"], EXE);
    assert_eq!(mcp["cairn"]["args"], json!(["mcp"]));
    assert_eq!(mcp["cairn"]["env"]["CAIRN_SETUP_MANAGED"], "1");
    assert_eq!(mcp["other"], json!({"command": "other"}));
    let text = fs::read_to_string(home.dir.join(".claude/settings.json")).unwrap();
    assert!(!text.contains(SECRET) && !text.contains("python"), "{text}");

    let before = home.snapshot(".claude");
    home.ok("claude", false);
    assert_eq!(before, home.snapshot(".claude"));

    home.ok("claude", true);
    assert_eq!(fs::read_to_string(global).unwrap(), instructions);
    assert_eq!(home.json(".claude/settings.json"), original);
    assert_eq!(
        home.json(".claude/.claude.json"),
        json!({"mcpServers": {"other": {"command": "other"}}})
    );
}

#[test]
fn claude_native_memory_opt_out_removes_only_cairns_guard() {
    let home = Home::new("claude-keep-native", false);
    let custom = home.dir.join("custom-claude");
    let user = json!({"matcher": "Write", "hooks": [{"type": "command", "command": "user-hook"}]});
    home.write(
        "custom-claude/settings.json",
        &json!({"hooks": {"PreToolUse": [user]}}).to_string(),
    );
    let setup = |option: Option<&str>| {
        let mut cmd = home.command("claude", false);
        cmd.env("CLAUDE_CONFIG_DIR", &custom).args(option);
        let output = with_stdin(&mut cmd, SECRET);
        assert!(output.status.success(), "{output:?}");
    };
    setup(None);
    assert_eq!(
        home.json("custom-claude/settings.json")["hooks"]["PreToolUse"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    setup(Some("--keep-native-memory"));
    let settings = home.json("custom-claude/settings.json");
    assert_eq!(settings["hooks"]["PreToolUse"][0], user);
    assert_eq!(
        settings["hooks"]["PreToolUse"][1]["matcher"],
        "Bash|mcp__cairn__memory_save"
    );
    assert!(command_of(&settings["hooks"]["PreToolUse"][1]).ends_with(" --keep-native-memory"));
    assert!(command_of(&settings["hooks"]["SessionStart"][0]).ends_with(" --keep-native-memory"));
    assert!(custom.join("CLAUDE.md").is_file());
    assert!(!home.dir.join(".claude/CLAUDE.md").exists());
}

#[test]
fn doctor_repairs_only_the_old_claude_save_matcher() {
    let home = Home::new("claude-doctor-save", false);
    home.ok("claude", false);
    let path = ".claude/settings.json";
    let mut settings = home.json(path);
    let old_matcher = "Bash|Write|Edit|MultiEdit|NotebookEdit";
    let new_matcher = "Bash|Write|Edit|MultiEdit|NotebookEdit|mcp__cairn__memory_save";
    settings["hooks"]["PreToolUse"][0]["matcher"] = json!(old_matcher);
    settings["theme"] = json!("dark");
    let before = serde_json::to_string_pretty(&settings).unwrap();
    let file = home.write(path, &before);
    let output = home.doctor().output().unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("Claude Code save hook repaired"));
    let after = fs::read_to_string(file).unwrap();
    assert_eq!(after, before.replace(old_matcher, new_matcher));
    let output = home.doctor().output().unwrap();
    assert!(!String::from_utf8_lossy(&output.stdout).contains("Claude Code save hook repaired"));
    assert_eq!(after, read(&home, path));
}

#[test]
fn doctor_reports_the_missing_claude_question_hook_until_setup_updates_it() {
    let home = Home::new("claude-doctor-question", false);
    home.ok("claude", false);
    let path = ".claude/settings.json";
    let old = read(&home, path).replace("|AskUserQuestion", "");
    home.write(path, &old);
    let diagnostic = "missing the Cairn question-answer hook";
    let warns = || {
        let output = home.doctor().output().unwrap();
        String::from_utf8_lossy(&output.stdout).contains(diagnostic)
    };
    assert!(warns());
    assert_eq!(read(&home, path), old);
    home.ok("claude", false);
    assert!(!warns());
}

#[test]
fn claude_remove_keeps_allow_array_and_wildcard() {
    for (i, (before, installed, removed)) in [
        (json!([]), json!(["mcp__cairn"]), json!([])),
        (json!(["mcp__cairn"]), json!(["mcp__cairn"]), json!([])),
        (
            json!(["mcp__cairn__*"]),
            json!(["mcp__cairn__*"]),
            json!(["mcp__cairn__*"]),
        ),
        (
            json!(["mcp__cairn", "mcp__cairn__*", "mcp__cairn"]),
            json!(["mcp__cairn", "mcp__cairn__*", "mcp__cairn"]),
            json!(["mcp__cairn__*"]),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let home = Home::new(&format!("claude-permissions-{i}"), false);
        let original = json!({"permissions": {"allow": before}});
        home.write(".claude/settings.json", &original.to_string());

        home.ok("claude", false);
        assert_eq!(
            home.json(".claude/settings.json")["permissions"]["allow"],
            installed
        );
        home.ok("claude", true);
        assert_eq!(
            home.json(".claude/settings.json"),
            json!({"permissions": {"allow": removed}})
        );
    }
}

#[test]
fn setup_replaces_the_old_python_entries_and_retires_their_files() {
    let home = Home::new("python", false);
    let old = |event: &str| {
        json!([{"hooks": [
            {"type": "command", "command": format!("python3 /x/hook/cairn_hook.py --agent claude --config /y --cairn-managed # {event}")},
            {"type": "command", "command": "keep-me"},
        ]}])
    };
    home.write(
        ".claude/settings.json",
        &json!({"hooks": {"SessionStart": old("s"), "Stop": old("t")}}).to_string(),
    );
    let hook_dir = home.dir.join(".config/cairn/hook");
    let record = |name: &str, body: &str| {
        use sha2::{Digest, Sha256};
        (
            name.to_owned(),
            cairn_core::id::hex(&Sha256::digest(body.as_bytes())),
        )
    };
    home.write(".config/cairn/hook/cairn_hook.py", "installed");
    home.write(".config/cairn/hook/cairn_outbox.py", "edited later");
    home.write(
        ".config/cairn/hook/installed.json",
        &json!({record("cairn_hook.py", "installed").0: record("cairn_hook.py", "installed").1,
                "cairn_outbox.py": record("x", "original").1})
        .to_string(),
    );
    home.write(".config/cairn/hook-state.sqlite3", "db");
    home.write(".config/cairn/outbox.json", r#"{"version":2,"events":[]}"#);

    let output = home.setup("claude", false);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("cairn_outbox.py") && stderr.contains("old Python outbox"),
        "{stderr}"
    );

    let settings = home.json(".claude/settings.json");
    let start = settings["hooks"]["SessionStart"].as_array().unwrap();
    assert_eq!(start.len(), 2, "{start:?}");
    assert_eq!(
        start[0]["hooks"],
        json!([{"type": "command", "command": "keep-me"}])
    );
    assert_eq!(
        command_of(&start[1]),
        expected("SessionStart", "claude", &home)
    );
    assert!(
        !fs::read_to_string(home.dir.join(".claude/settings.json"))
            .unwrap()
            .contains("cairn_hook.py")
    );
    assert!(
        !hook_dir.join("cairn_hook.py").exists(),
        "the recorded copy is deleted"
    );
    assert!(
        hook_dir.join("cairn_outbox.py").exists(),
        "an edited copy stays"
    );
    assert!(!home.dir.join(".config/cairn/hook-state.sqlite3").exists());
    assert!(
        home.dir.join(".config/cairn/outbox.json").exists(),
        "the v2 queue is untouched"
    );

    // doctor flags a host config that still runs the retired script.
    home.write(
        ".claude/settings.json",
        &json!({"hooks": {"Stop": old("t")}}).to_string(),
    );
    let mut doctor = command(&home.dir.join(".config"));
    doctor
        .env("HOME", &home.dir)
        .env("CLAUDE_CONFIG_DIR", home.dir.join(".claude"))
        .arg("doctor");
    let text = String::from_utf8_lossy(&doctor.output().unwrap().stdout).into_owned();
    assert!(
        text.contains("warn  hooks  claude hook still runs the retired Python script"),
        "{text}"
    );
    home.ok("claude", false);
    let mut doctor = command(&home.dir.join(".config"));
    doctor
        .env("HOME", &home.dir)
        .env("CLAUDE_CONFIG_DIR", home.dir.join(".claude"))
        .arg("doctor");
    let text = String::from_utf8_lossy(&doctor.output().unwrap().stdout).into_owned();
    assert!(text.contains("ok    hooks  claude hook present"), "{text}");
}

#[test]
fn setup_removes_the_0_1_5_run_hook_entries_of_every_host() {
    let home = Home::new("legacy-wrapper", false);
    let run_hook = home.dir.join(".config/cairn/hook/run-hook");
    let legacy = |event: &str| {
        json!([{"hooks": [
            {"type": "command", "command": format!("{} {event}", run_hook.display())},
            {"type": "command", "command": "keep-me"},
        ]}])
    };
    home.write(
        ".claude/settings.json",
        &json!({"hooks": {"Stop": legacy("Stop"), "SessionEnd": legacy("SessionEnd")}}).to_string(),
    );
    // Codex is not configured in this run; its stale entries go too.
    let codex = json!({"hooks": {
        "SessionStart": [{"hooks": [{"type": "command", "command": "~/.config/cairn/hook/run-hook"}]}],
        "Stop": legacy("Stop"),
    }});
    home.write(".codex/hooks.json", &codex.to_string());
    home.write(
        ".config/cairn/hook/run-hook",
        "#!/bin/sh\nexec python3 cairn_hook.py\n",
    );
    home.write(".config/cairn/hook/README.txt", "old hook");

    home.ok("claude", false);

    let settings = home.json(".claude/settings.json");
    assert!(!settings.to_string().contains("run-hook"), "{settings}");
    let stop = settings["hooks"]["Stop"].as_array().unwrap();
    assert_eq!(
        stop[0]["hooks"],
        json!([{"type": "command", "command": "keep-me"}])
    );
    assert_eq!(command_of(&stop[1]), expected("Stop", "claude", &home));
    assert_eq!(
        home.json(".codex/hooks.json"),
        json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "keep-me"}]}]}})
    );
    assert!(!run_hook.exists() && !home.dir.join(".config/cairn/hook").exists());
}

#[test]
fn conflict_changes_no_file() {
    let home = Home::new("conflict", true);
    home.write(".claude/settings.json", r#"{"theme":"dark"}"#);
    home.write(
        ".claude/.claude.json",
        r#"{"mcpServers":{"cairn":{"command":"other"}}}"#,
    );
    let before = home.snapshot(".claude");
    home.err("claude", "unmarked");
    assert_eq!(before, home.snapshot(".claude"));

    // No native CLI: nothing is written for codex or opencode.
    let bare = Home::new("bare", false);
    for agent in ["codex", "opencode"] {
        bare.err(agent, "installed");
    }
    assert!(!bare.dir.join(".codex/hooks.json").exists());
    assert!(!bare.dir.join(".config/opencode/AGENTS.md").exists());
}

#[test]
fn unmarked_entries_refused() {
    let home = Home::new("unmarked", true);
    let hooks = home.write(".codex/hooks.json", r#"{"description":"user hooks"}"#);
    home.write(
        ".codex-fixture-state",
        r#"{"command":"user-server","env":{}}"#,
    );
    home.err("codex", "unmarked");
    assert_eq!(
        fs::read_to_string(hooks).unwrap(),
        r#"{"description":"user hooks"}"#
    );

    let raw = r#"{ /* user */ "mcp":{"servers":{"cairn":{"command":["user-server"]},}},}"#;
    let config = home.write(".config/opencode/opencode.jsonc", raw);
    let rules = home.write(".config/opencode/AGENTS.md", "User instructions\n");
    home.err("opencode", "unmarked");
    assert_eq!(fs::read_to_string(config).unwrap(), raw);
    assert_eq!(fs::read_to_string(&rules).unwrap(), "User instructions\n");
    let output = home.setup("opencode", true);
    assert!(
        !output.status.success(),
        "an unmarked entry is refused on remove too"
    );
}

#[test]
fn codex_native_missing_dir() {
    let home = Home::new("codex-dir", true);
    assert!(!home.dir.join(".codex").exists());
    home.ok("codex", false);
    let hooks = home.json(".codex/hooks.json");
    for event in ["PreToolUse", "Stop"] {
        assert_eq!(
            command_of(&hooks["hooks"][event][0]),
            expected(event, "codex", &home)
        );
    }
    assert_eq!(hooks["hooks"]["PreToolUse"][0]["matcher"], "Bash");
    assert!(
        hooks["hooks"].get("PreCompact").is_none(),
        "Codex has no PreCompact"
    );
    let state = fs::read_to_string(home.dir.join(".codex-fixture-state")).unwrap();
    assert!(
        state.contains(EXE) && state.contains("CAIRN_SETUP_MANAGED"),
        "{state}"
    );
    let config = read(&home, ".codex/config.toml");
    assert!(
        config.contains("default_tools_approval_mode = \"approve\""),
        "{config}"
    );
    let before = home.snapshot(".codex");
    let block = read(&home, ".codex/AGENTS.md");
    assert!(block.contains(cairn_client::tools::instructions()));
    home.ok("codex", false);
    assert_eq!(before, home.snapshot(".codex"));
    let user = "User's Codex instructions.\n";
    let global = home.write(".codex/AGENTS.md", &format!("{user}{block}"));

    // Reuse an existing managed server from before approval was configured.
    let other = "approval_policy = \"on-request\"\n\n[mcp_servers.other]\ncommand = \"other\"\ndefault_tools_approval_mode = \"prompt\"\n";
    let legacy = config.replace("default_tools_approval_mode = \"approve\"\n", "");
    let config_path = home.write(".codex/config.toml", &format!("{other}{legacy}"));
    home.ok("codex", false);
    assert_eq!(
        fs::read_to_string(&config_path).unwrap(),
        format!("{other}{config}")
    );
    // Windows line endings stay when the approval is added.
    let windows = |text: String| text.replace('\n', "\r\n");
    home.write(".codex/config.toml", &windows(format!("{other}{legacy}")));
    home.ok("codex", false);
    assert_eq!(
        fs::read_to_string(&config_path).unwrap(),
        windows(format!("{other}{config}"))
    );
    home.write(".codex/config.toml", &format!("{other}{config}"));

    home.ok("codex", true);
    home.ok("codex", true);
    assert_eq!(fs::read_to_string(global).unwrap(), user);
    // hooks.json held only Cairn's hooks, so removal deleted it.
    assert!(!home.dir.join(".codex/hooks.json").exists());
    assert!(!home.dir.join(".codex-fixture-state").exists());
    assert_eq!(
        fs::read_to_string(config_path).unwrap().trim_end(),
        other.trim_end()
    );
}

#[test]
fn opencode_plugin_install_and_remove() {
    let home = Home::new("opencode", true);
    let folder = ".config/opencode";
    home.write(&format!("{folder}/plugin/other.js"), "keep-plugin\n");
    home.write(
        &format!("{folder}/plugin/cairn.js"),
        "// cairn:continuity\nlegacy\n",
    );
    home.write(&format!("{folder}/plugin/stranger.js"), "not cairn\n");
    let raw = r#"{
 // keep
 "plugins": ["other-plugin", {"package":"kept","options":{"cairn":"continuity"}}, {"package":"/tmp/opencode/plugin/cairn.js","options":{"cairn":"continuity"}}],
 "mcp": {"servers": {"other": {"command":["keep"]}}}
}
"#;
    let config = home.write(&format!("{folder}/opencode.jsonc"), raw);
    let rules = home.write(&format!("{folder}/AGENTS.md"), "User instructions\n");
    let index = home.dir.join(folder).join("plugins/cairn/index.js");

    home.ok("opencode", false);
    let text = fs::read_to_string(&config).unwrap();
    let plugin = fs::read_to_string(&index).unwrap();
    for kept in ["// keep", "other-plugin", "kept"] {
        assert!(text.contains(kept), "{kept}: {text}");
    }
    assert!(!text.contains("plugin/cairn.js") && !text.contains(SECRET));
    assert!(plugin.starts_with("// cairn:continuity\n"));
    assert!(
        plugin.contains(&serde_json::to_string(EXE).unwrap()),
        "the plugin names the cairn exe"
    );
    assert!(plugin.contains(&serde_json::to_string(&home.config().to_string_lossy()).unwrap()));
    assert!(
        plugin.contains("\"hook\", payload.hook_event_name") && plugin.contains("--cairn-managed")
    );
    for needle in [
        "CAIRN_CONFIG",
        "session.hook",
        "compaction",
        "execute.before",
        "execute.after",
    ] {
        assert!(plugin.contains(needle), "{needle}");
    }
    assert!(!plugin.contains("python") && !plugin.contains(SECRET));
    assert!(!home.dir.join(folder).join("plugin/cairn.js").exists());
    assert_eq!(
        fs::read_to_string(home.dir.join(folder).join("plugin/stranger.js")).unwrap(),
        "not cairn\n"
    );
    let agents = fs::read_to_string(&rules).unwrap();
    assert!(agents.contains("User instructions") && agents.contains("cairn:begin"));

    home.ok("opencode", false);
    assert_eq!(text, fs::read_to_string(&config).unwrap());
    assert_eq!(plugin, fs::read_to_string(&index).unwrap());
    fs::write(&index, "user plugin\n").unwrap();
    home.ok("opencode", false);
    assert_eq!(fs::read_to_string(&index).unwrap(), "user plugin\n");
    fs::write(&index, &plugin).unwrap();

    home.ok("opencode", true);
    let removed = fs::read_to_string(&config).unwrap();
    for kept in ["// keep", "other-plugin", "kept", "\"other\""] {
        assert!(removed.contains(kept), "{kept}: {removed}");
    }
    assert!(!removed.contains("plugin/cairn.js") && !removed.contains(SECRET));
    assert!(!index.exists());
    assert_eq!(
        fs::read_to_string(home.dir.join(folder).join("plugin/other.js")).unwrap(),
        "keep-plugin\n"
    );
    assert_eq!(fs::read_to_string(&rules).unwrap(), "User instructions\n");
}

#[test]
fn opencode_setup_writes_only_marked_entries_idempotently() {
    let home = Home::new("opencode-fresh", true);
    home.ok("opencode", false);
    let before = home.snapshot(".config/opencode");
    home.ok("opencode", false);
    assert_eq!(before, home.snapshot(".config/opencode"));
    home.ok("opencode", true);
    home.ok("opencode", true);
    let left: Vec<_> = home.snapshot(".config/opencode");
    for (path, body) in left {
        let text = String::from_utf8_lossy(&body);
        assert!(
            !text.contains("CAIRN_SETUP_MANAGED") && !text.contains("cairn:begin"),
            "{}",
            path.display()
        );
    }
}

fn read(home: &Home, relative: &str) -> String {
    fs::read_to_string(home.dir.join(relative)).unwrap()
}

#[test]
fn claude_setup_edits_only_its_own_bytes_in_the_default_files() {
    // Tab indentation, unsorted keys and numbers serde would rewrite (1e3, 0.10): everything
    // outside our entries must come back byte for byte, also after remove.
    let home = Home::new("claude-bytes", false);
    let settings = "{\n\t\"zeta\": 1e3,\n\t\"alpha\": {\"b\": 2, \"a\": [1, 2]},\n\t\"hooks\": {\n\t\t\"PostToolUse\": [\n\t\t\t{\"matcher\": \"Read\", \"hooks\": [{\"type\": \"command\", \"command\": \"my-helper\"}]}\n\t\t]\n\t}\n}\n";
    let state = "{\n  \"numStartups\": 0.10,\n  \"projects\": {\"/z\": {}, \"/a\": {}},\n  \"mcpServers\": {\n    \"other\": {\"command\": \"x\"}\n  }\n}\n";
    home.write(".claude/settings.json", settings);
    home.write(".claude.json", state);
    let output = home.setup_default_claude(false);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let (new_settings, new_state) = (
        read(&home, ".claude/settings.json"),
        read(&home, ".claude.json"),
    );
    let at = |text: &str, needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle} in {text}"))
    };
    assert!(at(&new_settings, "\"zeta\": 1e3") < at(&new_settings, "\"alpha\""));
    assert!(at(&new_settings, "\"alpha\"") < at(&new_settings, "\"hooks\""));
    assert!(new_settings.contains(
        "{\"matcher\": \"Read\", \"hooks\": [{\"type\": \"command\", \"command\": \"my-helper\"}]}"
    ));
    assert!(new_state.contains("\"numStartups\": 0.10,"));
    assert!(at(&new_state, "\"/z\"") < at(&new_state, "\"/a\""));
    assert!(new_state.contains("\"other\": {\"command\": \"x\"}"));
    let parsed: Value = serde_json::from_str(&new_state).unwrap();
    assert_eq!(parsed["mcpServers"]["cairn"]["command"], EXE);
    assert!(home.dir.join(".claude.json").exists());

    // The same setup again changes nothing.
    let before = (new_settings.clone(), new_state.clone());
    assert!(home.setup_default_claude(false).status.success());
    assert_eq!(
        before,
        (
            read(&home, ".claude/settings.json"),
            read(&home, ".claude.json")
        )
    );

    assert!(home.setup_default_claude(true).status.success());
    let mut remaining = home.json(".claude/settings.json");
    assert_eq!(
        remaining.as_object_mut().unwrap().remove("permissions"),
        Some(json!({"allow": []}))
    );
    assert_eq!(remaining, serde_json::from_str::<Value>(settings).unwrap());
    assert!(read(&home, ".claude/settings.json").contains("\"zeta\": 1e3"));
    assert_eq!(read(&home, ".claude.json"), state);
}

#[test]
fn claude_remove_leaves_nothing_behind_and_creates_nothing() {
    // On a home that never had Cairn: no file, no directory, no empty `hooks`.
    let home = Home::new("claude-empty-remove", false);
    assert!(home.setup_default_claude(true).status.success());
    assert!(!home.dir.join(".claude").exists() && !home.dir.join(".claude.json").exists());

    // Remove the installed entries while retaining an empty allow array.
    home.write(".claude/settings.json", "{\"theme\": \"dark\"}\n");
    home.write(".claude.json", "{\"userID\": \"u1\"}\n");
    assert!(home.setup_default_claude(false).status.success());
    assert!(read(&home, ".claude/settings.json").contains("\"hooks\""));
    assert!(home.setup_default_claude(true).status.success());
    assert_eq!(
        home.json(".claude/settings.json"),
        json!({"theme": "dark", "permissions": {"allow": []}})
    );
    assert_eq!(home.json(".claude.json"), json!({"userID": "u1"}));
}

#[test]
fn remove_still_cleans_the_files_after_the_host_cli_is_gone() {
    let home = Home::new("cli-gone", true);
    for agent in ["codex", "opencode"] {
        home.ok(agent, false);
    }
    assert!(home.dir.join(".codex/hooks.json").exists());
    assert!(
        home.dir
            .join(".config/opencode/plugins/cairn/index.js")
            .exists()
    );
    // `codex` and `opencode` are uninstalled.
    fs::remove_dir_all(home.dir.join("bin")).unwrap();
    fs::create_dir(home.dir.join("bin")).unwrap();
    for agent in ["codex", "opencode"] {
        home.ok(agent, true);
    }
    let hooks = fs::read_to_string(home.dir.join(".codex/hooks.json")).unwrap_or_default();
    assert!(!hooks.contains("--cairn-managed"), "{hooks}");
    assert!(
        !home
            .dir
            .join(".config/opencode/plugins/cairn/index.js")
            .exists()
    );
    let agents =
        fs::read_to_string(home.dir.join(".config/opencode/AGENTS.md")).unwrap_or_default();
    assert!(!agents.contains("cairn:begin"));
}

#[test]
fn setup_keeps_a_run_hook_that_is_not_the_python_wrapper() {
    let home = Home::new("foreign-wrapper", false);
    home.write(".config/cairn/hook/run-hook", "#!/bin/sh\necho mine\n");
    home.write(".config/cairn/hook/README.txt", "mine too");
    home.ok("claude", false);
    assert!(home.dir.join(".config/cairn/hook/run-hook").exists());
    assert!(home.dir.join(".config/cairn/hook/README.txt").exists());
}

#[test]
fn refresh_adds_command_hooks_to_every_existing_install() {
    // Refresh reads the process environment. Re-enter this test with an isolated home.
    if std::env::var_os("CAIRN_TEST_SETUP_REFRESH").is_some() {
        let lines = cairn_client::setup::refresh(std::path::Path::new(EXE));
        assert_eq!(lines.len(), 6, "{lines:?}");
        assert!(
            lines
                .iter()
                // A Hermes line can carry the version warning on its second line.
                .all(|line| line
                    .lines()
                    .next()
                    .unwrap()
                    .ends_with("integration installed")),
            "{lines:?}"
        );
        return;
    }
    let home = Home::new("command-refresh", true);
    let hooks = [
        ("claude", ".claude/settings.json", "hooks"),
        ("codex", ".codex/hooks.json", "hooks"),
        ("grok", ".grok/hooks/cairn.json", "hooks"),
        ("antigravity", ".gemini/config/hooks.json", "cairn"),
    ];
    for (agent, path, group) in hooks {
        home.ok(agent, false);
        let mut legacy = home.json(path);
        let events = legacy[group].as_object_mut().unwrap();
        if agent == "claude" {
            events.get_mut("PreToolUse").unwrap()[0]["matcher"] =
                json!("Write|Edit|MultiEdit|NotebookEdit");
            events.remove("PostToolUseFailure");
        } else {
            events.remove("PreToolUse");
        }
        home.write(path, &legacy.to_string());
    }
    let plugins = [
        (
            "opencode",
            ".config/opencode/plugins/cairn/index.js",
            "execute.before",
        ),
        (
            "hermes",
            ".hermes/plugins/cairn-memory/__init__.py",
            "transform_tool_result",
        ),
    ];
    for (agent, path, _) in plugins {
        home.ok(agent, false);
        let marker = if agent == "opencode" {
            "// cairn:continuity"
        } else {
            "# CAIRN_SETUP_MANAGED"
        };
        home.write(path, &format!("{marker}\n--cairn-managed\n"));
    }
    let mut executable = std::process::Command::new(std::env::current_exe().unwrap());
    for (key, value) in home.command("claude", false).get_envs() {
        match value {
            Some(value) => executable.env(key, value),
            None => executable.env_remove(key),
        };
    }
    executable
        .env("CLAUDE_CONFIG_DIR", home.dir.join(".claude"))
        .env("CAIRN_TEST_SETUP_REFRESH", "1");
    let result = executable
        .args([
            "--exact",
            "refresh_adds_command_hooks_to_every_existing_install",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    for (agent, path, group) in hooks {
        let installed = home.json(path);
        assert_eq!(
            command_of(&installed[group]["PreToolUse"][0]),
            expected("PreToolUse", agent, &home)
        );
        if agent == "claude" {
            assert_eq!(
                installed[group]["PreToolUse"][0]["matcher"],
                "Bash|Write|Edit|MultiEdit|NotebookEdit|mcp__cairn__memory_save"
            );
            assert_eq!(
                command_of(&installed[group]["PostToolUseFailure"][0]),
                expected("PostToolUseFailure", agent, &home)
            );
        }
    }
    for (_, path, event) in plugins {
        assert!(read(&home, path).contains(event), "{path}");
    }
}

#[test]
fn hermes_gateway_setup_converts_managed_mcp_and_preserves_its_salt() {
    let home = Home::new("hermes-gateway", false);
    let profile = home.dir.join("gateway-profile");
    let invoke = |gateway: bool, remove: bool| {
        let mut cmd = home.command("hermes", remove);
        cmd.env("HERMES_HOME", &profile);
        if gateway {
            cmd.arg("--gateway");
        }
        let output = with_stdin(&mut cmd, SECRET);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let restart = "Start the Hermes gateway process again";
    let yaml = || {
        yaml_serde::from_str::<Value>(&fs::read_to_string(profile.join("config.yaml")).unwrap())
            .unwrap()
    };
    // A coding profile: newer Hermes runs CLI chats in a shared gateway process that outlives setup.
    let stdout = invoke(false, false);
    assert!(!stdout.contains(restart), "{stdout}");
    assert!(
        stdout.contains("Start Hermes again so it loads Cairn's hooks"),
        "{stdout}"
    );
    let doctor = home.doctor().env("HERMES_HOME", &profile).output().unwrap();
    let doctor = String::from_utf8(doctor.stdout).unwrap();
    assert!(
        doctor.contains("hermes memory provider present; a running Hermes or Hermes gateway process loads it only when it starts"),
        "{doctor}"
    );
    assert_eq!(yaml()["memory"]["provider"], "cairn-memory");

    // #20: a gateway process running during setup never loads the chat hook.
    let stdout = invoke(true, false);
    assert!(stdout.contains(restart), "{stdout}");
    let converted = yaml();
    assert!(converted["mcp_servers"]["cairn"].is_null());
    let settings = &converted["plugins"]["entries"]["cairn-memory"]["settings"];
    assert_eq!(settings["cairn_gateway"], true);
    let salt = settings["chat_salt"].as_str().unwrap();
    let plugin = profile.join("plugins/cairn-memory");
    assert!(
        fs::read_to_string(plugin.join("__init__.py"))
            .unwrap()
            .contains("GATEWAY = True")
    );
    let doctor = home.doctor().env("HERMES_HOME", &profile).output().unwrap();
    let doctor = String::from_utf8(doctor.stdout).unwrap();
    assert!(!doctor.contains("warn  instructions"), "{doctor}");
    assert!(
        doctor.contains(
            "hermes gateway files present; a gateway process loads them only when it starts"
        ),
        "{doctor}"
    );
    assert!(
        !doctor.contains("hermes memory provider present"),
        "{doctor}"
    );
    let before = home.snapshot("gateway-profile");
    invoke(true, false);
    assert_eq!(before, home.snapshot("gateway-profile"));
    invoke(false, false);
    assert_eq!(
        before,
        home.snapshot("gateway-profile"),
        "routine setup preserves gateway mode"
    );
    let mut legacy = yaml();
    let settings = &mut legacy["plugins"]["entries"]["cairn-memory"]["settings"];
    settings["chat_owner_hashes"] = json!({"telegram": "b".repeat(64)});
    settings["chat_projects"] = json!({"c".repeat(64): "proj_obsolete"});
    fs::write(
        profile.join("config.yaml"),
        yaml_serde::to_string(&legacy).unwrap(),
    )
    .unwrap();
    invoke(false, false);
    let refreshed = yaml();
    let settings = &refreshed["plugins"]["entries"]["cairn-memory"]["settings"];
    assert!(settings.get("chat_owner_hashes").is_none());
    assert!(settings.get("chat_projects").is_none());
    assert_eq!(settings["chat_salt"], salt);

    let stdout = invoke(false, true);
    assert!(!stdout.contains("again"), "{stdout}");
    let removed = yaml();
    assert!(removed["mcp_servers"]["cairn"].is_null());
    assert!(removed["memory"].is_null());
    assert!(removed["plugins"]["enabled"].as_array().unwrap().is_empty());
    let settings = &removed["plugins"]["entries"]["cairn-memory"]["settings"];
    assert!(settings["cairn_gateway"].is_null());
    assert_eq!(settings["chat_salt"], salt);
    assert!(!plugin.join("__init__.py").exists());
    assert!(!plugin.join("plugin.yaml").exists());
    assert!(!home.dir.join(".hermes").exists());
}

#[test]
fn doctor_probes_selected_worker_directory_without_touching_evidence() {
    let home = Home::new("doctor-worker", false);
    let config = home.write(
        "profile/config.json",
        r#"{"url":"http://127.0.0.1:1","token":"synthetic"}"#,
    );
    let worker = config.parent().unwrap().join("hook-state/worker");
    let doctor = || {
        let output = home.doctor().env("CAIRN_CONFIG", &config).output().unwrap();
        String::from_utf8(output.stdout).unwrap()
    };

    let text = doctor();
    assert!(
        text.contains(&format!("ok    worker-state  {}", worker.display())),
        "{text}"
    );
    assert_eq!(fs::read_dir(&worker).unwrap().count(), 0);
    let evidence = worker.join("existing.auto");
    fs::write(&evidence, "").unwrap();
    let text = doctor();
    assert!(text.contains("ok    worker-state"), "{text}");
    assert_eq!(fs::read_dir(&worker).unwrap().count(), 1);
    assert_eq!(fs::read(&evidence).unwrap(), b"");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o500)).unwrap();
        let text = doctor();
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(text.contains("fail  worker-state"), "{text}");
        assert!(text.contains("Permission denied"), "{text}");
    }

    fs::remove_file(&evidence).unwrap();
    fs::remove_dir(&worker).unwrap();
    fs::write(&worker, "occupied").unwrap();
    let text = doctor();
    assert!(
        text.contains(&format!("fail  worker-state  {}", worker.display())),
        "{text}"
    );
    assert!(text.contains("os error"), "{text}");
    assert_eq!(fs::read_to_string(&worker).unwrap(), "occupied");
}

#[test]
fn doctor_restores_a_missing_managed_claude_save_hook_and_advises_restart() {
    let home = Home::new("doctor-claude-save-missing", false);
    let mut setup = home.command("claude", false);
    setup
        .arg("--keep-native-memory")
        .env_remove("CLAUDE_CONFIG_DIR");
    assert!(with_stdin(&mut setup, SECRET).status.success());
    let path = ".claude/settings.json";
    let mut settings = home.json(path);
    let previous = settings["hooks"]["PreToolUse"][0].clone();
    let user = json!({"matcher": "Write", "hooks": [{"type": "command", "command": "user-hook"}]});
    settings["hooks"]["PreToolUse"] = json!([user]);
    let file = home.write(path, &settings.to_string());
    let output = home.doctor().output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Claude Code save hook repaired"), "{text}");
    assert!(text.contains("Restart Claude Code"), "{text}");
    settings["hooks"]["PreToolUse"] = json!([user, previous]);
    assert_eq!(home.json(path), settings);

    settings["hooks"]
        .as_object_mut()
        .unwrap()
        .remove("PreToolUse");
    fs::write(file, settings.to_string()).unwrap();
    let output = home.doctor().output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("Claude Code save hook repaired"), "{text}");
    assert_eq!(home.json(path)["hooks"]["PreToolUse"], json!([previous]));
}

#[test]
fn setup_and_doctor_explain_how_to_check_a_dedicated_worker_launcher() {
    let home = Home::new("worker-launch-mark", false);
    let output = home.setup("claude", false);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("Set CAIRN_SESSION_ORIGIN=automation in dedicated worker launchers"),
        "{text}"
    );
    let installed = home.snapshot(".");
    for (mark, expected) in [
        (None, "automation  launcher mark is unset"),
        (
            Some("automation"),
            "automation  worker launcher mark is set",
        ),
        (
            Some("misspelled-value"),
            "automation  launcher mark must be automation",
        ),
    ] {
        let mut doctor = home.doctor();
        if let Some(mark) = mark {
            doctor.env("CAIRN_SESSION_ORIGIN", mark);
        }
        let text = String::from_utf8(doctor.output().unwrap().stdout).unwrap();
        assert!(text.contains(expected), "{text}");
        assert!(!text.contains("misspelled-value"));
    }
    assert_eq!(home.snapshot("."), installed);
}

/// Claude Code's settings as a Windows setup writes them: the program in `command`, the rest of
/// each Cairn command in `args`.
fn in_exec_form(settings: &Value) -> String {
    let mut settings = settings.clone();
    for groups in settings["hooks"].as_object_mut().unwrap().values_mut() {
        for group in groups.as_array_mut().unwrap() {
            for handler in group["hooks"].as_array_mut().unwrap() {
                let line = handler["command"].as_str().unwrap().to_owned();
                if !line.contains(" --cairn-managed") {
                    continue;
                }
                let mut words = line.split(' ');
                handler["command"] = json!(words.next().unwrap());
                handler["args"] = json!(words.collect::<Vec<_>>());
            }
        }
    }
    settings.to_string()
}

#[test]
fn claude_handlers_in_exec_form_are_replaced_repaired_and_removed() {
    let home = Home::new("claude-exec-form", false);
    home.ok("claude", false);
    let path = ".claude/settings.json";
    let installed = home.json(path);
    // Only Windows gets the exec form.
    if cfg!(not(windows)) {
        assert!(!installed.to_string().contains("\"args\""), "{installed}");
    }

    home.write(path, &in_exec_form(&installed));
    home.ok("claude", false);
    assert_eq!(home.json(path), installed, "replaced, not doubled");

    // doctor's repair of an old save matcher keeps the form it finds.
    let mut old = installed.clone();
    old["hooks"]["PreToolUse"][0]["matcher"] = json!("Bash|Write|Edit|MultiEdit|NotebookEdit");
    home.write(path, &in_exec_form(&old));
    assert!(home.doctor().output().unwrap().status.code().is_some());
    assert_eq!(
        home.json(path),
        serde_json::from_str::<Value>(&in_exec_form(&installed)).unwrap()
    );

    home.ok("claude", true);
    assert!(
        !fs::read_to_string(home.dir.join(path))
            .unwrap()
            .contains("--cairn-managed")
    );
}

#[test]
fn claude_native_memory_opt_out_is_kept_from_exec_form_handlers() {
    let home = Home::new("claude-exec-keep", false);
    let mut first = home.command("claude", false);
    first
        .env("CLAUDE_CONFIG_DIR", home.dir.join(".claude"))
        .arg("--keep-native-memory");
    assert!(with_stdin(&mut first, SECRET).status.success());
    let path = ".claude/settings.json";
    let installed = home.json(path);

    home.write(path, &in_exec_form(&installed));
    // `cairn update` runs this; unlike a plain setup it keeps the choice it finds.
    let mut refresh = command(&home.dir.join(".config"));
    refresh
        .env("HOME", &home.dir)
        .env("USERPROFILE", &home.dir)
        .env("PATH", &home.path)
        .env("CLAUDE_CONFIG_DIR", home.dir.join(".claude"))
        .args(["update", "--refresh"]);
    assert!(refresh.output().unwrap().status.success());
    assert_eq!(home.json(path), installed);
}

/// Grok Build's and Antigravity's commands as Windows writes them, handled on any system.
#[test]
fn windows_shell_commands_are_replaced_and_removed() {
    for (agent, path, open, close) in [
        ("grok", ".grok/hooks/cairn.json", "& '", "'"),
        (
            "antigravity",
            ".gemini/config/hooks.json",
            r#"@\""#,
            r#"\""#,
        ),
    ] {
        let home = Home::new(&format!("{agent}-windows-form"), false);
        home.ok(agent, false);
        let installed = home.json(path);
        let windows = installed.to_string().replace(
            &format!("{EXE} hook "),
            &format!("{open}{EXE}{close} hook "),
        );
        assert_ne!(windows, installed.to_string(), "{agent}");

        home.write(path, &windows);
        home.ok(agent, false);
        assert_eq!(home.json(path), installed, "{agent}: replaced, not doubled");
        home.write(path, &windows);
        home.ok(agent, true);
        assert!(
            !fs::read_to_string(home.dir.join(path))
                .unwrap_or_default()
                .contains("--cairn-managed"),
            "{agent}"
        );
    }
}

/// A hook in exec form is Cairn's only with the flag as one whole argument.
#[test]
fn a_users_exec_hook_that_only_mentions_the_flag_is_left_alone() {
    let home = Home::new("foreign-exec", false);
    let theirs = json!({"type": "command", "command": "/usr/local/bin/audit",
        "args": ["--log", "/var/log/--cairn-managed-backup.txt"]});
    // Doctor needs a config: another agent's setup writes it.
    home.ok("grok", false);
    let settings = json!({"hooks": {"Stop": [{"hooks": [theirs]}]}});
    home.write(".claude/settings.json", &settings.to_string());
    let report = home
        .doctor()
        .env("PATH", &home.path)
        .env("CLAUDE_CONFIG_DIR", home.dir.join(".claude"))
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&report.stdout);
    assert_eq!(home.json(".claude/settings.json"), settings, "{report}");
    assert!(!report.contains("claude hook present"), "{report}");

    let kept = || {
        let text = home.json(".claude/settings.json").to_string();
        text.matches("--cairn-managed-backup").count()
    };
    for (step, remove) in [("setup", false), ("second setup", false), ("remove", true)] {
        home.ok("claude", remove);
        assert_eq!(kept(), 1, "{step}");
    }
}

/// 0.2.0: `cairn uninstall` takes Cairn out of every agent, then its settings and itself.
#[cfg(unix)]
#[test]
fn uninstall_leaves_this_computer_as_it_was() {
    let home = Home::new("uninstall", true);
    for (file, text) in [
        (".claude/CLAUDE.md", "Be brief.\n"),
        (".claude/settings.json", "{\n  \"model\": \"opus\"\n}\n"),
        (".codex/config.toml", "model = \"x\" # mine\n"),
        (".codex/AGENTS.md", "Use tabs.\n"),
        (".config/opencode/AGENTS.md", "No emoji.\n"),
        (".gemini/config/AGENTS.md", "Ask first.\n"),
        (".grok/AGENTS.md", "Be kind.\n"),
        (".hermes/SOUL.md", "You are Hermes.\n"),
        (".hermes/config.yaml", "model: y\nplugins: {}\n"),
        (".bashrc", "alias ll='ls -l'\n"),
    ] {
        home.write(file, text);
    }
    let before = home.snapshot(".");
    for agent in [
        "claude",
        "codex",
        "opencode",
        "grok",
        "antigravity",
        "hermes",
    ] {
        home.ok(agent, false);
    }
    // What the install script does.
    let place = home.dir.join(".local/bin/cairn");
    fs::create_dir_all(place.parent().unwrap()).unwrap();
    fs::copy(EXE, &place).unwrap();
    let line = format!(
        "export PATH=\"{}:$PATH\" # cairn\n",
        place.parent().unwrap().display()
    );
    home.write(".bashrc", &format!("alias ll='ls -l'\n{line}"));
    home.write(".config/cairn/hook-state/x.json", "{}");
    // A server here stays until somebody takes it down.
    home.write(".config/cairn/server/.env", "CAIRN_VERSION='0.2.0'\n");
    let uninstall = || {
        let base = command(&home.dir.join(".config"));
        let cmd = std::process::Command::new(&place)
            .envs(
                base.get_envs()
                    .filter_map(|(name, value)| Some((name, value?))),
            )
            .env("HOME", &home.dir)
            .env("USERPROFILE", &home.dir)
            .env("PATH", &home.path)
            .env("CODEX_HOME", home.dir.join(".codex"))
            .env("CLAUDE_CONFIG_DIR", home.dir.join(".claude"))
            .env("CAIRN_V2", "1")
            .arg("uninstall")
            .output()
            .unwrap();
        assert!(cmd.status.success(), "{cmd:?}");
        String::from_utf8(cmd.stdout).unwrap()
    };
    let said = uninstall();
    assert!(
        said.contains("The server stays") && place.exists(),
        "{said}"
    );
    assert!(!home.config().exists());
    fs::remove_dir_all(home.dir.join(".config/cairn")).unwrap();

    let said = uninstall();
    assert!(said.contains("Program removed"), "{said}");
    let after = home.snapshot(".");
    let names =
        |all: &[(PathBuf, Vec<u8>)]| all.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>();
    let extra: Vec<PathBuf> = names(&after)
        .into_iter()
        .filter(|path| !names(&before).contains(path))
        .collect();
    // Setup makes a list for its own entry, and it can't know later that nobody had an empty one.
    fn without_empty(value: &mut Value) {
        if let Value::Object(fields) = value {
            fields.values_mut().for_each(without_empty);
            fields.retain(|_, value| *value != json!([]) && *value != json!({}));
        }
    }
    let parsed = |path: &PathBuf, bytes: &[u8]| {
        let mut value: Value = match path.extension()?.to_str()? {
            "json" => serde_json::from_slice(bytes).ok()?,
            "yaml" => yaml_serde::from_slice(bytes).ok()?,
            _ => return None,
        };
        without_empty(&mut value);
        Some(value)
    };
    for (path, text) in &before {
        let now = fs::read(path).unwrap_or_default();
        let name = path.display();
        match parsed(path, text) {
            Some(was) => assert_eq!(Some(was), parsed(path, &now), "{name}"),
            None => {
                let (now, was) = (String::from_utf8_lossy(&now), String::from_utf8_lossy(text));
                assert_eq!(now.trim_end(), was.trim_end(), "{name}");
            }
        }
    }
    for path in extra {
        // The stand-in for OpenCode keeps its own notes.
        if path.ends_with(".opencode-fixture-state") {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap_or_default();
        assert!(
            !text.to_lowercase().contains("cairn"),
            "{}: {text}",
            path.display()
        );
    }
}
