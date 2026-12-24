use super::{
    Ctx, EXEC_FORM_SINCE, Quoting, claude, cmd_command, cmd_expands, command_shell, find_program,
    hook_problem, hooks_text, parse_version, plain_path, windows_command,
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
    let share = plain_path(r"\\?\UNC\server\share\cairn.exe");
    assert_eq!(share, r"\\server\share\cairn.exe");
    assert_eq!(plain_path("/usr/local/bin/cairn"), "/usr/local/bin/cairn");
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

#[test]
fn doctor_names_hook_forms_that_fail_on_windows_and_no_other() {
    let hooks = |handler: Value| json!({"hooks": {"Stop": [{"hooks": [handler]}]}}).to_string();
    let ours = |command: &str| hooks(json!({"type": "command", "command": command}));
    let found = |agent, text: &str, version, grok_shell: Option<&str>| {
        hook_problem(agent, text, true, || version, grok_shell.map(str::to_owned))
    };
    let (old, new) = (Some([2, 1, 138]), Some([2, 1, 139]));
    let posix = ours(r"'C:\cairn.exe' hook Stop --cairn-managed");
    let powershell = ours(r"& 'C:\a b\cairn.exe' hook Stop --cairn-managed");
    let cmd = ours(r"C:\cairn.exe hook Stop --cairn-managed");
    let exec = hooks(json!({"command": r"C:\cairn.exe", "args": ["hook", "--cairn-managed"]}));
    let codex = hooks(
        json!({"command": r"'C:\cairn.exe' hook Stop --cairn-managed",
        "commandWindows": r"C:\cairn.exe hook Stop --cairn-managed"}),
    );

    let shell_form = Some("hook is in the shell form, which needs Git Bash");
    assert_eq!(found("claude", &posix, new, None), shell_form);
    // Setup writes the exec form when the version cannot be read.
    assert_eq!(found("claude", &posix, None, None), shell_form);
    assert_eq!(found("claude", &posix, old, None), None);
    assert_eq!(found("claude", &exec, new, None), None);

    let no_windows = Some("hook has no command for Windows");
    assert_eq!(found("codex", &posix, new, None), no_windows);
    assert_eq!(found("codex", &codex, new, None), None);

    let other_shell = Some("hook command is quoted for another shell");
    assert_eq!(found("grok", &posix, new, None), other_shell);
    assert_eq!(found("grok", &powershell, new, None), None);
    assert_eq!(found("grok", &posix, new, Some("bash")), None);
    assert_eq!(found("grok", &powershell, new, Some("bash")), other_shell);
    assert_eq!(found("antigravity", &posix, new, None), other_shell);
    assert_eq!(found("antigravity", &cmd, new, None), None);

    let verbatim = Some(r"hook names cairn with a \\?\ path");
    let path = r"\\?\C:\cairn.exe";
    for agent in ["claude", "codex", "grok", "antigravity"] {
        let text = ours(&format!("'{path}' hook Stop --cairn-managed"));
        assert_eq!(found(agent, &text, old, None), verbatim, "{agent}");
    }
    let opencode = |exe: &str| format!("// plugin\nconst EXE = {}\n", json!(exe));
    let hermes = |exe: &str| format!("EXE, CONFIG = {}\n", json!([exe, r"C:\c.json"]));
    assert_eq!(found("opencode", &opencode(path), new, None), verbatim);
    assert_eq!(found("hermes", &hermes(path), new, None), verbatim);
    assert_eq!(
        found("opencode", &opencode(r"C:\cairn.exe"), new, None),
        None
    );
    assert_eq!(found("hermes", &hermes(r"C:\cairn.exe"), new, None), None);

    // Someone else's hook is theirs, and nothing is judged on macOS or Linux.
    assert_eq!(
        found("codex", &ours(&format!("'{path}' run")), new, None),
        None
    );
    for agent in [
        "claude",
        "codex",
        "grok",
        "antigravity",
        "opencode",
        "hermes",
    ] {
        let text = ours(&format!("'{path}' hook Stop --cairn-managed"));
        assert_eq!(
            hook_problem(agent, &text, false, || unreachable!(), None),
            None
        );
    }
}

#[test]
fn only_antigravity_on_windows_refuses_a_path_cmd_exe_would_expand() {
    let plain = r"C:\c.json";
    let named = r"C:\%USERNAME%\cairn.exe";
    assert!(cmd_expands("antigravity", true, [named, plain]));
    assert!(cmd_expands("antigravity", true, [plain, named]));
    // One percent sign opens no name; other shells and systems expand none.
    assert!(!cmd_expands(
        "antigravity",
        true,
        [r"C:\100%\cairn.exe", plain]
    ));
    assert!(!cmd_expands("antigravity", false, [named, plain]));
    assert!(!cmd_expands("grok", true, [named, plain]));
}
