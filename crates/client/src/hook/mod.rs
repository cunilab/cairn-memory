//! `cairn hook <Event> [--agent a] [--config p] [--cairn-managed]`: the capture and injection
//! hook of every agent host (apps/docs/content/v{version}/technical/hooks/index.md#events). The host's event arrives as JSON on stdin; stdout
//! carries only an injection reply or a tool decision. A failure writes one
//! stderr line and still exits 0.

pub(crate) mod budget;
mod event;
pub(crate) mod git;
mod inject;
mod outbox;
pub(crate) mod spool;

pub fn drain_outbox(scheduled: bool) -> Result<(), crate::Error> {
    let _running = spool::register_process();
    spool::forget_killed_processes();
    if scheduled {
        spool::run_scheduled()
    } else {
        spool::run()
    }
}
mod read_symbols;
mod readonly;
pub(crate) mod state;
mod v2;

use crate::{Client, Config, Error, claude_memory, selected_config_path, update, write_private};
use cairn_core::account::ClientKind;
use cairn_core::capture::{
    CaptureKind, ChatContext, WorkContext, redact_sensitive_content, redact_work_context,
};
use cairn_core::id::{new_id, now_seconds, sha256_hex};
use cairn_core::instructions::{
    DEFAULT_CHAT_INSTRUCTION, DEFAULT_SESSION_INSTRUCTION, DEFAULT_STOP_NUDGE,
    fill_correction_nudge, fill_stop_nudge, validate_instruction,
};
use cairn_core::process::distill::{
    HANDOFF_FILES_MAX, first_correction, has_typed_line, is_test_command,
};
use cairn_core::process::entities::{
    ENTITY_CAP, command_prefixes, command_signature, is_symbol, normalize_command,
};
use cairn_core::retrieve::brief::PROMPT_MAX_BYTES;
use cairn_core::retrieve::command::error_tail;
use cairn_core::retrieve::prompt::{bounded_query, should_recall};
use cairn_core::v2::recall::REMINDER;
use event::{Capture, Payload};
use serde_json::{Value, json};
use state::{Locked, SessionState};
use std::cell::{Cell, OnceCell, RefCell};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const OBSERVE: &str = "/cairn-memory/observe";
const SESSION_END: &str = "/cairn-memory/session/end";
const RECALL_TIMEOUT: Duration = Duration::from_secs(1);
/// Optional calls after the essential ones (prompt recall, repo state, replay) start only with this
/// much network time left: a shorter request is abandoned while the server still records it.
const LATE_CALL_MIN: Duration = Duration::from_millis(300);
/// Tool events ask for new rules at most this often per session; prompts and answers always ask.
const NEW_RULES_EVERY: i64 = 60;

/// `CAIRN_TEST_RECALL_TIMEOUT_MS` replaces a deadline in a debug build only, so a test on a
/// starved machine is not run against the product's deadline. A release build ignores it.
fn deadline(default: Duration) -> Duration {
    deadline_from(
        default,
        cfg!(debug_assertions)
            .then(|| std::env::var("CAIRN_TEST_RECALL_TIMEOUT_MS").ok())
            .flatten()
            .as_deref(),
    )
}

fn deadline_from(default: Duration, test_override: Option<&str>) -> Duration {
    test_override
        .and_then(|ms| ms.parse().ok())
        .filter(|_| cfg!(debug_assertions))
        .map_or(default, Duration::from_millis)
}
/// Orca's dispatched-worker preamble. Leading whitespace is ignored. If Orca changes this text, the session is treated like any other.
const ORCA_WORKER_PROMPT: &str =
    "You are working inside Orca, a multi-agent IDE. You are a dispatched worker.";
/// `POST /session/command-recall` rejects a command input over this many bytes.
const COMMAND_RECALL_MAX_BYTES: usize = 800;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
/// After a request got no answer, further requests are skipped (captures go straight to the
/// outbox) for this long, so a dead network costs one timeout instead of one per hook call.
const DOWN_SECONDS: i64 = 30;
const CLOSED_PAUSE_SECONDS: i64 = 300;
/// The first server version that keeps chat memory separate (`context.chat`).
const CHAT_SCOPE_SERVER: update::Version = (0, 1, 10);
const NO_PROJECT_HINT: &str =
    "Cairn: no project here (personal memory). Run cairn init to share with a project.";
/// `cairn save ...` (any path to the binary): a save through the CLI instead of the MCP tool.
fn is_cairn_save(command: &str) -> bool {
    let mut words = command.split_whitespace();
    let program = words
        .next()
        .map(|w| w.rsplit(['/', '\\']).next().unwrap_or(w));
    matches!(program, Some("cairn" | "cairn.exe")) && words.next() == Some("save")
}

struct Options {
    event: String,
    agent: String,
    config: Option<PathBuf>,
    managed: bool,
    keep_native_memory: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, Error> {
        let (event, rest) = args
            .split_first()
            .ok_or_else(|| Error::Input("hook needs an event name".to_owned()))?;
        let mut options = Self {
            event: event.clone(),
            agent: String::new(),
            config: None,
            managed: false,
            keep_native_memory: false,
        };
        let mut rest = rest.iter();
        while let Some(flag) = rest.next() {
            let mut value = || {
                rest.next()
                    .ok_or_else(|| Error::Input(format!("{flag} needs a value")))
            };
            match flag.as_str() {
                "--agent" => options.agent = value()?.clone(),
                "--config" => options.config = Some(PathBuf::from(value()?)),
                "--cairn-managed" => options.managed = true,
                crate::setup::KEEP_NATIVE_MEMORY
                    if matches!(options.event.as_str(), "SessionStart" | "PreToolUse") =>
                {
                    options.keep_native_memory = true;
                }
                other => {
                    // `--token=...` typed here: the value is never repeated.
                    let name = other.split('=').next().unwrap_or_default();
                    return Err(Error::Input(format!("unexpected hook option {name:?}")));
                }
            }
        }
        Ok(options)
    }

    /// A managed hook lets a non-empty `CAIRN_CONFIG` replace the setup-time `--config`; an
    /// unmanaged `--config` wins over `CAIRN_CONFIG`.
    fn config_path(&self) -> Result<PathBuf, Error> {
        let chosen = std::env::var("CAIRN_CONFIG").unwrap_or_default();
        match (&self.config, self.managed && !chosen.trim().is_empty()) {
            (Some(path), false) => Ok(path.clone()),
            _ => selected_config_path(),
        }
    }
}

/// `CAIRN_SESSION_ORIGIN=automation` is set: this process runs inside an automated session.
pub fn env_automated() -> bool {
    state::env_automated()
}

/// Returns the exit code. `args` is everything after `hook`.
pub fn run(args: &[String]) -> Result<i32, Error> {
    let options = Options::parse(args)?;
    if std::env::var_os(TRY).is_some() {
        return tried(&options);
    }
    budget::start(&options.agent, &options.event);
    let _running = spool::register_process();
    // Grok imports Claude's hooks. Its native Cairn hooks own capture when installed.
    if options.agent == "claude"
        && options.managed
        && std::env::var_os("GROK_HOOK_EVENT").is_some()
        && std::env::home_dir().is_some_and(|home| crate::setup::grok::hooks_installed(&home))
    {
        return Ok(0);
    }
    let handle = session(&options);
    if let Err(message) = handle {
        eprintln!("cairn hook: {message}");
    }
    Ok(0)
}

/// `cairn doctor` starts the command of a hook with this. Whoever reads the answer knows that the agent can start
/// it, and that it finds its settings. Nothing is recorded.
pub(crate) const TRY: &str = "CAIRN_HOOK_TRY";
pub(crate) const TRIED: &str = "cairn hook works";

fn tried(options: &Options) -> Result<i32, Error> {
    let raw = std::io::read_to_string(std::io::stdin())
        .map_err(|error| Error::Input(format!("cannot read hook input: {error}")))?;
    Payload::parse(&raw).map_err(Error::Input)?;
    match &options.config {
        Some(path) => Config::load_from(path)?,
        None => Config::load()?,
    };
    println!("{TRIED}");
    Ok(0)
}

fn guard_native_memory(payload: &Payload, tool: &event::Tool<'_>) {
    let key = match payload.text("tool_name") {
        Some("Write" | "Edit" | "MultiEdit") => "file_path",
        Some("NotebookEdit") => "notebook_path",
        _ => return,
    };
    if let Some(path) = tool.input_text(key)
        && claude_memory::is_memory_path(Path::new(path), payload.cwd().map(Path::new))
    {
        deny_tool(
            "claude",
            "Claude memory files are replaced by Cairn; save this with memory_save instead.",
        );
    }
}

fn deny_tool(agent: &str, reason: &str) {
    let reply = match agent {
        "antigravity" | "grok" => json!({"decision": "deny", "reason": reason}),
        "hermes" => json!({"action": "block", "message": reason}),
        _ => json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason
        }}),
    };
    println!("{reply}");
}

fn evidence_warning(error: &str) -> String {
    format!(
        "Cairn could not write its local save records ({}) and cannot safely link this save. Run cairn doctor, then retry.",
        redact_sensitive_content(error)
    )
}

