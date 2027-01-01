//! `cairn setup --agent`: installs or removes Cairn's MCP entry, permissions, instructions and
//! hooks in supported agents (apps/docs/content/v{version}/users/agents/index.md#setup). Cairn marks its own
//! MCP registrations and hooks. Setup checks for conflicts before running a native MCP command
//! and applying the file edits. Credentials stay in the Cairn config.

pub(crate) mod antigravity;
pub(crate) mod claude;
mod codex;
pub(crate) mod grok;
pub(crate) mod hermes;
mod jsonc;
mod opencode;

use crate::{Config, Error, create_private_dir, selected_config_path, write_private};
use cairn_core::id::hex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, io};

pub use cairn_core::account::AGENTS;
pub(crate) const MARKER: &str = "CAIRN_SETUP_MANAGED";
// The host can rewrite its config. Keep grant ownership with the marked MCP registration.
const APPROVAL_MARKER: &str = "CAIRN_SETUP_APPROVAL";
pub(crate) const MANAGED_FLAG: &str = "--cairn-managed";
pub(crate) const KEEP_NATIVE_MEMORY: &str = "--keep-native-memory";
pub(crate) const UNMARKED: &str =
    "an unmarked cairn MCP entry exists; rename or remove it explicitly";
const NATIVE_TIMEOUT: Duration = Duration::from_secs(20);

type R<T> = Result<T, String>;

/// Files to write, an optional native MCP command, and a follow-up step that can read its output files.
struct Plan {
    files: Vec<(PathBuf, String)>,
    native: Option<Vec<String>>,
    after: Option<After>,
}

type After = Box<dyn FnOnce(&mut Vec<(PathBuf, String)>) -> R<()>>;

pub(crate) struct Ctx<'a> {
    agent: &'a str,
    remove: bool,
    exe: &'a str,
    config: &'a Path,
    home: PathBuf,
    keep_native_memory: bool,
    gateway: bool,
    /// Claude Code's hooks as a program with `args`, started without a shell: Windows only.
    exec_form: bool,
}

impl Ctx<'_> {
    /// `$VAR` when it is set and not empty.
    fn dir(&self, var: &str) -> Option<PathBuf> {
        env::var_os(var)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }

    /// The MCP server entry env; the marker lets later runs recognise the entry as ours.
    fn mcp_env(&self) -> Map<String, Value> {
        let base = self
            .config
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new("."));
        let mut env = Map::new();
        if crate::v2::on() {
            env.insert(crate::CONFIG_ENV.into(), json!(self.config));
        } else {
            env.insert("XDG_CONFIG_HOME".into(), json!(base));
        }
        env.insert(MARKER.into(), json!("1"));
        env
    }

    /// `<exe> hook <Event> --agent <a> --config <cfg> --cairn-managed`, one word each.
    fn hook_words(&self, event: &str) -> Vec<String> {
        let config = self.config.to_string_lossy();
        let mut words = [
            self.exe,
            "hook",
            event,
            "--agent",
            self.agent,
            "--config",
            &config,
            MANAGED_FLAG,
        ]
        .map(str::to_owned)
        .to_vec();
        // Remember the opt-out on an owned handler so refresh can preserve it.
        if self.keep_native_memory && matches!(event, "SessionStart" | "PreToolUse") {
            words.push(KEEP_NATIVE_MEMORY.to_owned());
        }
        words
    }

    /// The words as one line for the shell the host runs it in.
    fn hook_command(&self, event: &str) -> String {
        let config = self.config.to_string_lossy();
        match command_shell(self.agent, cfg!(windows), env::var("GROK_SHELL").ok()) {
            Quoting::Posix => self
                .hook_words(event)
                .iter()
                .map(|word| quote(word))
                .collect::<Vec<_>>()
                .join(" "),
            Quoting::PowerShell => windows_command(self.exe, event, self.agent, &config),
            Quoting::Cmd => cmd_command(self.exe, event, self.agent, &config),
        }
    }

    /// One command handler of a hooks.json.
    fn hook_handler(&self, event: &str, timeout: u32) -> Value {
        if self.exec_form {
            let mut words = self.hook_words(event);
            let program = words.remove(0);
            return json!({"type": "command", "command": program, "args": words, "timeout": timeout});
        }
        let mut handler =
            json!({"type": "command", "command": self.hook_command(event), "timeout": timeout});
        if cfg!(windows) && self.agent == "codex" {
            let config = self.config.to_string_lossy();
            handler["commandWindows"] =
                windows_command(self.exe, event, self.agent, &config).into();
        }
        handler
    }
}

/// The quoting a host's shell reads in a hook's `command`.
#[derive(Debug, PartialEq)]
enum Quoting {
    Posix,
    PowerShell,
    Cmd,
}

/// On Windows, Grok Build runs `command` with PowerShell unless `GROK_SHELL` names Git Bash
/// (xai-org/grok-build, crates/codegen/xai-grok-config/src/shell.rs), and Antigravity with
/// cmd.exe (antigravity.google/docs/hooks). Claude Code and Codex have their own Windows forms.
fn command_shell(agent: &str, windows: bool, grok_shell: Option<String>) -> Quoting {
    let git_bash = grok_shell.is_some_and(|name| {
        ["bash", "gitbash", "git-bash"].contains(&name.trim().to_ascii_lowercase().as_str())
    });
    match agent {
        "grok" if windows && !git_bash => Quoting::PowerShell,
        "antigravity" if windows => Quoting::Cmd,
        _ => Quoting::Posix,
    }
}

/// Whether PowerShell and cmd.exe both take this path without quotes.
fn plain_word(path: &str) -> bool {
    path.chars()
        .all(|c| c.is_alphanumeric() || r"\/:._-".contains(c))
}

