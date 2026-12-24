use super::{
    Ctx, EXEC_FORM_SINCE, Quoting, claude, cmd_command, command_shell, find_program, hooks_text,
    parse_version, plain_path, windows_command,
};
use serde_json::{Value, json};
use std::fs;

#[test]
fn a_windows_program_is_found_by_its_extension_and_not_by_the_bare_name() {
    let dir = std::env::temp_dir().join(format!("cairn-agent-pathext-{}", std::process::id()));
    let (first, second) = (dir.join("first"), dir.join("second"));
    for folder in [&first, &second] {
        fs::create_dir_all(folder).unwrap();
    }
    // What npm leaves on Windows: a shell script under the bare name next to the command.
    for file in [
        "first/codex",
        "second/codex.cmd",
        "second/claude.exe",
        "second/claude",
    ] {
        fs::write(dir.join(file), "").unwrap();
    }
    let path = std::env::join_paths([&first, &second]).unwrap();
    let extensions = Some(".com;.exe;.bat;.cmd");
    let found = |extensions, name| find_program(&path, extensions, name);
    assert_eq!(found(extensions, "codex"), Some(second.join("codex.cmd")));
    assert_eq!(found(extensions, "claude"), Some(second.join("claude.exe")));
    assert_eq!(found(extensions, "grok"), None);
    // Elsewhere the bare name is the program.
    assert_eq!(found(None, "codex"), Some(first.join("codex")));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_windows_hook_command_needs_powershell_only_when_a_path_does() {
    let command = |exe, config| windows_command(exe, "Stop", "codex", config);
    // Unquoted program, double-quoted config: `powershell -Command` and `cmd.exe /C` both run it.
    assert_eq!(
        command(r"C:\Tools\cairn.exe", r"C:\Users\John Smith\config.json"),
        r#"C:\Tools\cairn.exe hook Stop --agent codex --config "C:\Users\John Smith\config.json" --cairn-managed"#
    );
    // A program path with a space has to be quoted and called with `&`. PowerShell ends a
    // single-quoted string at a typographic apostrophe too.
    assert_eq!(
        command(
            r"C:\Users\John Smith\cairn.exe",
            r"C:\Users\O'Brien\O’Neil.json"
        ),
        r"& 'C:\Users\John Smith\cairn.exe' hook Stop --agent codex --config 'C:\Users\O''Brien\O’’Neil.json' --cairn-managed"
    );
    // PowerShell would expand this inside double quotes.
    assert_eq!(
        command(r"C:\Tools\cairn.exe", r"C:\$dir\config.json"),
        r"& 'C:\Tools\cairn.exe' hook Stop --agent codex --config 'C:\$dir\config.json' --cairn-managed"
    );
}

#[test]
fn a_verbatim_windows_drive_path_is_written_plain() {
    assert_eq!(plain_path(r"\\?\C:\Tools\cairn.exe"), r"C:\Tools\cairn.exe");
    // Without the prefix these would name something else.
    for path in [r"\\?\UNC\server\share\cairn.exe", "/usr/local/bin/cairn"] {
        assert_eq!(plain_path(path), path);
    }
}

#[test]
fn claude_hooks_in_exec_form_are_written_one_word_an_argument() {
    let dir = std::env::temp_dir().join(format!("cairn-agent-exec-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let settings = dir.join("settings.json");
    let user = r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"user-hook"}]}]}}"#;
    fs::write(&settings, user).unwrap();
    let config = dir.join("config dir/config.json");
    let exe = r"C:\Program Files\cairn.exe";
    let write = |exec_form, remove| -> Value {
        let ctx = Ctx {
            agent: "claude",
            remove,
            exe,
            config: &config,
            home: dir.clone(),
            keep_native_memory: true,
            gateway: false,
            exec_form,
        };
        let text = hooks_text(&settings, &ctx, &claude::EVENTS).unwrap();
        fs::write(&settings, &text).unwrap();
        serde_json::from_str(&text).unwrap()
    };

    let shell = write(false, false);
    let exec = write(true, false);
    assert_eq!(
        exec["hooks"]["PreToolUse"][0]["hooks"],
        json!([{
            "type": "command",
            "command": exe,
            "args": [
                "hook", "PreToolUse", "--agent", "claude", "--config",
                config.to_string_lossy(), "--cairn-managed", "--keep-native-memory"
            ],
            "timeout": 3,
        }])
    );
    // Each event keeps one Cairn handler: the shell form is replaced, the user's hook stays.
    for (event, _) in claude::EVENTS {
        let groups = exec["hooks"][event].as_array().unwrap();
        assert_eq!(groups.len(), 1 + usize::from(event == "Stop"), "{event}");
    }
    assert!(claude::keeps_native_memory(&settings));
    assert!(claude::has_question_hook(
        &fs::read_to_string(&settings).unwrap()
    ));
    assert_eq!(write(true, false), exec);
    assert_eq!(write(false, false), shell);
    write(true, false);
    assert_eq!(
        write(true, true),
        serde_json::from_str::<Value>(user).unwrap()
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_claude_code_version_is_read_from_its_first_word() {
    assert_eq!(parse_version("2.1.358 (Claude Code)\n"), Some([2, 1, 358]));
    assert_eq!(parse_version("claude: not found"), None);
    assert_eq!(parse_version(""), None);
    assert!([2, 1, 138] < EXEC_FORM_SINCE);
    assert!([3, 0, 0] > EXEC_FORM_SINCE);
}

#[test]
fn only_grok_build_and_antigravity_get_a_windows_shells_command() {
    // macOS and Linux keep the POSIX line for every host.
    for agent in ["claude", "codex", "grok", "antigravity"] {
        assert_eq!(command_shell(agent, false, None), Quoting::Posix, "{agent}");
    }
    // Claude Code has its exec form and Codex `commandWindows`, so `command` stays.
    assert_eq!(command_shell("claude", true, None), Quoting::Posix);
    assert_eq!(command_shell("codex", true, None), Quoting::Posix);
    assert_eq!(command_shell("grok", true, None), Quoting::PowerShell);
    assert_eq!(
        command_shell("grok", true, Some("pwsh".into())),
        Quoting::PowerShell
    );
    // Grok Build runs the POSIX line when told to use Git Bash.
    assert_eq!(
        command_shell("grok", true, Some(" GitBash ".into())),
        Quoting::Posix
    );
    assert_eq!(
        command_shell("antigravity", true, Some("bash".into())),
        Quoting::Cmd
    );
}

#[test]
fn the_cmd_exe_command_quotes_only_what_needs_it() {
    let command = |exe, config| cmd_command(exe, "Stop", "antigravity", config);
    assert_eq!(
        command(r"C:\Tools\cairn.exe", r"C:\Users\José\config.json"),
        r"C:\Tools\cairn.exe hook Stop --agent antigravity --config C:\Users\José\config.json --cairn-managed"
    );
    // A leading quote would make cmd.exe drop the first and last quote of the line.
    assert_eq!(
        command(
            r"C:\Users\John Smith\cairn.exe",
            r"C:\Users\John Smith\config.json"
        ),
        r#"@"C:\Users\John Smith\cairn.exe" hook Stop --agent antigravity --config "C:\Users\John Smith\config.json" --cairn-managed"#
    );
}