fn session(options: &Options) -> Result<(), String> {
    let end_entered = (options.event == "SessionEnd").then(SystemTime::now);
    let raw = std::io::read_to_string(std::io::stdin()).map_err(|_| "cannot read hook input")?;
    let mut payload = Payload::parse(&raw)?;
    if options.agent == "hermes" {
        payload.normalize_hermes();
        if options.event == "Instruction"
            && let Some(ms) = payload.value("hook_timeout_ms").and_then(Value::as_u64)
        {
            budget::shorten(Duration::from_millis(ms.min(2000)));
        }
    }
    let chat = if options.agent == "hermes" {
        payload
            .value("chat_context")
            .map(|value| serde_json::from_value::<ChatContext>(value.clone()))
            .transpose()
            .map_err(|_| "invalid Hermes chat context")?
    } else {
        None
    };
    let claude_save = options.event == "PreToolUse"
        && options.agent == "claude"
        && payload.text("tool_name").is_some_and(|name| {
            // In 0.2.0 each tool of Cairn says for which session it is called.
            name == crate::setup::claude::SAVE_TOOL
                || crate::v2::on() && name.starts_with("mcp__cairn__")
        });
    let mut direct_save = false;
    if options.event == "PreToolUse" && !claude_save {
        let Some(tool) = payload.tool() else {
            return Ok(());
        };
        let Some(command) = tool.shell_command() else {
            if options.agent == "claude" && !options.keep_native_memory {
                guard_native_memory(&payload, &tool);
            }
            return Ok(());
        };
        direct_save = is_cairn_save(command) && !crate::v2::on();
        if options.agent == "hermes" && (!direct_save || chat.is_some()) && !crate::v2::on() {
            return Ok(());
        }
    } else if !claude_save {
        crate::warn_ignored_legacy_config();
    }
    let path = options.config_path().map_err(|e| e.to_string())?;
    let config = match Config::load_from(&path) {
        Ok(config) => config,
        // Not set up here: the hook is simply off.
        Err(_) if !path.exists() => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    if config
        .token
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("device credential must be one header token".to_owned());
    }
    if options.event == "Tool" && chat.is_none() {
        println!("{}", provider_tool(config, &payload, &options.agent));
        return Ok(());
    }
    let gateway_instruction =
        options.agent == "hermes" && options.event == "Instruction" && payload.flag("gateway");
    let cwd = match payload.cwd() {
        Some(cwd) => PathBuf::from(cwd),
        None => std::env::current_dir().map_err(|e| format!("no working folder: {e}"))?,
    };
    let local = chat.is_none() && !gateway_instruction;
    let top = local.then(|| git::top_level(&cwd)).flatten();
    let ignored = local && git::ignored(&cwd, top.as_deref());
    let agent = options.agent.as_str();
    let session_id = payload.session_id();
    let prompt = (local && matches!(options.event.as_str(), "UserPromptSubmit" | "PreInvocation"))
        .then(|| payload.prompt_text())
        .flatten();
    let first_prompt = prompt.zip(session_id).is_some_and(|(_, id)| {
        state::claim_first_prompt(&config, agent, id).unwrap_or_else(|error| {
            eprintln!("cairn hook: {error}");
            !state::session_saw_prompt(&config, agent, id)
        })
    });
    let worker_preamble = first_prompt
        && prompt.is_some_and(|text| text.trim_start().starts_with(ORCA_WORKER_PROMPT));
    if local && direct_save {
        let worker = session_id.and_then(|id| state::worker(&config, agent, id).ok());
        let known = worker.as_ref().is_some_and(|worker| worker.automated)
            || session_id.is_some_and(|id| {
                let dir = path.parent().unwrap_or(Path::new(".")).join("hook-state");
                state::session_automated(&dir, &state::key(&config.url, &config.token, agent, id))
            });
        if state::env_automated()
            || known
            || (agent == "grok" && payload.text("subagentType").is_some())
        {
            if let Some(id) = session_id
                && let Err(error) = state::note_worker(&config, agent, id, ignored)
            {
                eprintln!("cairn hook: {error}");
            }
            let reason = if ignored || worker.is_some_and(|worker| worker.ignored) {
                crate::mcp::IGNORED_SAVE
            } else {
                "Use memory_save to save from this automated session."
            };
            deny_tool(agent, reason);
            return Ok(());
        }
        if agent == "hermes" {
            return Ok(());
        }
    }
    if let Some(entered) = end_entered
        && let Some(id) = session_id
        && let Err(error) = state::end_worker(&config, agent, id, entered)
    {
        eprintln!("cairn hook: {error}");
    }
    if claude_save || ignored {
        if end_entered.is_some() {
            return Ok(());
        }
        if let Err(error) = note_session_automation(
            &config,
            &path,
            options,
            &payload,
            claude_save,
            ignored,
            worker_preamble,
        ) {
            eprintln!("cairn hook: {error}");
            if claude_save {
                deny_tool(agent, &evidence_warning(&error));
            } else if first_prompt
                && agent == "claude"
                && let Some(reply) =
                    inject::output(agent, &options.event, Some(&evidence_warning(&error)))
            {
                println!("{reply}");
            }
        }
        return Ok(());
    }
    if options.event == "Instruction" {
        if options.agent == "hermes"
            && chat.is_none()
            && let Some(reply) = hermes_instruction(config, gateway_instruction, top.as_deref())
        {
            println!("{reply}");
        }
        return Ok(());
    }
    let session_id = payload
        .session_id()
        .ok_or("hook payload requires session_id")?
        .to_owned();
    let config_dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let key = state::key(&config.url, &config.token, &options.agent, &session_id);
    let hook = Hook {
        event: &options.event,
        agent: &options.agent,
        chain: sha256_hex(&[agent, &session_id]),
        spool: spool::Spool::open(&config)
            .ok()
            .map(|spool| spool.for_agent(&options.agent)),
        chat_support: OnceCell::new(),
        config,
        config_dir,
        chat,
        key,
        session_id,
        cwd,
        top,
        context: OnceCell::new(),
        check: OnceCell::new(),
        brief_fetched: Cell::new(false),
        brief_claim: RefCell::default(),
        brief_busy: Cell::new(false),
        cards: RefCell::default(),
        payload,
        worker_preamble,
        saying: v2::Saying::default(),
    };
    let chat_tool = matches!(hook.event, "ChatSearch" | "ChatSave" | "ChatSkill");
    // Fail closed: a server older than 0.1.10 ignores `context.chat` and would treat chat
    // content as ordinary personal memory, so chat memory stays off until support is confirmed.
    if chat_tool && hook.chat.is_some() && !hook.chat_scope_supported() {
        println!(
            "{}",
            json!({"error": "Cairn chat memory is off: this server does not keep chats separate."})
        );
        return Ok(());
    }
    if chat_tool {
        if hook.chat.is_none() {
            return Err("Hermes chat tools require chat context".into());
        }
        let reply = hook.chat_tool().unwrap_or_else(|error| {
            let message = match error {
                Error::Input(message)
                | Error::Status {
                    status: 400 | 404 | 409,
                    message,
                } => redact_sensitive_content(&message),
                error if error.account_closed() => crate::ACCOUNT_CLOSED.into(),
                _ => "Cairn could not complete this chat request.".into(),
            };
            json!({"error": message})
        });
        println!("{reply}");
        return Ok(());
    }
    let text = hook.handle(first_prompt)?;
    let reply =
        inject::output(hook.agent, hook.event, text.as_deref()).map(|reply| reply.to_string());
    let printed = reply.as_deref().is_none_or(print_reply);
    // First, before any request: the record is kept and the poll lock freed without waiting.
    hook.record_cards(reply.as_deref().filter(|_| printed));
    if crate::v2::on() {
        hook.said(printed);
    }
    // Before the requests below: a hook stopped during them still leaves a drainer.
    if let Some(spool) = &hook.spool {
        let _ = spool.record_paths();
        spool.kick();
        if crate::v2::on() {
            crate::v2::files::Shelf::kick(&hook.config);
        }
    }
    if printed {
        hook.confirm_brief();
    }
    hook.report_repo_state();
    if let Some(spool) = &hook.spool {
        spool.drain_hook(hook.agent, &hook.session_id);
        spool.confirm_cards(hook.agent, &hook.session_id);
    }
    Ok(())
}

/// Writes the reply and flushes it. False when stdout is closed or fails: nothing was shown.
fn print_reply(reply: &str) -> bool {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{reply}").and_then(|()| out.flush()).is_ok()
}

fn join_cards(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first}\n{second}")),
        (first, second) => first.or(second),
    }
}

/// Fetch only the configured instruction for a new Hermes system prompt.
fn hermes_instruction(config: Config, gateway: bool, top: Option<&Path>) -> Option<Value> {
    if !gateway && !config.nudge() {
        return Some(json!({"instruction": null}));
    }
    let client = Client::identified(config, deadline(RECALL_TIMEOUT), "hermes", ClientKind::Hook);
    let field = if gateway {
        "chat_instruction"
    } else {
        "session_instruction"
    };
    let project_id = top.and_then(git::project_id);
    let reply = if let Some(project_id) = project_id {
        // The brief applies the membership check even for an admin device token.
        client
            .post(
                "/cairn-memory/session/brief",
                &json!({"context": {"project_id": project_id}}),
            )
            .ok()?["instructions"][field]
            .as_str()
            .map(str::to_owned)
    } else {
        client.get("/cairn-memory/agent-instructions").ok()?[field]["text"]
            .as_str()
            .map(str::to_owned)
    }?;
    let instruction = validate_instruction(field, &reply).ok()?;
    (!instruction.is_empty()).then(|| json!({"instruction": instruction}))
}

/// The worker record of a session, kept on this device when the folder is ignored too: it holds
/// no checkout content. An automated session's explicit save from an ignored folder, or after it
/// moved on from one, is then refused (the server never saw the session, so it cannot hold it).
/// Claude Code also records its save calls here; other hosts only the record. The Orca preamble
/// is a prefix check on the hook payload, in memory only.
fn note_session_automation(
    config: &Config,
    config_path: &Path,
    options: &Options,
    payload: &Payload,
    claude_save: bool,
    ignored: bool,
    worker_preamble: bool,
) -> Result<(), String> {
    let Some(session_id) = payload.session_id() else {
        return Ok(());
    };
    let agent = options.agent.as_str();
    let key = state::key(&config.url, &config.token, &options.agent, session_id);
    let state_dir = config_path
        .parent()
        .unwrap_or(Path::new("."))
        .join("hook-state");
    let automated = Hook::env_automated()
        || worker_preamble
        || (agent == "grok" && payload.text("subagentType").is_some())
        || state::session_automated(&state_dir, &key)
        || state::worker(config, agent, session_id)?.automated;
    let record = if automated {
        state::note_worker(config, agent, session_id, ignored)
    } else {
        Ok(())
    };
    if claude_save && let Some(tool_use_id) = payload.tool_use_id() {
        if record.is_err() {
            // A linked save could see a missing worker record and treat the call as ordinary.
            if let Err(message) = state::mark_claude_call_ambiguous(config, tool_use_id) {
                eprintln!("cairn hook: {message}");
            }
        } else {
            state::record_claude_call(config, tool_use_id, session_id)?;
        }
    }
    record
}