/// Antigravity's form. cmd.exe has no `&`, and quotes appear only where a path needs them. A
/// quoted program starts with `@`, or cmd.exe would take the line's first and last quote for a
/// pair around it.
fn cmd_command(exe: &str, event: &str, agent: &str, config: &str) -> String {
    let program = if plain_word(exe) {
        exe.to_owned()
    } else {
        format!("@\"{exe}\"")
    };
    let config = if plain_word(config) {
        config.to_owned()
    } else {
        format!("\"{config}\"")
    };
    format!("{program} hook {event} --agent {agent} --config {config} {MANAGED_FLAG}")
}

/// PowerShell's form: Codex's `commandWindows` and Grok Build's `command`. Codex runs it with
/// `powershell -Command`, or with `cmd.exe /C` when it has no PowerShell, and neither reads POSIX
/// quoting. A program path without shell characters stays unquoted, which both run; any other
/// needs PowerShell's `&`.
fn windows_command(exe: &str, event: &str, agent: &str, config: &str) -> String {
    let plain_exe = plain_word(exe);
    // Both shells read a double-quoted path, but PowerShell expands `$` and backticks in it and
    // ends it at a typographic quote, and cmd.exe expands `%NAME%`.
    let special = ['$', '`', '%', '\u{201c}', '\u{201d}', '\u{201e}'];
    let (program, config) = if plain_exe && !config.contains(special) {
        (exe.to_owned(), format!("\"{config}\""))
    } else {
        (
            format!("& {}", powershell_quote(exe)),
            powershell_quote(config),
        )
    };
    format!("{program} hook {event} --agent {agent} --config {config} {MANAGED_FLAG}")
}

/// A PowerShell single-quoted string. Typographic apostrophes end one too, so all are doubled.
fn powershell_quote(word: &str) -> String {
    let mut quoted = String::from("'");
    for c in word.chars() {
        if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
            quoted.push(c);
        }
        quoted.push(c);
    }
    quoted.push('\'');
    quoted
}

/// POSIX shell quoting of one word (`shlex.quote`).
fn quote(word: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if !word.is_empty() && word.chars().all(safe) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r#"'"'"'"#))
    }
}

/// An entry is ours when its env (`env`, or `environment` for OpenCode) carries the marker.
pub(crate) fn owned(entry: &Value) -> bool {
    let env = entry.get("environment").or_else(|| entry.get("env"));
    env.and_then(|env| env.get(MARKER)) == Some(&json!("1"))
}

/// Whether a file Cairn writes starts with its marker line. `lines` drops a CRLF ending too: a
/// Windows build embeds the plugin files as Git checked them out.
pub(crate) fn starts_with_line(text: &str, marker: &str) -> bool {
    text.lines().next() == Some(marker)
}

pub(crate) fn read(path: &Path) -> R<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

/// `path` as a host JSON file: edits run on its text by span (`jsonc::put`, `push`, `delete`),
/// so every other byte, key order and number spelling stays. `change` gets the text (`{}` for a
/// missing or empty file) and the parsed root; an edit that changes nothing returns the file as
/// it is, so a no-op never creates it.
pub(crate) fn edit_json(
    path: &Path,
    change: impl FnOnce(&str, &Map<String, Value>) -> R<String>,
) -> R<String> {
    let raw = read(path)?;
    let base = if raw.trim().is_empty() { "{}\n" } else { &raw };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let root = match serde_json::from_str(base) {
        Ok(Value::Object(map)) => map,
        Ok(_) => return Err(format!("{name} must contain a JSON object")),
        Err(error) => return Err(format!("{name} is not valid JSON: {error}")),
    };
    let edited = change(base, &root)?;
    Ok(if edited == base { raw } else { edited })
}

/// The `mcpServers.cairn` entry of a Claude file: set, or removed. An entry that is not ours is
/// refused, also on removal.
pub(crate) fn mcp_text(path: &Path, entry: &Value, remove: bool) -> R<String> {
    edit_json(path, |text, root| {
        let servers = match root.get("mcpServers") {
            None => None,
            Some(Value::Object(servers)) => Some(servers),
            Some(_) => return Err("mcpServers must be an object".into()),
        };
        if servers
            .and_then(|servers| servers.get("cairn"))
            .is_some_and(|existing| !owned(existing))
        {
            return Err(UNMARKED.into());
        }
        let path = ["mcpServers", "cairn"];
        if remove {
            jsonc::delete(text, &path)
        } else {
            jsonc::put(text, &path, entry)
        }
    })
}

/// What a hook handler runs, as one line: `command` and, in Claude Code's exec form, its `args`.
pub(crate) fn command_line(handler: &Value) -> String {
    let args = handler["args"].as_array().into_iter().flatten();
    std::iter::once(&handler["command"])
        .chain(args)
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether a hook handler is Cairn's. In Claude Code's exec form one argument is the flag; a shell
/// line carries it in its text.
pub(crate) fn managed(handler: &Value) -> bool {
    match handler["args"].as_array() {
        Some(args) => args.iter().any(|arg| arg == MANAGED_FLAG),
        None => handler["command"]
            .as_str()
            .is_some_and(|command| command.contains(MANAGED_FLAG)),
    }
}

/// Whether a hook or plugin file holds a hook of Cairn's: a JSON file handler by handler, any
/// other by its text.
pub(crate) fn holds_managed(text: &str) -> bool {
    match jsonc::read(text) {
        Ok(json) => {
            let mut found = Vec::new();
            managed_handlers(&json.value, &mut found);
            !found.is_empty()
        }
        Err(_) => text.contains(MANAGED_FLAG),
    }
}

/// Why Cairn's entry in `text`, an agent's hook or plugin file, is in a form known to fail on
/// Windows. It only reads the text, so it cannot say that a hook runs. The version and the
/// variable are what setup would go by.
pub(crate) fn hook_problem(
    agent: &str,
    text: &str,
    windows: bool,
    claude_version: impl FnOnce() -> Option<[u32; 3]>,
    grok_shell: Option<String>,
) -> Option<&'static str> {
    const VERBATIM_PATH: &str = r"hook names cairn with a \\?\ path";
    if !windows {
        return None;
    }
    // The plugin files carry the program's path as a JSON string.
    let plugin_line = match agent {
        "opencode" => Some("const EXE = "),
        "hermes" => Some("EXE, CONFIG = "),
        _ => None,
    };
    if let Some(start) = plugin_line {
        let value = text.lines().find_map(|line| line.strip_prefix(start))?;
        return value.contains(r"\\\\?\\").then_some(VERBATIM_PATH);
    }
    let root = jsonc::read(text).ok()?.value;
    let mut handlers = Vec::new();
    managed_handlers(&root, &mut handlers);
    let verbatim = |command: &Value| command.as_str().is_some_and(|c| c.contains(r"\\?\"));
    if handlers
        .iter()
        .any(|h| verbatim(&h["command"]) || verbatim(&h["commandWindows"]))
    {
        return Some(VERBATIM_PATH);
    }
    match agent {
        "codex" => handlers
            .iter()
            .any(|h| h["commandWindows"].is_null())
            .then_some("hook has no command for Windows"),
        "claude" => (handlers.iter().any(|h| h["args"].is_null())
            && claude_version().is_none_or(|version| version >= EXEC_FORM_SINCE))
        .then_some("hook is in the shell form, which needs Git Bash"),
        "grok" | "antigravity" => {
            let posix = command_shell(agent, windows, grok_shell) == Quoting::Posix;
            handlers
                .iter()
                .filter_map(|h| h["command"].as_str())
                .any(|command| command.starts_with('\'') != posix)
                .then_some("hook command is quoted for another shell")
        }
        _ => None,
    }
}

/// Every handler of Cairn's in a hooks file, however a host nests them.
fn managed_handlers<'a>(value: &'a Value, found: &mut Vec<&'a Value>) {
    if value["command"].is_string() && managed(value) {
        found.push(value);
    }
    match value {
        Value::Array(values) => values.iter().for_each(|v| managed_handlers(v, found)),
        Value::Object(fields) => fields.values().for_each(|v| managed_handlers(v, found)),
        _ => {}
    }
}

/// The 0.1.5 hook entries ran `<config dir>/hook/run-hook`, a wrapper with no
/// `--cairn-managed` flag that execs the deleted Python script.
fn legacy_run_hook(handler: &Value) -> bool {
    let command = handler
        .get("command")
        .map_or(String::new(), Value::to_string);
    command.contains("cairn/hook/run-hook") || command.contains("cairn\\\\hook\\\\run-hook")
}

/// Replaces the Cairn hook handlers of every event; other handlers and groups stay. The
/// `--cairn-managed` marker also finds the retired Python hook's entries, and the legacy
/// `run-hook` path its 0.1.5 wrapper's, so a re-setup replaces them. Only the touched groups
/// change in the file.
pub(crate) fn hooks_text(path: &Path, ctx: &Ctx, events: &[(&str, u32)]) -> R<String> {
    let ours = |handler: &Value| legacy_run_hook(handler) || managed(handler);
    let wanted = |event: &str| match (ctx.remove, events.iter().find(|e| e.0 == event)) {
        (false, Some((_, timeout))) if event == "PreToolUse" => Some(pre_tool_hook(ctx, *timeout)),
        (false, Some((_, timeout))) => {
            let mut group = json!({"hooks": [ctx.hook_handler(event, *timeout)]});
            if event == "PostToolUse" && ctx.agent != "grok" {
                let answer = match ctx.agent {
                    "claude" => "|AskUserQuestion",
                    "codex" => "|request_user_input",
                    _ => "",
                };
                group["matcher"] = json!(format!(
                    "Bash|bash|Edit|edit|Write|write|MultiEdit|apply_patch|Read|read|mcp__cairn__memory_save|mcp__cairn__memory_search|mcp__cairn__memory_get|mcp__cairn__memory_feedback{answer}"
                ));
            }
            if event == "PostToolUseFailure" {
                group["matcher"] = json!("Bash");
            }
            Some(group)
        }
        _ => None,
    };
    edit_hooks(path, &ours, &wanted)
}

fn pre_tool_hook(ctx: &Ctx, timeout: u32) -> Value {
    let matcher = match ctx.agent {
        "claude" if !ctx.keep_native_memory => format!(
            "Bash|{}|{}",
            crate::claude_memory::WRITE_TOOLS,
            claude::session_tools()
        ),
        "claude" => format!("Bash|{}", claude::session_tools()),
        _ => "Bash".to_owned(),
    };
    json!({
        "matcher": matcher,
        "hooks": [ctx.hook_handler("PreToolUse", timeout)]
    })
}

/// Drops the handlers `ours` matches from every event and appends the `wanted` group, if any.
fn edit_hooks(
    path: &Path,
    ours: &dyn Fn(&Value) -> bool,
    wanted: &dyn Fn(&str) -> Option<Value>,
) -> R<String> {
    const ALL: [&str; 8] = [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PostToolUseFailure",
        "Stop",
        "PreCompact",
        "SessionEnd",
    ];
    edit_json(path, |text, root| {
        let none = Map::new();
        let hooks = match root.get("hooks") {
            None => &none,
            Some(Value::Object(hooks)) => hooks,
            Some(_) => return Err("hooks must be an object".into()),
        };
        let mut text = text.to_owned();
        for event in ALL {
            let groups = match hooks.get(event) {
                None => &[][..],
                Some(Value::Array(groups)) => groups,
                Some(_) => return Err(format!("{event} must be an array")),
            };
            let (mut rewritten, mut dropped) = (Vec::new(), Vec::new());
            for (index, group) in groups.iter().enumerate() {
                let handlers = group.get("hooks").and_then(Value::as_array);
                let (true, Some(handlers)) = (group.is_object(), handlers) else {
                    return Err(format!("invalid {event} hook group"));
                };
                if handlers.iter().any(|h| !h.is_object()) {
                    return Err(format!("invalid {event} hook handler"));
                }
                let others: Vec<Value> = handlers.iter().filter(|h| !ours(h)).cloned().collect();
                if others.len() == handlers.len() {
                    continue;
                }
                if others.is_empty() {
                    dropped.push(index);
                } else {
                    rewritten.push((index, others));
                }
            }
            let wanted = wanted(event);
            // Already exactly ours: leave the file's bytes alone.
            if rewritten.is_empty()
                && dropped.len() == usize::from(wanted.is_some())
                && wanted.as_ref() == dropped.first().map(|index| &groups[*index])
            {
                continue;
            }
            for (index, others) in rewritten {
                let at = ["hooks", event, &index.to_string(), "hooks"];
                text = jsonc::put(&text, &at, &Value::Array(others))?;
            }
            for index in dropped.iter().rev() {
                text = jsonc::delete(&text, &["hooks", event, &index.to_string()])?;
            }
            if let Some(group) = wanted {
                text = jsonc::push(&text, &["hooks", event], &group)?;
            }
        }
        Ok(text)
    })
}

pub(crate) const INSTRUCTION_BEGIN: &str = "<!-- cairn:begin -->";
const INSTRUCTION_END: &str = "<!-- cairn:end -->";

fn instruction_span(text: &str) -> Result<Option<Range<usize>>, &'static str> {
    let mut begins = text.match_indices(INSTRUCTION_BEGIN);
    let mut ends = text.match_indices(INSTRUCTION_END);
    match (begins.next(), ends.next()) {
        (None, None) => Ok(None),
        (Some((start, _)), Some((end, _)))
            if start < end && begins.next().is_none() && ends.next().is_none() =>
        {
            Ok(Some(start..end + INSTRUCTION_END.len()))
        }
        _ => Err("malformed Cairn markers; repair the marked block first"),
    }
}