/// A Hermes memory-provider tool call: the MCP tool of the same name, run in the session's folder
/// (the plugin starts the hook there) and with the session id MCP would add.
fn provider_tool(config: Config, payload: &Payload, agent: &str) -> Value {
    let Some(tool) = payload
        .text("tool_name")
        .and_then(crate::tools::find_by_name)
    else {
        return json!({"error": "unknown Cairn tool"});
    };
    let mut arguments = payload
        .value("arguments")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if tool.name == "memory_save" {
        // A model can supply arbitrary arguments. Only the host envelope can name the session.
        arguments.remove("session_id");
    }
    if let Some(session) = payload.session_id()
        && matches!(tool.name, "memory_get" | "memory_feedback" | "memory_save")
    {
        arguments.insert("session_id".to_owned(), json!(session));
    }
    let hold = tool.name == "memory_save"
        && match crate::mcp::host_save_hold(&config, agent, payload.session_id()) {
            Ok(hold) => hold,
            Err(error) => return json!({"error": error.to_string()}),
        };
    let client = Client::identified(config, crate::REQUEST_TIMEOUT, agent, ClientKind::Mcp);
    crate::tools::call_in_session(&client, tool, arguments, hold, payload.session_id())
        .unwrap_or_else(|error| json!({"error": error.to_string()}))
}