fn instruction_block() -> String {
    let content = crate::tools::instructions().trim_end();
    format!("{INSTRUCTION_BEGIN}\n{content}\n{INSTRUCTION_END}")
}

pub(crate) fn instruction_issue(path: &Path) -> Option<&'static str> {
    let Ok(text) = read(path) else {
        return Some("could not read the Cairn instruction file");
    };
    match instruction_span(&text) {
        Ok(Some(span)) => (text[span] != instruction_block())
            .then_some("Cairn instruction block is edited or stale"),
        Ok(None) => Some("Cairn instruction block is missing"),
        Err(problem) => Some(problem),
    }
}

fn instruction_file(path: PathBuf, remove: bool) -> R<(PathBuf, String)> {
    let mut text = read(&path)?;
    if let Some(mut span) = instruction_span(&text)? {
        if text[span.end..].starts_with('\n') {
            span.end += 1;
        }
        text.replace_range(span, "");
    }
    if !remove {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&instruction_block());
        text.push('\n');
    }
    Ok((path, text))
}

/// The executable of a native agent CLI on `PATH`.
pub(crate) fn which(name: &str) -> Option<PathBuf> {
    // Windows runs `codex` as `codex.exe` or `codex.cmd`; a bare `codex` there is a shell script.
    let extensions = cfg!(windows)
        .then(|| env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned()));
    find_program(&env::var_os("PATH")?, extensions.as_deref(), name)
}

/// The first folder of `path` that has `name`, under one of `extensions` when there are any.
fn find_program(path: &OsStr, extensions: Option<&str>, name: &str) -> Option<PathBuf> {
    env::split_paths(path).find_map(|dir| match extensions {
        None => Some(dir.join(name)).filter(|file| file.is_file()),
        Some(list) => list
            .split(';')
            .filter(|extension| !extension.is_empty())
            .map(|extension| dir.join(format!("{name}{extension}")))
            .find(|file| file.is_file()),
    })
}

/// The command an agent's CLI installs.
fn cli_name(agent: &'static str) -> &'static str {
    match agent {
        "antigravity" => "agy",
        other => other,
    }
}

/// Its name for people.
pub fn label(agent: &str) -> &str {
    match agent {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "grok" => "Grok Build",
        "antigravity" => "Antigravity CLI",
        "hermes" => "Hermes Agent",
        other => other,
    }
}

/// Where one agent keeps what setup writes.
pub(crate) struct AgentPaths {
    pub agent: &'static str,
    pub folder: PathBuf,
    /// The files that can hold the MCP entry, or for Hermes the memory provider.
    pub mcp: Vec<PathBuf>,
    pub hook: PathBuf,
    pub instruction: &'static str,
}

impl AgentPaths {
    pub(crate) fn has_mcp(&self) -> bool {
        // Hermes uses Cairn's memory provider tools instead of an MCP entry.
        if self.agent == "hermes" {
            return hermes::provider_set(&self.mcp[0]);
        }
        self.mcp
            .iter()
            .any(|file| fs::read_to_string(file).is_ok_and(|text| text.contains(MARKER)))
    }

    pub(crate) fn cli_found(&self) -> bool {
        which(cli_name(self.agent)).is_some()
    }
}

pub(crate) fn agent_paths(home: &Path) -> [AgentPaths; AGENTS.len()] {
    let dir = |var: &str, default: PathBuf| {
        env::var_os(var)
            .filter(|value| !value.is_empty())
            .map_or(default, PathBuf::from)
    };
    let claude = crate::claude_memory::config_dir(home);
    let claude_json = if env::var_os("CLAUDE_CONFIG_DIR").is_some_and(|dir| !dir.is_empty()) {
        claude.join(".claude.json")
    } else {
        home.join(".claude.json")
    };
    let codex = dir("CODEX_HOME", home.join(".codex"));
    let opencode = dir("XDG_CONFIG_HOME", home.join(".config")).join("opencode");
    let grok = grok::config_dir(home);
    let antigravity = antigravity::config_dir(home);
    let hermes = hermes::config_dir(home);
    let paths = |agent, folder, mcp, hook, instruction| AgentPaths {
        agent,
        folder,
        mcp,
        hook,
        instruction,
    };
    [
        paths(
            "claude",
            claude.clone(),
            vec![claude_json],
            claude.join("settings.json"),
            "CLAUDE.md",
        ),
        paths(
            "codex",
            codex.clone(),
            vec![codex.join("config.toml")],
            codex.join("hooks.json"),
            "AGENTS.md",
        ),
        paths(
            "opencode",
            opencode.clone(),
            vec![
                opencode.join("opencode.json"),
                opencode.join("opencode.jsonc"),
            ],
            opencode.join("plugins/cairn/index.js"),
            "AGENTS.md",
        ),
        paths(
            "grok",
            grok.clone(),
            vec![grok.join("config.toml")],
            grok::hook_file(home),
            "AGENTS.md",
        ),
        paths(
            "antigravity",
            antigravity.clone(),
            vec![antigravity.join("mcp_config.json")],
            antigravity::hook_file(home),
            "AGENTS.md",
        ),
        paths(
            "hermes",
            hermes.clone(),
            vec![hermes.join("config.yaml")],
            hermes::hook_file(home),
            "SOUL.md",
        ),
    ]
}

/// One supported agent as this device has it.
pub struct Detected {
    pub agent: &'static str,
    /// The command looked for on `PATH`.
    pub cli: &'static str,
    pub found: bool,
    /// The files that hold Cairn's parts; empty when Cairn is not set up for this agent.
    pub files: Vec<PathBuf>,
}

pub fn detect(home: &Path) -> [Detected; AGENTS.len()] {
    let holds =
        |file: &PathBuf, part: &str| fs::read_to_string(file).is_ok_and(|text| text.contains(part));
    agent_paths(home).map(|paths| {
        let mut files = Vec::new();
        // The same test as `doctor`: an instruction block alone is not a setup.
        let hooked = fs::read_to_string(&paths.hook).is_ok_and(|text| holds_managed(&text));
        if paths.has_mcp() || hooked {
            let hermes = paths.agent == "hermes";
            files.extend(
                paths
                    .mcp
                    .iter()
                    .filter(|file| {
                        if hermes {
                            paths.has_mcp()
                        } else {
                            holds(file, MARKER)
                        }
                    })
                    .cloned(),
            );
            files.extend(hooked.then(|| paths.hook.clone()));
            match paths.agent {
                // Removal takes the permission back only where Cairn added it, which its MCP
                // entry records.
                "antigravity" if paths.mcp.iter().any(|file| holds(file, APPROVAL_MARKER)) => {
                    let settings = antigravity::settings_file(home);
                    files.extend(holds(&settings, antigravity::RULE).then_some(settings));
                }
                "hermes" => {
                    let manifest = paths.hook.with_file_name("plugin.yaml");
                    files.extend(holds(&manifest, MARKER).then_some(manifest));
                }
                _ => {}
            }
            let instruction = paths.folder.join(paths.instruction);
            files.extend(holds(&instruction, INSTRUCTION_BEGIN).then_some(instruction));
        }
        Detected {
            agent: paths.agent,
            cli: cli_name(paths.agent),
            found: paths.cli_found(),
            files,
        }
    })
}

pub fn home_dir() -> Result<PathBuf, Error> {
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| Error::Config("no home directory (set HOME)".to_owned()))
}

/// The selected config file as it is on disk; `Null` when there is none.
fn stored(path: &Path) -> Result<Value, Error> {
    match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw)
            .map_err(|_| Error::Config(format!("{} is not valid JSON", path.display()))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Value::Null),
        Err(error) => Err(Error::Config(format!(
            "cannot read {}: {error}",
            path.display()
        ))),
    }
}

fn field<'a>(stored: &'a Value, name: &str) -> Option<&'a str> {
    stored
        .get(name)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
}

/// The saved server URL, and whether a device token is saved with it.
pub fn saved_server() -> Result<(Option<String>, bool), Error> {
    let stored = stored(&selected_config_path()?)?;
    Ok((
        field(&stored, "url").map(str::to_owned),
        field(&stored, "token").is_some(),
    ))
}

/// The URL rules of the config file, without saving anything.
pub fn check_url(url: &str) -> Result<(), Error> {
    crate::normalize_url(url).map(drop)
}

pub fn same_url(one: &str, other: &str) -> bool {
    crate::normalize_url(one).is_ok_and(|one| one == other)
}

pub struct Saved {
    pub url: String,
    pub path: PathBuf,
    pub has_token: bool,
}

/// Saves what was given and keeps the rest of the file. A URL on its own keeps a saved token,
/// and never asks for one.
pub fn save_server(url: Option<&str>, token: Option<&str>) -> Result<Saved, Error> {
    let path = selected_config_path()?;
    let mut body = match stored(&path) {
        // Both replace all that matters, so a broken file is overwritten.
        Err(_) if url.is_some() && token.is_some() => Value::Null,
        read => read?,
    };
    let url = url.or_else(|| field(&body, "url")).ok_or_else(|| {
        Error::Config("no server URL is saved; pass --url <server-url> with --token".to_owned())
    })?;
    // `Config::new` checks both; without a token there is only the URL to check.
    let (url, token) = match token.or_else(|| field(&body, "token")) {
        Some(token) => {
            let config = Config::new(url, token)?;
            (config.url, Some(config.token))
        }
        None => (crate::normalize_url(url)?, None),
    };
    if !body.is_object() {
        body = json!({});
    }
    body["url"] = json!(url);
    let has_token = token.is_some();
    if let Some(token) = token {
        body["token"] = json!(token);
    } else if let Some(fields) = body.as_object_mut() {
        // A blank one would read as a configuration with an empty token.
        fields.remove("token");
    }
    crate::write_config(&path, &body)?;
    retire_python(path.parent().unwrap_or(Path::new(".")));
    Ok(Saved {
        url,
        path,
        has_token,
    })
}