/// `name` appears in `text` as a whole word or phrase, ignoring ASCII case.
fn names_word(text: &str, name: &str) -> bool {
    let haystack = text.to_ascii_lowercase();
    let needle = name.to_ascii_lowercase();
    haystack.match_indices(&needle).any(|(at, _)| {
        let before = haystack[..at].chars().next_back();
        let after = haystack[at + needle.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// The original shell command, redacted and whitespace-normalized, before entity truncation.
/// Omitted when redaction would change it or it exceeds the command-recall byte bound.
fn command_fact(raw: &str) -> Option<String> {
    let redacted = redact_sensitive_content(raw);
    if redacted != raw {
        return None;
    }
    let normalized = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() || normalized.len() > COMMAND_RECALL_MAX_BYTES {
        return None;
    }
    Some(normalized)
}

struct BriefFetch {
    text: Option<String>,
    /// The server answered. An empty brief still counts.
    ok: bool,
    /// `text` is the configured fallback line, so the caller records that it was shown.
    fallback: bool,
}

impl BriefFetch {
    fn failed(text: Option<String>) -> Self {
        Self {
            fallback: text.is_some(),
            text,
            ok: false,
        }
    }
}

struct BriefClaim {
    _lock: state::BriefLock,
    ok: bool,
    fallback: bool,
}

/// What a confirmed poll returned, kept until it is printed and recorded.
struct CardClaim {
    /// The poll lock, held until then.
    _lock: std::fs::File,
    route: spool::CardRoute,
    receipts: Vec<String>,
    text: String,
}

struct Hook<'a> {
    event: &'a str,
    /// Sent in the user agent so the console knows the device's host.
    agent: &'a str,
    config: Config,
    config_dir: PathBuf,
    chat: Option<ChatContext>,
    key: String,
    session_id: String,
    cwd: PathBuf,
    /// The checkout's top folder and work context, read from git once per hook run.
    top: Option<PathBuf>,
    context: OnceCell<WorkContext>,
    /// The brief reply's `check`: what the server wants looked up on the default branch.
    check: OnceCell<Value>,
    brief_fetched: Cell<bool>,
    /// A fetched brief waits here, with its lock, until its output is printed.
    brief_claim: RefCell<Option<BriefClaim>>,
    /// Another hook of the session holds the brief lock and has not delivered the brief yet.
    brief_busy: Cell<bool>,
    /// A confirmed poll's reply on its way to stdout.
    cards: RefCell<Option<CardClaim>>,
    chain: String,
    spool: Option<spool::Spool>,
    chat_support: OnceCell<bool>,
    payload: Payload,
    worker_preamble: bool,
    saying: v2::Saying,
}

impl Hook<'_> {
    fn new_rules(&self, has_context: bool) -> Option<String> {
        let can_inject = match (self.agent, self.event) {
            ("grok", "UserPromptSubmit") | ("antigravity", "PostToolUse") => false,
            ("hermes", "PostToolUse") => self.payload.flag("inject_result"),
            (_, "Stop") => has_context,
            (_, "SessionStart") => self.payload.text("source") == Some("compact"),
            (
                _,
                "UserPromptSubmit" | "PreInvocation" | "PreToolUse" | "PostToolUse"
                | "PostToolUseFailure",
            ) => true,
            _ => false,
        };
        // A request the client gives up on can still commit: the server would mark the card shown
        // and the session never sees it. Ask only when the whole timeout is left.
        if !can_inject
            || self.brief_fetched.get()
            || self.account_closed()
            || !self.chat_scope_supported()
            || self.server_is_down()
            || !budget::fits(RECALL_TIMEOUT)
        {
            return None;
        }
        let always = matches!(self.event, "UserPromptSubmit" | "PreInvocation")
            || self
                .payload
                .tool()
                .is_some_and(|tool| tool.question_answer(self.agent).is_some());
        let route = self.spool.as_ref().and_then(spool::Spool::card_route);
        let now = now_seconds();
        let mut state = Locked::open(&self.state_dir(), &self.key).ok()?;
        if !state.state.new_rules_supported
            || (!always
                && state
                    .state
                    .new_rules_asked_at
                    .is_some_and(|at| (0..NEW_RULES_EVERY).contains(&(now - at))))
        {
            return None;
        }
        // The confirmed route: offered by the brief or by discover, on a device that sends in
        // order. One found missing waits for a later discover.
        let confirmed = route.filter(|route| {
            (state.state.rule_cards || route.offered)
                && state.state.cards_gone_at.is_none_or(|gone| {
                    route.offered && i64::try_from(route.observed_at).is_ok_and(|at| at > gone)
                })
        });
        // The old route counts a card before it is printed: a session that used the confirmed one
        // never goes back to it.
        if confirmed.is_none() && state.state.cards_confirmed {
            return None;
        }
        let claim = match confirmed {
            Some(route) => {
                let lock = state::rules_lock(&self.state_dir(), &self.key).ok()?;
                state.state.cards_confirmed = true;
                state.state.cards_gone_at = None;
                Some((lock, route))
            }
            None => None,
        };
        state.state.new_rules_asked_at = Some(now);
        state.save().ok()?;
        drop(state);
        let body = json!({"session_id": self.session_id, "context": self.work_context()});
        if !budget::fits(RECALL_TIMEOUT) {
            return None;
        }
        let client = Client::identified(
            self.config.clone(),
            deadline(RECALL_TIMEOUT),
            self.agent,
            ClientKind::Hook,
        );
        if let Some((lock, route)) = claim {
            return self.confirmed_rules(&client, &body, lock, route);
        }
        let reply = client
            .post("/cairn-memory/session/new-rules", &body)
            .inspect_err(|error| self.note_closed(error))
            .ok()?;
        let text = reply["text"].as_str()?;
        (!text.is_empty() && text.len() <= inject::TOPIC_MAX_BYTES).then(|| text.to_owned())
    }

    /// The confirmed poll. What it offers counts only once `record_cards` sees it printed.
    fn confirmed_rules(
        &self,
        client: &Client,
        body: &Value,
        lock: std::fs::File,
        route: spool::CardRoute,
    ) -> Option<String> {
        // Read before the request: the sender removes a record once its card is confirmed.
        let printed = self.spool.as_ref()?.printed_cards(&self.session_id);
        let reply = match client
            .post(spool::CARDS, body)
            .inspect_err(|error| self.note_closed(error))
        {
            Ok(reply) => reply,
            Err(Error::Status {
                status: 404 | 405, ..
            }) => {
                self.with_state(|s| s.cards_gone_at = Some(now_seconds()));
                return None;
            }
            Err(_) => return None,
        };
        let receipts: Vec<String> = reply["receipts"]
            .as_array()?
            .iter()
            .filter_map(|id| id.as_str().map(str::to_owned))
            .collect();
        let text = reply["text"]
            .as_str()
            .filter(|text| !text.is_empty() && text.len() <= inject::TOPIC_MAX_BYTES)?;
        // All of them were printed before: only their confirmation is left.
        if receipts.iter().all(|id| printed.contains(id)) {
            return None;
        }
        *self.cards.borrow_mut() = Some(CardClaim {
            _lock: lock,
            route,
            receipts,
            text: text.to_owned(),
        });
        Some(text.to_owned())
    }

    /// Records the cards in `printed` for confirmation and releases the poll lock. A block the
    /// host or event left out of the output is not recorded.
    fn record_cards(&self, printed: Option<&str>) {
        let Some(claim) = self.cards.take() else {
            return;
        };
        // As the block stands inside the reply's JSON.
        let block = json!(claim.text).to_string();
        if printed.is_some_and(|reply| reply.contains(&block[1..block.len() - 1]))
            && let Some(spool) = &self.spool
            && let Err(error) = spool.record_cards(
                claim.route,
                &self.session_id,
                self.chat.as_ref(),
                claim.receipts,
            )
        {
            eprintln!(
                "cairn hook: the printed rule cards are not recorded ({})",
                error.kind()
            );
        }
    }

    /// The text to inject, if the event injects any.
    fn handle(&self, first_prompt: bool) -> Result<Option<String>, String> {
        let v2 = crate::v2::on();
        if !matches!(self.event, "PreToolUse" | "PostToolUseFailure") {
            self.note_automation();
        }
        let mut save_warning = None;
        // Each event of an automated session is noted: a Claude Code worker stays running until
        // SessionEnd.
        if self.event != "SessionEnd"
            && (self.worker_preamble
                || Self::env_automated()
                || state::session_automated(&self.state_dir(), &self.key)
                || self.shared_mark())
            && let Err(message) =
                state::note_worker(&self.config, self.agent, &self.session_id, false)
        {
            eprintln!("cairn hook: {message}");
            if first_prompt && self.agent == "claude" {
                save_warning = Some(evidence_warning(&message));
            }
        }
        let text = match self.event {
            "PreToolUse" if v2 => {
                self.stops();
                return Ok(None);
            }
            "PostToolUseFailure" if v2 => return Ok(self.speak()),
            "PreToolUse" => self.command_recall(false),
            "PostToolUseFailure" => self.command_recall(true),
            "SessionStart" if v2 => {
                state::sweep(&self.state_dir());
                let known = matches!(self.payload.text("source"), Some("resume" | "compact"));
                self.with_state(|state| state.saw_prompt |= known);
                return Ok(self.speak());
            }
            "SessionStart" => self.start(),
            "UserPromptSubmit" | "PreInvocation" => {
                let prompt = self.payload.prompt();
                let content = prompt.as_ref().map(|capture| capture.content.clone());
                let capture_result = self.capture(prompt);
                if let Some(content) = content {
                    if has_typed_line(&content) {
                        self.with_state(|s| s.worked_signal = true);
                    }
                    self.note_correction(&content);
                }
                if v2 {
                    if let Err(error) = capture_result {
                        eprintln!("cairn hook: {error}");
                    }
                    let held = (self.agent == "hermes")
                        .then(|| self.with_state(|s| s.pending_stop_nudge.take()).flatten())
                        .flatten();
                    let text: Vec<String> = [save_warning, held, self.speak()]
                        .into_iter()
                        .flatten()
                        .collect();
                    return Ok((!text.is_empty()).then(|| text.join("\n")));
                }
                // The brief lock is not the session lock, and it covers only this fetch.
                let brief = self.claimed_brief();
                let (mut recall, mut rules) =
                    self.prompt_cards(self.payload.prompt_text(), capture_result.is_ok());
                let mut pending = Vec::new();
                pending.extend(save_warning);
                pending.extend(brief);
                if self.agent == "grok" && recall.is_some() {
                    self.with_state(|s| s.pending_prompt_recall = recall.take());
                }
                // The project list arrives with the brief, on the first tool result.
                if self.agent == "grok"
                    && let Some(text) = self.payload.prompt_text()
                {
                    let text = redact_sensitive_content(text);
                    let kept = event::truncate(&text, 65_536).to_owned();
                    if !kept.is_empty() {
                        self.with_state(|s| s.pending_name_prompt = Some(kept));
                    }
                }
                if self.event == "PreInvocation" {
                    pending.extend(
                        self.with_state(|s| std::mem::take(&mut s.pending_command_recall))
                            .unwrap_or_default(),
                    );
                }
                pending.extend(recall);
                if self.agent == "hermes" {
                    pending.extend(self.with_state(|s| s.pending_stop_nudge.take()).flatten());
                }
                if let Err(error) = capture_result {
                    if pending.is_empty() {
                        return Err(error);
                    }
                    eprintln!("cairn hook: {error}");
                    rules = self.new_rules(true);
                }
                pending.extend(rules);
                return Ok((!pending.is_empty()).then(|| pending.join("\n")));
            }
            "PostToolUse" if v2 => {
                let question = self
                    .payload
                    .tool()
                    .is_some_and(|tool| tool.question_answer(self.agent).is_some());
                if !question && let Err(error) = self.tool() {
                    eprintln!("cairn hook: {error}");
                }
                return Ok(self.speak());
            }
            "PostToolUse" => {
                if let Some(answer) = self
                    .payload
                    .tool()
                    .and_then(|tool| tool.question_answer(self.agent))
                {
                    let (recall, rules) = self.prompt_cards(Some(&answer), true);
                    return Ok(join_cards(recall, rules));
                }
                let topic = self.tool()?;
                let restored = self.restored_after_compact();
                let brief = if restored.is_some() {
                    None
                } else {
                    self.claimed_brief()
                };
                let named_prompt = (self.agent == "grok")
                    .then(|| {
                        self.with_state(|state| state.pending_name_prompt.take())
                            .flatten()
                    })
                    .flatten()
                    .and_then(|text| self.name_card(&text));
                let named = self
                    .payload
                    .tool()
                    .filter(|tool| !tool.name.starts_with("mcp__cairn__"))
                    .and_then(|tool| self.name_card(&tool.output_text()));
                let prompt = (self.agent == "grok")
                    .then(|| {
                        self.with_state(|s| s.pending_prompt_recall.take())
                            .flatten()
                    })
                    .flatten();
                let warning = (self.agent == "hermes")
                    .then(|| self.command_recall(false))
                    .flatten();
                let mut recall = self.command_recall(true);
                if self.agent == "antigravity"
                    && let Some(text) = recall.take()
                {
                    self.with_state(|s| s.pending_command_recall.push(text));
                }
                let text: Vec<_> = [
                    restored,
                    brief,
                    prompt,
                    topic,
                    named_prompt,
                    named,
                    warning,
                    recall,
                ]
                .into_iter()
                .flatten()
                .collect();
                (!text.is_empty()).then(|| text.join("\n"))
            }
            "Stop" | "SubagentStop" => {
                if self.agent == "antigravity" && self.payload.flag("fullyIdle") {
                    self.with_state(|s| s.last_prompt_recall = None);
                }
                if std::env::var("CAIRN_CAPTURE_ASSISTANT").as_deref() == Ok("1") {
                    self.capture(self.payload.assistant())?;
                } else if self.event == "Stop" {
                    self.capture(self.payload.agent_lines())?;
                }
                if let Some(generation) = self
                    .with_state(|s| s.dirty.then_some(s.generation))
                    .flatten()
                {
                    self.capture_changed_files();
                    self.checkpoint(generation);
                }
                // SubagentStop captures like Stop and never asks.
                if self.event == "SubagentStop" {
                    None
                } else if self.agent == "hermes" {
                    // Hermes discards Stop output: the next prompt's recall carries the ask instead.
                    if let Some(text) = self.stop_nudge() {
                        let text = text.strip_prefix("You ").map_or_else(
                            || format!("Last turn: {text}"),
                            |rest| format!("Last turn you {rest}"),
                        );
                        self.with_state(|s| s.pending_stop_nudge = Some(text));
                    }
                    None
                } else {
                    self.stop_nudge()
                }
            }
            "PreCompact" => {
                // Grok's fixtures send PreCompact, and it drops SessionStart output.
                self.with_state(|state| {
                    state.saw_prompt = true;
                    if self.agent == "grok" {
                        state.restore_after_compact = true;
                        state.cards_left_context();
                        state.v2.shortened(now_seconds());
                    }
                });
                if let Some(generation) = self
                    .with_state(|s| s.worked.then_some(s.generation))
                    .flatten()
                {
                    self.capture_changed_files();
                    self.checkpoint(generation);
                }
                None
            }
            "SessionEnd" => self.end(),
            _ => None,
        };
        if v2 {
            return Ok(text);
        }
        let rules = self.new_rules(text.is_some());
        Ok(join_cards(text, rules))
    }

    fn chat_tool(&self) -> Result<Value, Error> {
        let arguments = self
            .payload
            .value("arguments")
            .and_then(Value::as_object)
            .ok_or_else(|| Error::Input("chat tool arguments must be an object".into()))?;
        if self.event == "ChatSkill" {
            let tool = self
                .payload
                .value("skill_tool")
                .and_then(Value::as_str)
                .and_then(|name| {
                    crate::tools::SKILL_TOOLS
                        .iter()
                        .find(|tool| tool.name == name)
                })
                .ok_or_else(|| Error::Input("unknown chat skill tool".into()))?;
            let schema = (tool.schema)();
            require_arguments(tool.name, &schema, arguments)?;
            let mut body: serde_json::Map<_, _> = arguments
                .iter()
                .filter(|(key, _)| schema["properties"].get(key.as_str()).is_some())
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            // A chat has no project folder, so its notes reach the global texts.
            if matches!(tool.name, "skill_save" | "skill_feedback") {
                body.insert("session_id".into(), json!(self.session_id));
            }
            return self.post(
                &format!("/cairn-memory{}", tool.route),
                &Value::Object(body),
            );
        }
        let (name, route, keys, required): (&str, &str, &[&str], &[&str]) =
            if self.event == "ChatSearch" {
                (
                    "memory_search",
                    "/cairn-memory/search",
                    &["query"],
                    &["query"],
                )
            } else {
                (
                    "memory_save",
                    "/cairn-memory/remember",
                    &["kind", "title", "summary", "reason", "detail", "fields"],
                    &["kind", "title", "summary"],
                )
            };
        let properties: serde_json::Map<_, _> = keys
            .iter()
            .chain(&["project"])
            .map(|key| ((*key).to_owned(), json!({})))
            .collect();
        require_arguments(
            name,
            &json!({"properties": properties, "required": required}),
            arguments,
        )?;
        let mut body = serde_json::Map::new();
        for key in keys {
            if let Some(value) = arguments.get(*key) {
                body.insert((*key).to_owned(), value.clone());
            }
        }
        if self.event == "ChatSave" {
            body.insert("session_id".into(), json!(self.session_id));
        }
        let mut work = self.work_context();
        if let Some(project) = arguments.get("project") {
            work.project_id = Some(
                project
                    .as_str()
                    .ok_or_else(|| {
                        Error::Input("project must be a project ID or exact name".into())
                    })?
                    .to_owned(),
            );
        }
        body.insert("context".into(), json!(work));
        self.post(route, &Value::Object(body))
    }

    /// Asked on every chat hook call, so a server rollback turns chat memory off at once.
    fn chat_scope_supported(&self) -> bool {
        self.chat.is_none()
            || *self.chat_support.get_or_init(|| {
                !self.server_is_down()
                    && Client::identified(
                        self.config.clone(),
                        deadline(RECALL_TIMEOUT),
                        self.agent,
                        ClientKind::Hook,
                    )
                    .get("/cairn-memory/health")
                    .ok()
                    .and_then(|health| health["version"].as_str().and_then(update::parse_version))
                    .is_some_and(|version| version >= CHAT_SCOPE_SERVER)
            })
    }

    fn work_context(&self) -> WorkContext {
        if let Some(chat) = &self.chat {
            return WorkContext {
                chat: Some(chat.clone()),
                ..WorkContext::default()
            };
        }
        self.context
            .get_or_init(|| git::work_context(&self.cwd, self.top.as_deref()))
            .clone()
    }

    /// `<config_dir>/server-down.json`: `{"origin", "until"}` while the server is not asked.
    fn down_file(&self) -> PathBuf {
        self.config_dir.join("server-down.json")
    }

    fn server_is_down(&self) -> bool {
        let down: Value = std::fs::read_to_string(self.down_file())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        // A time further off than the window was set by a clock since turned back.
        down["origin"] == self.config.url.as_str()
            && down["until"]
                .as_i64()
                .is_some_and(|until| (1..=DOWN_SECONDS).contains(&(until - now_seconds())))
    }

    fn closed_file(&self) -> PathBuf {
        self.config_dir.join("account-closed.json")
    }

    fn account_closed(&self) -> bool {
        let Some(pause) = std::fs::read_to_string(self.closed_file())
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        else {
            return false;
        };
        pause["credential"] == sha256_hex(&[&self.config.url, &self.config.token])
            && pause["until"].as_i64().is_some_and(|until| {
                (1..=CLOSED_PAUSE_SECONDS).contains(&until.saturating_sub(now_seconds()))
            })
    }

    fn note_closed(&self, error: &Error) {
        if !error.account_closed() {
            return;
        }
        let pause = json!({
            "credential": sha256_hex(&[&self.config.url, &self.config.token]),
            "until": now_seconds() + CLOSED_PAUSE_SECONDS,
        });
        let _ = write_private(&self.closed_file(), pause.to_string().as_bytes());
        if let Ok(mut locked) = Locked::try_open(&self.state_dir(), &self.key)
            && !locked.state.account_closed_warned
        {
            locked.state.account_closed_warned = true;
            if locked.save().is_ok() {
                eprintln!("cairn hook: this account is closed");
            }
        }
    }

    fn post(&self, path: &str, body: &Value) -> Result<Value, Error> {
        if self.account_closed() {
            return Err(Error::Status {
                status: 401,
                message: crate::ACCOUNT_CLOSED.to_owned(),
            });
        }
        if !self.chat_scope_supported() {
            return Err(Error::Request(
                "server chat scope is unavailable".to_owned(),
            ));
        }
        if self.server_is_down() {
            return Err(Error::Request(format!(
                "server did not answer; not asked again for {DOWN_SECONDS} s"
            )));
        }
        let cap = deadline(REQUEST_TIMEOUT);
        let remaining = budget::network(cap);
        if remaining.is_zero() {
            return Err(Error::Request("hook time budget exhausted".to_owned()));
        }
        let result =
            Client::identified(self.config.clone(), remaining, self.agent, ClientKind::Hook)
                .post(path, body);
        if result.as_ref().is_err_and(|error| error.account_closed()) {
            return result.inspect_err(|error| self.note_closed(error));
        }
        if let (Some(spool), Err(error)) = (&self.spool, &result) {
            spool.failure(error);
        }
        match &result {
            Err(error) if remaining == cap => self.note_down(error),
            Ok(_) => {
                let _ = std::fs::remove_file(self.down_file());
            }
            Err(_) => {}
        }
        result
    }

    /// Only "no answer" (timeout, refused, unreachable); a 5xx answers quickly.
    fn note_down(&self, error: &Error) {
        if matches!(error, Error::Request(_)) {
            let down = json!({"origin": self.config.url, "until": now_seconds() + DOWN_SECONDS});
            let _ = write_private(&self.down_file(), down.to_string().as_bytes());
        }
    }

    fn ordered_request(&self, body: &mut Value) -> Option<String> {
        let spool = self.spool.as_ref()?;
        let intent = spool.ordered_intent(&self.chain)?;
        let probe = spool
            .admit(
                &self.session_id,
                &self.chain,
                spool::Kind::Probe,
                Value::Null,
            )
            .ok()?;
        body["ordered"] = intent;
        Some(probe)
    }

    fn remember_run(&self, probe: Option<&str>, reply: &Value) {
        if let Some(spool) = &self.spool
            && let Some(probe) = probe
            && let Some(observation) = reply.get("run_observation")
            && !observation.is_null()
        {
            let context = self.work_context();
            let body = json!({"context": redact_work_context(&context), "observation": observation, "probe": probe});
            if spool
                .admit(
                    &self.session_id,
                    &self.chain,
                    spool::Kind::Observation,
                    body,
                )
                .is_err()
            {
                eprintln!("cairn hook: could not persist the scoped run observation");
            }
        }
    }

    fn state_dir(&self) -> PathBuf {
        self.config_dir.join("hook-state")
    }

    /// Runs `change` on the locked session state and saves it. A busy or unwritable state is
    /// one stderr line and `None`; the hook carries on without it.
    fn with_state<R>(&self, change: impl FnOnce(&mut SessionState) -> R) -> Option<R> {
        let result = Locked::open(&self.state_dir(), &self.key).and_then(|mut locked| {
            let result = change(&mut locked.state);
            locked.save().map(|()| result)
        });
        result
            .map_err(|message| eprintln!("cairn hook: {message}"))
            .ok()
    }

    /// What a failed call may say on stderr or in a stored error: never the server's text.
    fn safe(&self, error: &Error) -> String {
        outbox::safe(error, self.config.path.as_deref())
    }

    /// A short stderr line for a failed call; a 401 already names the config file.
    fn warn(&self, what: &str, error: &Error) {
        match error {
            error if error.account_closed() => {}
            Error::Status { status: 401, .. } => eprintln!("cairn hook: {}", self.safe(error)),
            _ => eprintln!("cairn hook: {what} ({})", self.safe(error)),
        }
    }

    fn start(&self) -> Option<String> {
        state::sweep(&self.state_dir());
        self.with_state(|state| {
            let source = self.payload.text("source");
            state.saw_prompt |= matches!(source, Some("resume" | "compact"));
            if source == Some("compact") {
                state.cards_left_context();
            }
        });
        // A normal startup does not fetch the brief. Compaction does,
        // without taking or clearing the first-prompt claim. Grok drops this output, so the
        // next tool result carries it.
        if self.payload.text("source") == Some("compact") {
            if self.agent == "grok" {
                self.with_state(|state| state.restore_after_compact = true);
                return None;
            }
            return self.brief(false, true).text;
        }
        None
    }

    /// The compact brief, once, on the tool result after Grok's compact signal.
    fn restored_after_compact(&self) -> Option<String> {
        if self.agent != "grok" {
            return None;
        }
        let pending = self
            .with_state(|state| {
                let pending = state.restore_after_compact;
                if pending {
                    state.restore_after_compact = false;
                }
                pending
            })
            .unwrap_or(false);
        if !pending {
            return None;
        }
        let fetch = self.brief(false, true);
        if fetch.ok {
            // The tool after this one stays empty, including when this was the first brief.
            self.with_state(|state| state.brief_delivered = true);
        }
        fetch.text
    }

    /// The first non-blank prompt, Antigravity's PreInvocation, or Grok's first tool result.
    fn claimed_brief(&self) -> Option<String> {
        let eligible = match (self.agent, self.event) {
            ("grok", "PostToolUse") => true,
            ("grok", _) => false,
            (_, "PreInvocation") => true,
            (_, "UserPromptSubmit") => self.payload.prompt_text().is_some(),
            _ => false,
        };
        if !eligible {
            return None;
        }
        let Ok(lock) = state::BriefLock::acquire(&self.state_dir(), &self.key) else {
            // Another hook of the session is delivering the brief. Prompt recall must follow the
            // brief's reservation on the server, so this hook leaves it out as well.
            self.brief_busy.set(
                !self
                    .with_state(|state| state.brief_delivered)
                    .unwrap_or(true),
            );
            return None;
        };
        if self
            .with_state(|state| state.brief_delivered)
            .unwrap_or(false)
        {
            return None;
        }
        // An earlier ask that was never delivered may have committed its cards on the server, and
        // a plain brief leaves out the cards already shown. Compact repeats them.
        // If the mark cannot be kept, no request goes out: it could commit the cards with nothing
        // to tell the next ask to repeat them. The next eligible event asks again.
        let Some(retry) =
            self.with_state(|state| std::mem::replace(&mut state.brief_requested, true))
        else {
            self.brief_busy.set(true);
            return None;
        };
        let fetch = self.brief(true, retry);
        // Marked only once the output is printed: a hook killed before that drops the output, and
        // the next event must ask again. The lock is kept until then.
        *self.brief_claim.borrow_mut() = Some(BriefClaim {
            _lock: lock,
            ok: fetch.ok,
            fallback: fetch.fallback,
        });
        fetch.text
    }

    fn confirm_brief(&self) {
        let Some(claim) = self.brief_claim.take() else {
            return;
        };
        if claim.ok {
            self.with_state(|state| state.brief_delivered = true);
        } else if claim.fallback {
            self.with_state(|state| state.brief_fallback_emitted = true);
        }
    }

    fn brief(&self, first: bool, compact: bool) -> BriefFetch {
        let in_system_prompt =
            self.agent == "hermes" && self.payload.flag("system_prompt_instruction");
        let mut body = json!({
            "session_id": self.session_id,
            "context": self.work_context(),
            "recent_files": if self.chat.is_some() { Vec::new() } else { git::recent_files(&self.cwd) },
            "extended_brief": true,
            "rules_space": true,
        });
        if compact {
            body["compact"] = json!(true);
            // The retry of a first brief; a server that predates the field ignores it.
            if first {
                body["retry"] = json!(true);
            }
        }
        let probe = self.ordered_request(&mut body);
        let reply = match self.post("/cairn-memory/session/brief", &body) {
            Ok(reply) => reply,
            Err(error) if error.account_closed() => return BriefFetch::failed(None),
            Err(error) => {
                self.warn(
                    "Cairn brief unavailable; use memory tools when connected",
                    &error,
                );
                if in_system_prompt {
                    return BriefFetch::failed(None);
                }
                let fallback = if self.chat.is_some() {
                    // Chat memory stays fully off while the server cannot keep chats apart.
                    self.chat_scope_supported()
                        .then(|| DEFAULT_CHAT_INSTRUCTION.to_owned())
                } else {
                    self.config
                        .nudge()
                        .then(|| DEFAULT_SESSION_INSTRUCTION.to_owned())
                };
                let already = first
                    && fallback.is_some()
                    && self
                        .with_state(|state| state.brief_fallback_emitted)
                        .unwrap_or(false);
                if already {
                    return BriefFetch::failed(None);
                }
                return BriefFetch::failed(fallback);
            }
        };
        self.remember_run(probe.as_deref(), &reply);
        let mut limit =
            if reply["max_bytes"].as_u64() == Some(inject::BRIEF_WITH_RULES_MAX_BYTES as u64) {
                inject::BRIEF_WITH_RULES_MAX_BYTES
            } else {
                inject::BRIEF_MAX_BYTES
            };
        if compact {
            limit += cairn_core::process::distill::COMPACTION_CARD_MAX_BYTES;
        }
        if let Some(check) = reply.get("check").filter(|check| check.is_object()) {
            let _ = self.check.set(check.clone());
        }
        let projects: Vec<state::ProjectRef> = reply["projects"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|project| {
                        Some(state::ProjectRef {
                            name: project["name"].as_str()?.to_owned(),
                            about: project["about"].as_str().unwrap_or_default().to_owned(),
                            id: project["id"].as_str().unwrap_or_default().to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.brief_fetched.set(first);
        self.with_state(|s| {
            s.projects = projects;
            s.new_rules_supported = reply["new_rules"].as_bool().unwrap_or(false);
            s.rule_cards = reply["rule_cards"] == true;
            if s.rule_cards {
                s.cards_gone_at = None;
            }
        });
        let brief = reply
            .get("brief")
            .and_then(Value::as_str)
            .filter(|brief| !brief.is_empty())
            .and_then(|brief| {
                let (rendered, titles) = inject::render_brief(brief);
                let chosen = if rendered.len() <= limit {
                    rendered
                } else {
                    brief.to_owned()
                };
                if chosen.len() > limit {
                    eprintln!("cairn hook: the brief exceeds {limit} bytes; not injected");
                    return None;
                }
                if !titles.is_empty() {
                    self.with_state(|state| state.remember_titles(&titles));
                }
                Some(chosen)
            });
        let resolved = reply
            .get("project_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        if let Some(id) = resolved.clone() {
            self.with_state(|s| s.project_id = Some(id));
        }
        let fallback_shown = first
            && self
                .with_state(|state| state.brief_fallback_emitted)
                .unwrap_or(false);
        let line = if self.chat.is_some() {
            (!in_system_prompt)
                .then(|| inject::server_text(&reply, "chat_instruction", DEFAULT_CHAT_INSTRUCTION))
                .filter(|line| !(fallback_shown && line == DEFAULT_CHAT_INSTRUCTION))
        } else if !self.config.nudge() {
            None
        } else {
            let stop = inject::server_text(&reply, "stop_nudge", DEFAULT_STOP_NUDGE);
            self.with_state(|s| s.stop_nudge = Some(stop));
            let mut instruction = (!in_system_prompt)
                .then(|| {
                    inject::server_text(&reply, "session_instruction", DEFAULT_SESSION_INSTRUCTION)
                })
                .filter(|line| !(fallback_shown && line == DEFAULT_SESSION_INSTRUCTION));
            if resolved.is_none() && !self.file_project() {
                let first = self
                    .with_state(|state| {
                        let first = !state.hinted;
                        state.hinted = true;
                        first
                    })
                    .unwrap_or(false);
                if first {
                    if let Some(line) = &mut instruction {
                        line.push('\n');
                        line.push_str(NO_PROJECT_HINT);
                    } else {
                        instruction = Some(NO_PROJECT_HINT.to_owned());
                    }
                }
            }
            instruction
        };
        let notice = self.top.as_deref()
            .and_then(|top| crate::project::read_at(top).ok().flatten())
            .and_then(|file| {
                let server_name = reply.get("project_name")?.as_str()?;
                if resolved.as_deref() != Some(file.project_id.as_str()) || file.name.as_deref().is_none_or(|name| name == server_name) {
                    return None;
                }
                let first = self.with_state(|state| {
                    let first = !state.rename_noticed;
                    state.rename_noticed = true;
                    first
                }).unwrap_or(false);
                if !first { return None; }
                // Leave room for the instruction while keeping the notice short.
                let mut name: String = server_name.chars().filter(|c| !c.is_control()).scan(0, |len, c| {
                    *len += c.len_utf8();
                    (*len <= 24).then_some(c)
                }).collect();
                if name.len() < server_name.len() { name.push('…'); }
                Some(format!("Cairn: this project was renamed to {name:?}; run `cairn init` and commit .cairn/project.json."))
            });
        let line = match (line, notice) {
            (Some(line), Some(notice)) => Some(format!("{line}\n{notice}")),
            (None, Some(notice)) => Some(notice),
            (line, None) => line,
        };
        let text = match (brief, line) {
            (Some(brief), Some(line)) => Some(format!("{brief}\n{line}")),
            (Some(brief), None) => Some(brief),
            (None, line) => line,
        };
        // An empty brief is still a successful fetch: the claim is consumed.
        BriefFetch {
            text,
            ok: true,
            fallback: false,
        }
    }

    /// One card the first time this session's prompt or tool output names another of the
    /// person's projects. Never in chats.
    fn name_card(&self, text: &str) -> Option<String> {
        if self.chat.is_some() || text.is_empty() {
            return None;
        }
        let text = event::truncate(text, 65_536);
        self.with_state(|s| {
            if s.named.len() >= inject::NAME_CARDS_PER_SESSION {
                return None;
            }
            // The most specific name wins when one contains another; a tie keeps the list order.
            let project = s
                .projects
                .iter()
                .filter(|project| {
                    !s.named.contains(&project.name) && names_word(text, &project.name)
                })
                .min_by_key(|project| std::cmp::Reverse(project.name.len()))?
                .clone();
            s.named.push(project.name.clone());
            Some(inject::project_card(
                &project.name,
                &project.about,
                &project.id,
            ))
        })
        .flatten()
    }

    /// A readable `.cairn/project.json` at the resolved root.
    fn file_project(&self) -> bool {
        self.top
            .as_deref()
            .is_some_and(|top| crate::project::project_id_at(top).is_some())
    }

    /// Reminders are on: not opted out, and a project was resolved from the file or the brief.
    fn nudging(&self) -> bool {
        self.config.nudge()
            && (self.file_project()
                || self
                    .with_state(|state| state.project_id.is_some())
                    .unwrap_or(false))
    }

    /// `CAIRN_SESSION_ORIGIN=automation` marks the whole session. A Claude subagent
    /// payload does not: those events use the parent session id.
    fn env_automated() -> bool {
        state::env_automated()
    }

    /// The env, the first Orca worker prompt, or a Grok event that carries `subagentType`.
    /// A later prompt, or the same words quoted inside a prompt, does not count.
    /// Claude's subagent fields stay per event: they share the parent session id.
    fn note_automation(&self) {
        let first_prompt = matches!(self.event, "UserPromptSubmit" | "PreInvocation")
            .then(|| self.payload.prompt_text().map(str::to_owned))
            .flatten();
        // Grok 1.0.106 puts this on the child session's own events, starting with
        // UserPromptSubmit. It is absent from the parent session.
        let grok_child = self.agent == "grok" && self.payload.text("subagentType").is_some();
        if !Self::env_automated() && first_prompt.is_none() && !grok_child {
            return;
        }
        // The same bytes `note_correction` scans, so a resent first prompt still matches.
        let prompt_hash = first_prompt
            .as_ref()
            .and_then(|_| self.payload.prompt())
            .map(|capture| sha256_hex(&[&capture.content]));
        if let Ok(mut locked) = Locked::try_open(&self.state_dir(), &self.key) {
            let state = &mut locked.state;
            if Self::env_automated() || grok_child || self.worker_preamble {
                state.automated = true;
            }
            if let Some(hash) = prompt_hash
                && !state.saw_prompt
            {
                state.saw_prompt = true;
                state.first_prompt = Some(hash);
            }
            let _ = locked.save();
        }
    }

    /// Stored from the env, the first Orca worker prompt, or a Grok `subagentType` event.
    fn session_automated(&self) -> bool {
        self.worker_preamble
            || Self::env_automated()
            || state::session_automated(&self.state_dir(), &self.key)
            || self.shared_mark()
    }

    /// The session's worker record, which a token rotation does not hide: set where its first
    /// automated event came, which may be an ignored folder with no state file.
    fn shared_mark(&self) -> bool {
        state::worker(&self.config, self.agent, &self.session_id).is_ok_and(|found| found.automated)
    }

    /// Suppress the ask for this event: env, state stored from the env, or this event's payload.
    fn automated(&self) -> bool {
        self.session_automated()
            || self.payload.text("agent_id").is_some()
            || self.payload.text("agent_type").is_some()
            || self.payload.text("subagentType").is_some()
            || self.event == "SubagentStop"
    }

    /// Keeps the first correction line. An automated or subagent session records none.
    /// Delivered brief titles are read under the same state lock that stores the line.
    fn note_correction(&self, content: &str) {
        if self.automated() {
            return;
        }
        self.with_state(|state| {
            if state.correction.is_some() {
                return;
            }
            let hash = sha256_hex(&[content]);
            let ongoing = state.saw_prompt && state.first_prompt.as_deref() != Some(hash.as_str());
            let Some(line) = first_correction(content, &state.delivered_titles, ongoing) else {
                return;
            };
            state.correction = Some(event::clip(&line, 95));
        });
    }

    /// The one-time Stop reminder: the session edited files or the user corrected the agent, and
    /// never saved. A test command or a `Decision:` line alone does not ask. Not when the host is
    /// already continuing because of a Stop hook (`stop_hook_active`), not for an automated or
    /// subagent session, and not when the stop text is `off`. The OpenCode plugin opts into delivery.
    fn stop_nudge(&self) -> Option<String> {
        if self.payload.flag("stop_hook_active")
            || self.payload.flag("stopHookActive")
            || (self.agent == "grok"
                && matches!(
                    self.payload.text("reason"),
                    Some("channel_closed" | "shutdown")
                ))
            || (self.agent == "antigravity" && !self.payload.flag("fullyIdle"))
            || self.automated()
            || (self.agent == "opencode" && !self.payload.flag("deliver_stop_nudge"))
            || self.chat.is_some()
            || !self.nudging()
        {
            return None;
        }
        let decided = self
            .payload
            .assistant()
            .is_some_and(|message| has_typed_line(&message.content));
        self.with_state(|s| {
            s.worked_signal |= decided;
            let built_in = if crate::v2::on() {
                REMINDER
            } else {
                DEFAULT_STOP_NUDGE
            };
            let template = s.stop_nudge.as_deref().unwrap_or(built_in);
            let worth = s.v2.ran.worth.take_if(|_| !s.nudged && !s.saved);
            if let Some(line) = worth {
                s.nudged = true;
                return Some(cairn_core::v2::ran::worth_saving(&line));
            }
            let correction = s.correction.as_deref().filter(|line| !line.is_empty());
            if s.nudged
                || s.saved
                || template.is_empty()
                || (s.edited.is_empty() && correction.is_none())
            {
                return None;
            }
            s.nudged = true;
            let files = (!s.edited.is_empty()).then(|| fill_stop_nudge(template, s.edited.len()));
            let clause = correction.map(if crate::v2::on() {
                cairn_core::v2::recall::corrected
            } else {
                fill_correction_nudge
            });
            match (files, clause) {
                (Some(files), Some(clause)) => Some(format!("{files} {clause}")),
                (Some(files), None) => Some(files),
                (None, Some(clause)) => Some(clause),
                (None, None) => None,
            }
        })
        .flatten()
    }

    /// After the brief is printed: answers its `check` with what git says (files and symbols still
    /// there, branches merged). Two seconds, no outbox: a missed report is made on the next start.
    fn report_repo_state(&self) {
        let (Some(check), Some(top)) = (self.check.get(), self.top.as_deref()) else {
            return;
        };
        if !budget::fits(LATE_CALL_MIN) {
            return;
        }
        let list = |key: &str, max: usize| -> Vec<String> {
            check[key]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .take(max)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        let (files, symbols) = (list("files", 200), list("symbols", 20));
        let Some(facts) = git::repo_facts(top, &files, &symbols) else {
            return;
        };
        let body = json!({
            "project_id": check["project_id"],
            "branch": check["branch"],
            "commit": facts.commit,
            "files_missing": facts.files_missing,
            "files_present": facts.files_present,
            "symbols_missing": facts.symbols_missing,
            "symbols_present": facts.symbols_present,
            "merged_branches": facts.merged_branches,
        });
        if let Err(error) = self.post("/cairn-memory/session/repo-state", &body) {
            self.warn("Cairn repo state unavailable", &error);
        }
    }

    fn tool(&self) -> Result<Option<String>, String> {
        let Some(tool) = self.payload.tool() else {
            return Ok(None);
        };
        if matches!(self.agent, "antigravity" | "hermes")
            && tool.is_file_tool()
            && tool.ok() == Some(false)
        {
            return Ok(None);
        }
        if crate::v2::on() && tool.name.starts_with("mcp__cairn__") {
            if tool.saved_v2() {
                self.with_state(|s| s.saved = true);
            }
            if tool.name.ends_with("memory_search") || tool.name.ends_with("memory_get") {
                self.searched(&tool);
            }
            return Ok(None);
        }
        if let Some(mut lookup) = tool.lookup() {
            lookup["session_id"] = json!(self.session_id);
            let _ = self.post("/cairn-memory/session/lookup", &lookup);
            return Ok(None);
        }
        if matches!(
            tool.name.as_str(),
            "mcp__cairn__memory_save" | "cairn_memory_save"
        ) {
            if tool.mcp_save_succeeded() {
                self.with_state(|s| s.saved = true);
            }
            return Ok(None);
        }
        // A read is neither captured nor work, but it shares the edit's once-per-path topic note
        // and per-session caps.
        if let Some(given) = tool.read_path() {
            let path = git::repo_path(given, &self.cwd, self.top.as_deref());
            return Ok(path.and_then(|(path, canonical)| {
                let symbol = tool
                    .input_text("symbol")
                    .filter(|symbol| symbol.len() <= 200);
                let text = symbol.map(redact_sensitive_content).unwrap_or_default();
                self.topic(&path, &text, canonical.as_deref())
            }));
        }
        if tool.is_read_only() {
            return Ok(None);
        }
        if tool.is_work() {
            let command = tool.shell_command();
            let tested = command.is_some_and(is_test_command);
            let saved = command.is_some_and(is_cairn_save) && tool.ok() == Some(true);
            self.with_state(|s| {
                s.dirty = true;
                s.worked = true;
                s.generation += 1;
                s.worked_signal |= tested;
                s.saved |= saved;
            });
        }
        if tool.is_file_tool() {
            let mut notes = Vec::new();
            for (given, new_text) in tool.edits() {
                let Some(path) = git::repo_relative(&given, &self.cwd, self.top.as_deref()) else {
                    if git::outside_project(&given, &self.cwd, self.top.as_deref()) {
                        self.with_state(|s| {
                            s.outside_edits = s.outside_edits.saturating_add(1);
                        });
                    }
                    continue;
                };
                self.with_state(|s| s.remember_edit(&path));
                let capture = tool.edit(&path, &new_text);
                let text = capture
                    .content
                    .split_once('\n')
                    .map_or("", |(_, text)| text)
                    .to_owned();
                self.capture(Some(capture))?;
                notes.extend(self.topic(&path, &text, None));
            }
            return Ok((!notes.is_empty()).then(|| notes.join("\n")));
        }
        self.capture(tool.command()).map(|()| None)
    }

    fn prompt_cards(
        &self,
        text: Option<&str>,
        poll_rules: bool,
    ) -> (Option<String>, Option<String>) {
        let body = text.and_then(|text| self.prompt_recall_body(text));
        let rules = || poll_rules.then(|| self.new_rules(false)).flatten();
        let (reply, rules) = if let Some(mut body) = body {
            let probe = self.ordered_request(&mut body);
            let client = Client::identified(
                self.config.clone(),
                deadline(RECALL_TIMEOUT),
                self.agent,
                ClientKind::Hook,
            );
            let recall = || client.post("/cairn-memory/session/prompt-recall", &body);
            let (reply, rules) =
                if poll_rules && !self.brief_fetched.get() && budget::fits(RECALL_TIMEOUT) {
                    // Only the request runs off-thread. State changes stay on the hook thread.
                    std::thread::scope(|scope| match budget::spawn(scope, recall) {
                        Ok(worker) => {
                            let rules = rules();
                            (worker.join().ok(), rules)
                        }
                        Err(_) => {
                            let rules = rules();
                            (Some(recall()), rules)
                        }
                    })
                } else {
                    (Some(recall()), rules())
                };
            let reply =
                reply.and_then(|result| result.inspect_err(|error| self.note_closed(error)).ok());
            if let Some(reply) = &reply {
                self.remember_run(probe.as_deref(), reply);
            }
            (reply, rules)
        } else {
            (None, rules())
        };
        let recalled = reply.and_then(|reply| {
            if reply["budget_spent"] == true {
                self.with_state(|state| state.prompt_budget_spent = true);
            }
            let text = reply["text"].as_str()?;
            (!text.is_empty() && text.len() <= PROMPT_MAX_BYTES).then(|| text.to_owned())
        });
        (
            join_cards(recalled, text.and_then(|text| self.name_card(text))),
            rules,
        )
    }

    fn prompt_recall_body(&self, text: &str) -> Option<Value> {
        if !should_recall(text)
            || self.brief_busy.get()
            || self.account_closed()
            || !self.chat_scope_supported()
            || self.server_is_down()
            || !budget::fits(LATE_CALL_MIN)
        {
            return None;
        }
        let prompt = redact_sensitive_content(text);
        let prompt = bounded_query(&prompt);
        let wanted = self.with_state(|s| {
            if s.prompt_budget_spent {
                return false;
            }
            if self.event == "PreInvocation" {
                let key = sha256_hex(&[&prompt]);
                if s.last_prompt_recall.as_ref() == Some(&key) {
                    return false;
                }
                s.last_prompt_recall = Some(key);
            }
            true
        })?;
        if !wanted {
            return None;
        }
        let mut context = self.work_context();
        // Only this project's identity is needed; prompt text never goes through capture here.
        context = WorkContext {
            project_id: context.project_id.take(),
            branch: context.branch.take(),
            chat: context.chat.take(),
            ..WorkContext::default()
        };
        Some(json!({"prompt": prompt, "session_id": self.session_id, "context": context}))
    }

    /// This lookup has a short independent deadline and never queues observations or logs.
    fn command_recall(&self, failed: bool) -> Option<String> {
        if self.account_closed() {
            return None;
        }
        let tool = self.payload.tool()?;
        let raw = tool.shell_command()?;
        let error_tail = if failed {
            Some(error_tail(
                tool.failure_text(self.event == "PostToolUseFailure")?,
            ))
        } else {
            None
        };
        let command_fact = command_fact(raw);
        let redacted = redact_sensitive_content(raw);
        let command = if redacted == raw {
            let signature = command_signature(raw)?;
            if signature.len() <= COMMAND_RECALL_MAX_BYTES {
                signature
            } else {
                let mut prefixes = command_prefixes(raw);
                let legacy = normalize_command(raw);
                if prefixes.contains(&legacy) {
                    legacy
                } else {
                    prefixes.pop()?
                }
            }
        } else {
            normalize_command(&redacted)
        };
        if command.is_empty()
            || command.len() > COMMAND_RECALL_MAX_BYTES
            || !self.chat_scope_supported()
            || self.server_is_down()
        {
            return None;
        }
        let project_id = if self.chat.is_some() {
            self.payload.text("project_id").map(str::to_owned)
        } else {
            self.top.as_deref().and_then(git::project_id)
        };
        let mut body = json!({
            "command": command,
            "session_id": self.session_id,
            "project_id": project_id,
            "error_tail": error_tail,
        });
        if let Some(fact) = command_fact {
            body["command_fact"] = json!(fact);
        }
        if let Some(chat) = &self.chat {
            body["chat"] = json!(chat);
        }
        let probe = self.ordered_request(&mut body);
        let reply = Client::identified(
            self.config.clone(),
            deadline(RECALL_TIMEOUT),
            self.agent,
            ClientKind::Hook,
        )
        .post("/cairn-memory/session/command-recall", &body)
        .inspect_err(|error| self.note_closed(error))
        .ok()?;
        self.remember_run(probe.as_deref(), &reply);
        let text = reply["text"].as_str()?;
        if failed && !text.is_empty() {
            self.with_state(|s| s.command_error_recalled = true);
        }
        (!text.is_empty() && text.len() <= inject::TOPIC_MAX_BYTES).then(|| text.to_owned())
    }

    /// The note text for the first read or edit of `path`, within the per-session caps.
    fn topic(&self, path: &str, tool_text: &str, read: Option<&Path>) -> Option<String> {
        // The host discards context returned from PostToolUse. 0.2.0 asks by itself.
        if matches!(self.agent, "antigravity" | "hermes") || crate::v2::on() {
            return None;
        }
        // The lookup is reserved before the request, so a failing server is not asked without end.
        let wanted = self.with_state(|s| {
            let wanted = !s.topics.iter().any(|seen| seen == path)
                && s.topics_injected < inject::TOPICS_PER_SESSION
                && s.topic_lookups < inject::TOPIC_LOOKUPS_PER_SESSION;
            if wanted {
                s.topic_lookups += 1;
                s.topics_injected += 1;
                s.remember_topic(path);
            }
            wanted
        })?;
        if !wanted {
            return None;
        }
        let mut context = self.work_context();
        for token in tool_text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != ':') {
            let token = token.trim_matches(':');
            if token.len() <= 200
                && is_symbol(token)
                && !context.symbols.iter().any(|symbol| symbol == token)
            {
                context.symbols.push(token.to_owned());
                if context.symbols.len() == ENTITY_CAP {
                    break;
                }
            }
        }
        if let Some(names) = read.and_then(read_symbols::names) {
            for name in names {
                if context.symbols.len() == ENTITY_CAP {
                    break;
                }
                if !context.symbols.contains(&name) {
                    context.symbols.push(name);
                }
            }
        }
        let body = json!({"path": path, "session_id": self.session_id, "context": context});
        let reply = match self.post("/cairn-memory/session/topic", &body) {
            Ok(reply) => reply,
            Err(error) => {
                self.with_state(|s| {
                    s.topics.retain(|seen| seen != path);
                    s.topics_injected = s.topics_injected.saturating_sub(1);
                });
                self.warn("Cairn topic notes unavailable", &error);
                return None;
            }
        };
        let notes: Vec<(&str, &str, &str, &str, &str)> = reply["notes"]
            .as_array()
            .map(|notes| {
                notes
                    .iter()
                    .filter_map(|note| {
                        let text = |key: &str| note[key].as_str().unwrap_or_default();
                        Some((text("id"), text("title"), text("summary"), "", text("age")))
                            .filter(|(_, title, ..)| !title.is_empty())
                    })
                    .collect()
            })
            .unwrap_or_default();
        let text = match reply["card"].as_str().filter(|card| !card.is_empty()) {
            Some(card) => inject::card(card),
            None => inject::topic(path, &notes).0,
        };
        if text.is_empty() {
            self.with_state(|s| s.topics_injected = s.topics_injected.saturating_sub(1));
            return None;
        }
        Some(text)
    }

    /// Admits one typed capture before delivery. The repeat check records only durable admissions.
    fn capture(&self, capture: Option<Capture>) -> Result<(), String> {
        self.capture_outside(capture, 0)
    }

    /// Paths from this session's file-edit calls, capped. Skipped when that set is empty
    /// or the same set was already sent. `outside_edits` rides along as a count.
    fn capture_changed_files(&self) {
        if self.chat.is_some() {
            return;
        }
        let Some(Some((files, outside, hash))) = self.with_state(|state| {
            let files = &state.edited[..state.edited.len().min(HANDOFF_FILES_MAX)];
            if files.is_empty() {
                return None;
            }
            let hash = sha256_hex(&files.iter().map(String::as_str).collect::<Vec<_>>());
            if state.files_sent.as_deref() == Some(hash.as_str()) {
                return None;
            }
            Some((files.to_vec(), state.outside_edits, hash))
        }) else {
            return;
        };
        let capture = Capture {
            kind: CaptureKind::Edit,
            ok: None,
            content: format!("changed files\n{}", files.join("\n")),
            files,
            commands: Vec::new(),
        };
        if self.capture_outside(Some(capture), outside).is_ok() {
            self.with_state(|state| state.files_sent = Some(hash));
        }
    }

    fn capture_outside(&self, capture: Option<Capture>, outside_files: u32) -> Result<(), String> {
        let Some(capture) = capture else {
            return Ok(());
        };
        let (event_id, hash) = if capture.kind == CaptureKind::Command {
            // A repeat execution has a new tool id. The outbox retains the id assigned here.
            let event_id = self.payload.tool_use_id().map_or_else(
                || new_id("hk"),
                |id| {
                    format!(
                        "hk_{}",
                        &sha256_hex(&[&self.session_id, "command", id])[..24]
                    )
                },
            );
            let hash = sha256_hex(&[&event_id, &capture.content_hash()])[..16].to_owned();
            (event_id, hash)
        } else {
            (capture.event_id(&self.session_id), capture.content_hash())
        };
        if Locked::try_open(&self.state_dir(), &self.key)
            .ok()
            .is_some_and(|locked| locked.state.capture_hashes.contains(&hash))
        {
            return Ok(());
        }
        // Waits for the state lock like every other write: a lost mark readmits the repeat.
        let remember = || {
            self.with_state(|s| s.remember_capture(&hash));
        };
        let mut context = self.work_context();
        (context.files, context.commands) = (capture.files, capture.commands);
        context.outside_files = outside_files;
        // Origin sticks in the jsonb merge, so only an automated session may set it.
        if self.session_automated() {
            context.origin = Some("automation".to_owned());
            context.worker = crate::v2::on() && !Self::env_automated();
        }
        let mut body = json!({
            "event_id": event_id,
            "session_id": self.session_id,
            "kind": capture.kind.as_str(),
            "content": capture.content,
            "context": redact_work_context(&context),
        });
        if let Some(ok) = capture.ok {
            body["ok"] = json!(ok);
        }
        let spool = self
            .spool
            .as_ref()
            .ok_or("private capture storage is unavailable")?;
        spool
            .admit(&self.session_id, &self.chain, spool::Kind::Capture, body)
            .map_err(|error| format!("capture persistence incomplete ({})", error.kind()))?;
        if cfg!(debug_assertions) && std::env::var_os("CAIRN_TEST_OUTBOX_FAULT").is_some() {
            spool.try_publish(&self.session_id);
        }
        remember();
        Ok(())
    }

    /// Keeps the session's work: on a stored result `dirty` clears unless more work arrived
    /// while the request ran.
    fn checkpoint(&self, generation: u64) {
        let mut body = json!({"session_id": self.session_id});
        if let Some(chat) = &self.chat {
            body["chat"] = json!(chat);
        }
        if let Some(spool) = &self.spool
            && spool.has_pending(&self.session_id)
        {
            if spool
                .admit(&self.session_id, &self.chain, spool::Kind::Checkpoint, body)
                .is_ok()
            {
                self.with_state(|state| {
                    if state.generation == generation {
                        state.dirty = false;
                    }
                });
            }
            return;
        }
        match self.post("/cairn-memory/session/checkpoint", &body) {
            Ok(reply)
                if matches!(
                    reply["status"].as_str(),
                    Some("stored" | "unchanged" | "empty")
                ) =>
            {
                self.with_state(|s| {
                    if s.generation == generation {
                        s.dirty = false;
                    }
                });
            }
            Ok(_) => eprintln!(
                "cairn hook: Cairn checkpoint unavailable; it will retry after the next meaningful turn"
            ),
            Err(error) => self.warn(
                "Cairn checkpoint unavailable; it will retry after the next meaningful turn",
                &error,
            ),
        }
    }

    fn end(&self) -> Option<String> {
        // Waits: another hook of the session may be writing the state, and only this read can send
        // the list of changed files.
        let snapshot = Locked::open(&self.state_dir(), &self.key)
            .ok()
            .map(|locked| locked.state);
        let maybe_missing = snapshot.is_none();
        let snapshot = snapshot.as_ref();
        let worked = snapshot.is_some_and(|state| state.worked);
        let used_recall = snapshot.is_some_and(|state| state.command_error_recalled);
        let prompted =
            snapshot.is_some_and(|state| state.saw_prompt || state.first_prompt.is_some());
        let nudged =
            snapshot.is_some_and(|state| state.nudged && state.pending_stop_nudge.is_none());
        let saved = snapshot.is_some_and(|state| state.saved);
        let automated = snapshot.is_some_and(|state| state.automated)
            || Self::env_automated()
            || self.payload.text("agent_id").is_some()
            || self.payload.text("agent_type").is_some()
            || self.payload.text("subagentType").is_some();
        if worked {
            self.capture_changed_files();
        }
        let journal_exists = self
            .spool
            .as_ref()
            .is_some_and(|spool| spool.has_chain(&self.session_id));
        // A resume that did no work leaves the last end standing.
        let idle = !worked && !used_recall && snapshot.is_some_and(|state| state.ended);
        if !idle
            && (worked
                || used_recall
                || prompted
                || self.chat.is_some()
                || journal_exists
                || maybe_missing)
        {
            let context = self.work_context();
            let mut body = json!({"session_id": self.session_id, "project_id": context.project_id,
                "_context": redact_work_context(&context)});
            if let Some(chat) = &self.chat {
                body["chat"] = json!(chat);
            } else if !automated && (worked || used_recall) {
                body["nudge_asked"] = json!(nudged);
                body["nudge_saved"] = json!(saved);
            }
            let admitted = self
                .spool
                .as_ref()
                .ok_or("private close storage is unavailable")
                .and_then(|spool| {
                    spool
                        .admit(&self.session_id, &self.chain, spool::Kind::Close, body)
                        .map_err(|_| "close persistence incomplete")
                });
            if let Err(message) = admitted {
                eprintln!("cairn hook: {message}");
                return None;
            }
        }
        // A state that was never read is kept: a resumed session can still send its list.
        if !maybe_missing && let Ok(mut locked) = Locked::try_open(&self.state_dir(), &self.key) {
            // Hermes ends the session at every CLI exit: a held Stop ask waits for `--resume`.
            // Grok's headless `/compact` exits here too; the next tool result still needs the flag.
            // A resumed session keeps its prompt and worker markers. `sweep` drops them.
            let saw_prompt = locked.state.saw_prompt || locked.state.first_prompt.is_some();
            let pending_stop_nudge = locked.state.pending_stop_nudge.take();
            let restore_after_compact = self.agent == "grok" && locked.state.restore_after_compact;
            let automated = locked.state.automated;
            let cards_confirmed = locked.state.cards_confirmed;
            if saw_prompt
                || automated
                || pending_stop_nudge.is_some()
                || restore_after_compact
                || cards_confirmed
            {
                locked.state = SessionState {
                    saw_prompt,
                    cards_confirmed,
                    automated,
                    nudged: pending_stop_nudge.is_some(),
                    pending_stop_nudge,
                    restore_after_compact,
                    ended: true,
                    ..SessionState::default()
                };
                if let Err(message) = locked.save() {
                    eprintln!("cairn hook: {message}");
                }
            } else {
                locked.delete();
            }
        }
        None
    }
}

/// Hermes models sometimes name an argument wrongly (`name` for `name_or_id`) and the call
/// then loses it; say which argument is missing and which one was dropped so the model can retry.
fn require_arguments(
    tool: &str,
    schema: &Value,
    arguments: &serde_json::Map<String, Value>,
) -> Result<(), Error> {
    let missing = crate::tools::missing_required(schema, arguments);
    if missing.is_empty() {
        return Ok(());
    }
    let mut message = format!("{tool} needs {}", missing.join(", "));
    let unknown: Vec<&str> = arguments
        .keys()
        .map(String::as_str)
        .filter(|key| schema["properties"].get(*key).is_none())
        .collect();
    if !unknown.is_empty() {
        message.push_str(&format!("; unknown argument: {}", unknown.join(", ")));
    }
    Err(Error::Input(message))
}

#[cfg(test)]
mod deadline_tests {
    use super::*;

    #[test]
    fn the_test_override_moves_a_deadline_in_a_debug_build_only() {
        let default = Duration::from_secs(1);
        let moved = deadline_from(default, Some("30000"));
        assert_eq!(
            moved,
            if cfg!(debug_assertions) {
                Duration::from_secs(30)
            } else {
                default
            }
        );
        assert_eq!(deadline_from(default, Some("soon")), default);
        assert_eq!(deadline_from(default, None), default);
    }
}