pub(crate) fn require_cli(agent: &str) -> R<PathBuf> {
    which(agent)
        .ok_or_else(|| format!("the installed {agent} CLI is required for agent setup/removal"))
}

/// Claude Code before this drops a hook's `args` and would start the program with none.
const EXEC_FORM_SINCE: [u32; 3] = [2, 1, 139];

/// The version of "2.1.358 (Claude Code)".
fn parse_version(output: &str) -> Option<[u32; 3]> {
    let mut parts = output.split_whitespace().next()?.split('.').map(str::parse);
    Some([
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    ])
}

/// The version of the `claude` on `PATH`, if there is one and it says.
pub(crate) fn claude_version(home: &Path) -> Option<[u32; 3]> {
    let mut command = Command::new(which("claude")?);
    command.arg("--version").current_dir(home);
    let (status, output) = output_within(&mut command)?;
    status.success().then(|| parse_version(&output))?
}

/// Runs `command` for at most 20 s; its status and stdout.
fn output_within(command: &mut Command) -> Option<(ExitStatus, String)> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || io::read_to_string(stdout));
    let deadline = Instant::now() + NATIVE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let output = reader.join().ok().and_then(Result::ok).unwrap_or_default();
    Some((status, output))
}

/// Runs `<agent> mcp <args>` for at most 20 s and returns its stdout.
pub(crate) fn native(agent: &str, args: &[String], home: &Path) -> R<String> {
    let exe = require_cli(agent)?;
    if agent == "codex" {
        let folder = env::var_os("CODEX_HOME")
            .filter(|v| !v.is_empty())
            .map_or(home.join(".codex"), PathBuf::from);
        create_private_dir(&folder)
            .map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
    }
    let mut command = Command::new(exe);
    command.arg("mcp").args(args).current_dir(home);
    let (status, output) = output_within(&mut command)
        .ok_or_else(|| format!("{agent} MCP command could not complete"))?;
    if status.success() {
        Ok(output)
    } else {
        Err(format!(
            "{agent} MCP command failed; check the native CLI configuration"
        ))
    }
}

/// `--env K=V ... -- <exe> mcp`, the tail of a native `mcp add`.
pub(crate) fn add_args(mut head: Vec<String>, ctx: &Ctx) -> Vec<String> {
    for (key, value) in ctx.mcp_env() {
        head.extend([
            "--env".to_owned(),
            format!("{key}={}", value.as_str().unwrap_or_default()),
        ]);
    }
    head.extend(["--".to_owned(), ctx.exe.to_owned(), "mcp".to_owned()]);
    head
}

fn plan(ctx: &Ctx) -> R<Plan> {
    match ctx.agent {
        "claude" => claude::plan(ctx),
        "codex" => codex::plan(ctx),
        "opencode" => opencode::plan(ctx),
        "grok" => grok::plan(ctx),
        "antigravity" => antigravity::plan(ctx),
        "hermes" => hermes::plan(ctx),
        _ => Err(format!("agent must be one of {}", AGENTS.join(", "))),
    }
}

/// A file as it was, or that there was none.
type Before = (PathBuf, Option<Vec<u8>>);

/// `before` gets each file that changes, so that somebody can put it back.
fn apply_and_keep(ctx: &Ctx, before: &mut Vec<Before>) -> R<String> {
    let Plan {
        mut files,
        native: command,
        after,
    } = plan(ctx)?;
    if let Some(args) = command {
        // The agent's own program writes its settings.
        let paths = agent_paths(&ctx.home);
        let of_agent = paths.into_iter().find(|paths| paths.agent == ctx.agent);
        for path in of_agent.into_iter().flat_map(|paths| paths.mcp) {
            let was = fs::read(&path).ok();
            before.push((path, was));
        }
        native(ctx.agent, &args, &ctx.home)?;
    }
    if let Some(after) = after {
        after(&mut files)?;
    }
    for (path, body) in files {
        if read(&path)? == body {
            continue;
        }
        if before.iter().all(|(known, _)| *known != path) {
            before.push((path.clone(), fs::read(&path).ok()));
        }
        // Removal leaves no empty file behind: one holding only Cairn's part carries nothing.
        if ctx.remove && is_empty_config(&body) {
            // A missing file is already the wanted state; never create an empty one.
            match fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    return Err(format!("cannot remove {}: {e}", path.display()));
                }
                _ => {}
            }
            // Setup may have created the folders too; `remove_dir` keeps one with anything in it.
            for folder in path.ancestors().skip(1) {
                if !below(&ctx.home, folder) || fs::remove_dir(folder).is_err() {
                    break;
                }
            }
            continue;
        }
        if let Some(parent) = path.parent() {
            create_private_dir(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        write_private(&path, body.as_bytes())
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    let mut done = format!(
        "Cairn {} integration {}",
        ctx.agent,
        if ctx.remove { "removed" } else { "installed" }
    );
    if ctx.agent == "hermes"
        && !ctx.remove
        && let Some(warning) = hermes::version_warning(&ctx.home)
    {
        done.push_str("\ncairn: warning: ");
        done.push_str(&warning);
    }
    if ctx.agent == "hermes" && !ctx.remove {
        // Hermes binds Cairn's hooks only when a process loads its plugins; newer Hermes runs CLI chats in
        // the profile's shared gateway process, which outlives setup.
        done.push_str(
            if hermes::gateway_profile(&hermes::config_dir(&ctx.home).join("config.yaml")) {
                "\nStart the Hermes gateway process again so it loads Cairn chat memory; a running one shows no Cairn tools until then."
            } else {
                "\nStart Hermes again so it loads Cairn's hooks; if this profile's Hermes gateway process is running, start it again too."
            },
        );
    }
    Ok(done)
}

/// Whether removal may delete `folder`: resolved through links and `..`, it is still below `root`.
pub(super) fn below(root: &Path, folder: &Path) -> bool {
    match (root.canonicalize(), folder.canonicalize()) {
        (Ok(root), Ok(real)) => real != root && real.starts_with(root),
        _ => false,
    }
}

/// Whitespace, or an empty JSON object (also an empty YAML mapping); a comment or any key is content.
pub(super) fn is_empty_config(body: &str) -> bool {
    body.trim().is_empty()
        || serde_json::from_str::<Value>(body)
            .is_ok_and(|v| v.as_object().is_some_and(Map::is_empty))
}

/// `cairn update` canonicalizes its own path, which on Windows answers `\\?\C:\…`. Shells do not
/// take that form, and setup and update must write the same commands.
fn plain_path(path: &str) -> std::borrow::Cow<'_, str> {
    if let Some(share) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}").into();
    }
    match path.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.into(),
        _ => path.into(),
    }
}

/// cmd.exe, which runs Antigravity's hooks on Windows, expands `%NAME%` even inside quotes.
fn cmd_expands(agent: &str, windows: bool, paths: [&str; 2]) -> bool {
    windows && agent == "antigravity" && paths.iter().any(|path| path.matches('%').count() > 1)
}

fn configure_with(
    agent: &str,
    remove: bool,
    keep_native_memory: Option<bool>,
    gateway: bool,
    exe: &Path,
    config: &Path,
) -> Result<String, Error> {
    let options = (remove, keep_native_memory, gateway);
    configure_and_keep(agent, options, exe, config, &mut Vec::new())
}

fn configure_and_keep(
    agent: &str,
    (remove, keep_native_memory, gateway): (bool, Option<bool>, bool),
    exe: &Path,
    config: &Path,
    before: &mut Vec<Before>,
) -> Result<String, Error> {
    let home = home_dir()?;
    let config = std::path::absolute(config).map_err(|e| Error::Config(e.to_string()))?;
    let exe = exe.to_string_lossy();
    let exe = &*plain_path(&exe);
    if !remove && cmd_expands(agent, cfg!(windows), [exe, &config.to_string_lossy()]) {
        return Err(Error::Config(
            "Antigravity runs hooks with cmd.exe, which expands %NAME% in a path; use a cairn and config path without % signs".into(),
        ));
    }
    if let Ok(configuration) = Config::load_from(&config)
        && let Err(error) = crate::hook::spool::register_before_refresh(&configuration)
    {
        eprintln!("cairn: warning: cannot record existing hook paths: {error}");
    }
    // An older Claude Code keeps the shell form; one that does not say gets the exec form.
    let exec_form = cfg!(windows) && agent == "claude";
    let older = (exec_form && !remove)
        .then(|| claude_version(&home))
        .flatten()
        .filter(|version| *version < EXEC_FORM_SINCE);
    let ctx = Ctx {
        agent,
        remove,
        exe,
        config: &config,
        gateway,
        exec_form: exec_form && older.is_none(),
        keep_native_memory: keep_native_memory.unwrap_or_else(|| {
            agent == "claude"
                && claude::keeps_native_memory(
                    &crate::claude_memory::config_dir(&home).join("settings.json"),
                )
        }),
        home,
    };
    let mut done = apply_and_keep(&ctx, before)
        .map_err(|e| Error::Config(format!("Cairn agent setup failed: {e}")))?;
    if let Some([major, minor, patch]) = older {
        done.push_str(&format!(
            "\ncairn: warning: Claude Code {major}.{minor}.{patch} is older than 2.1.139, so its hooks still need Git Bash; update Claude Code and run `cairn setup --agent claude` again."
        ));
    }
    Ok(done)
}

/// Installs or removes one agent's integration for this executable and the selected config.
pub fn configure(agent: &str, remove: bool) -> Result<String, Error> {
    let exe = env::current_exe().map_err(|e| Error::Config(e.to_string()))?;
    configure_with(agent, remove, None, false, &exe, &selected_config_path()?)
}

/// Installs one agent with the caller's choice about Claude's built-in memory writes.
pub fn install(agent: &str, keep_native_memory: bool, gateway: bool) -> Result<String, Error> {
    let exe = env::current_exe().map_err(|e| Error::Config(e.to_string()))?;
    configure_with(
        agent,
        false,
        Some(keep_native_memory),
        gateway,
        &exe,
        &selected_config_path()?,
    )
}

/// What was wrong with an agent, and whether it works now.
pub(crate) struct Mended {
    pub what: &'static str,
    pub done: Result<(), String>,
}

/// Writes Cairn's parts again where one is missing or old, and tries them. When that fails, each file is as it
/// was. Nothing for an agent that has no part of Cairn, or has them all.
pub(crate) fn mend(
    paths: &AgentPaths,
    works: impl FnOnce() -> Result<(), String>,
) -> Option<Mended> {
    let hooked = || fs::read_to_string(&paths.hook).is_ok_and(|text| holds_managed(&text));
    let instruction = paths.folder.join(paths.instruction);
    let told = fs::read_to_string(instruction).is_ok_and(|text| text.contains(INSTRUCTION_BEGIN));
    let (tools, hooks) = (paths.has_mcp(), hooked());
    if !tools && !hooks && !told {
        return None;
    }
    let mut before = Vec::new();
    let exe = env::current_exe().map_err(|error| error.to_string());
    let wrote = exe.and_then(|exe| {
        let config = selected_config_path().map_err(|error| error.to_string())?;
        configure_and_keep(
            paths.agent,
            (false, None, false),
            &exe,
            &config,
            &mut before,
        )
        .map_err(|error| error.to_string())
    });
    before.retain(|(path, was)| fs::read(path).ok() != *was);
    if wrote.is_ok() && before.is_empty() {
        return None;
    }
    let what = match (tools, hooks) {
        (false, false) => "its tools and hooks were missing",
        (false, true) => "its tools were missing",
        (true, false) => "its hooks were missing",
        (true, true) => "its entries were old",
    };
    let done = wrote.and_then(|_| match paths.has_mcp() && hooked() {
        true => works(),
        false => Err("they are still missing".to_owned()),
    });
    if done.is_err() {
        for (path, was) in &before {
            let _ = match was {
                Some(was) => write_private(path, was),
                None => fs::remove_file(path),
            };
        }
    }
    Some(Mended { what, done })
}

/// What an agent starts for one of Cairn's hooks: the program and its words. None for a plugin, which starts
/// `cairn` itself.
pub(crate) fn hook_start(file: &Path) -> Option<Vec<String>> {
    let root = jsonc::read(&fs::read_to_string(file).ok()?).ok()?.value;
    let mut handlers = Vec::new();
    managed_handlers(&root, &mut handlers);
    let handler = handlers.first()?;
    let command = handler["command"].as_str()?.to_owned();
    match handler["args"].as_array() {
        Some(args) => {
            let args = args.iter().filter_map(Value::as_str).map(str::to_owned);
            Some(std::iter::once(command).chain(args).collect())
        }
        None if cfg!(windows) => None,
        None => Some(vec!["sh".to_owned(), "-c".to_owned(), command]),
    }
}

/// Where each agent keeps the file that proves a Cairn hook is installed.
pub fn hook_files(home: &Path) -> [(&'static str, PathBuf); AGENTS.len()] {
    agent_paths(home).map(|paths| (paths.agent, paths.hook))
}

/// `cairn update`: rewrites the managed entries of every agent that already has one, so the
/// hook commands follow the new executable. One line per agent that was refreshed or failed.
pub fn refresh(exe: &Path) -> Vec<String> {
    let Some(home) = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
    else {
        return Vec::new();
    };
    let Ok(config) = selected_config_path() else {
        return Vec::new();
    };
    let mut lines = Vec::new();
    for (agent, file) in hook_files(&home) {
        if !fs::read_to_string(file).is_ok_and(|text| holds_managed(&text)) {
            continue;
        }
        lines.push(
            match configure_with(agent, false, None, false, exe, &config) {
                Ok(done) => done,
                Err(error) => format!(
                    "cairn: warning: {agent} hooks were not refreshed ({error}); run `cairn setup`"
                ),
            },
        );
    }
    retire_python(config.parent().unwrap_or(Path::new(".")));
    lines
}

/// Removes what the retired Python hook left in the config directory. A script is deleted only
/// when its checksum is the one `cairn setup` recorded in `hook/installed.json`; an edited one
/// is left with a note. An old version 2 outbox is left alone too (pre-release: not replayed).
pub fn retire_python(config_dir: &Path) {
    let hooks = config_dir.join("hook");
    // Every host, configured now or not: a 0.1.5 run-hook entry fails on each event it fires.
    if let Some(home) = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")) {
        for (agent, file) in hook_files(Path::new(&home)) {
            let Ok(before) = read(&file) else { continue };
            if !matches!(agent, "claude" | "codex") || !before.contains("run-hook") {
                continue;
            }
            let written = edit_hooks(&file, &legacy_run_hook, &|_| None).and_then(|body| {
                if body == before {
                    return Ok(());
                }
                write_private(&file, body.as_bytes()).map_err(|e| e.to_string())
            });
            if let Err(error) = written {
                eprintln!(
                    "cairn: warning: old run-hook entries in {} were not removed ({error})",
                    file.display()
                );
            }
        }
    }
    // The wrapper is Cairn's only when it runs the Python hook; a foreign file in a custom config
    // dir stays, and so does the README that goes with it.
    if fs::read_to_string(hooks.join("run-hook")).is_ok_and(|body| body.contains("cairn_hook.py")) {
        for name in ["run-hook", "README.txt"] {
            let _ = fs::remove_file(hooks.join(name));
        }
    }
    let record: Map<String, Value> = fs::read_to_string(hooks.join("installed.json"))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let mut left = false;
    for name in ["cairn_hook.py", "cairn_outbox.py", "cairn_instructions.txt"] {
        let path = hooks.join(name);
        let Ok(body) = fs::read(&path) else { continue };
        if record.get(name).and_then(Value::as_str) == Some(hex(&Sha256::digest(&body)).as_str()) {
            let _ = fs::remove_file(&path);
        } else {
            left = true;
            eprintln!(
                "cairn: note: {} is not the copy cairn installed; the old Python hook is retired, delete it yourself",
                path.display()
            );
        }
    }
    if !left {
        let _ = fs::remove_file(hooks.join("installed.json"));
        let _ = fs::remove_dir(&hooks);
    }
    for suffix in ["", "-journal", "-wal", "-shm"] {
        let _ = fs::remove_file(config_dir.join(format!("hook-state.sqlite3{suffix}")));
    }
    let outbox = env::var_os("CAIRN_OUTBOX")
        .filter(|v| !v.is_empty())
        .map_or(config_dir.join("outbox.json"), PathBuf::from);
    let old_queue = fs::read_to_string(&outbox)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .is_some_and(|queue| queue["version"] == 2);
    if old_queue {
        eprintln!(
            "cairn: note: {} is an old Python outbox (version 2); it is left untouched and not replayed",
            outbox.display()
        );
    }
}

#[cfg(test)]
mod tests;
