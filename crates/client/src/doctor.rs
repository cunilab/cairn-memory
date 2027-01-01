//! `cairn doctor`: local and server health checks, one `ok|warn|fail  <check>  <detail>` line each.

use crate::{Client, Config, Error, claude_memory, project, selected_config_path, setup};
use cairn_core::capture::redact_sensitive_content as redact;
use std::env;
use std::fs;
use std::path::Path;
use std::time::Duration;

/// Codex stops adding `AGENTS.md` files once their combined size reaches this.
/// <https://learn.chatgpt.com/docs/codex/agent-configuration/agents-md>
/// "stops adding files once the combined size reaches the limit defined by `project_doc_max_bytes` (32 KiB by default)."
const CODEX_PROJECT_DOC_MAX_BYTES: usize = 32 * 1024;
/// Claude Code skips a `CLAUDE.md` over this. The smaller on-demand limit is for subdirectory files, not this one.
/// <https://code.claude.com/docs/en/memory>
/// "Claude Code skips a CLAUDE.md file over 4 MiB."
const CLAUDE_MD_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Antigravity truncates one rule file, including global `AGENTS.md`, over this.
/// <https://antigravity.google/docs/rules/>
/// "Antigravity truncates any single rule file that exceeds 24,000 bytes"
const ANTIGRAVITY_RULE_MAX_BYTES: usize = 24_000;

pub struct Check {
    pub level: &'static str,
    pub name: &'static str,
    pub detail: String,
}

pub(crate) fn check(level: &'static str, name: &'static str, detail: impl Into<String>) -> Check {
    Check {
        level,
        name,
        detail: detail.into(),
    }
}

/// Runs every check; `home` is where the agents keep their config directories.
pub fn run(home: &Path) -> Vec<Check> {
    let mut checks = Vec::new();
    let path = match selected_config_path() {
        Ok(path) => path,
        Err(error) => return vec![check("fail", "config", error.to_string())],
    };
    checks.push(config_check(&path));
    match Config::load() {
        Ok(config) => {
            checks.push(match crate::hook::state::probe_worker(&config) {
                Ok(dir) => check("ok", "worker-state", redact(&dir.display().to_string())),
                Err(error) => check("fail", "worker-state", redact(&error)),
            });
            checks.push(outbox_check(&config));
            if let Some(waiting) = crate::v2::on()
                .then(|| crate::v2::files::waiting(&config))
                .flatten()
            {
                checks.push(check("warn", "files", redact(&waiting)));
            }
            checks.extend(server_checks(config));
        }
        Err(error) => checks.push(check("fail", "server", error.to_string())),
    }
    if crate::v2::on()
        && let Some((runs, text)) = crate::v2::up::look()
    {
        checks.push(check(if runs { "ok" } else { "fail" }, "this-server", text));
    }
    checks.push(match env::var_os("CAIRN_SESSION_ORIGIN") {
        Some(mark) if mark == "automation" => {
            check("ok", "automation", "worker launcher mark is set")
        }
        Some(_) => check("warn", "automation", "launcher mark must be automation"),
        None => check(
            "ok",
            "automation",
            "launcher mark is unset for this process",
        ),
    });
    checks.push(project_check());
    checks.extend(agent_checks(home, &path));
    checks
}

fn config_check(path: &Path) -> Check {
    let Ok(meta) = fs::metadata(path) else {
        return check("fail", "config", format!("missing {}", path.display()));
    };
    #[cfg(unix)]
    if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o077 != 0 {
        return check(
            "warn",
            "config",
            format!("{} is not mode 0600", path.display()),
        );
    }
    let _ = meta;
    check("ok", "config", path.display().to_string())
}

pub(crate) fn outbox_check(config: &Config) -> Check {
    match crate::hook::spool::diagnostics(config) {
        Ok(messages) if messages.is_empty() => check("ok", "outbox", "nothing blocks the outbox"),
        Ok(messages) => check("warn", "outbox", redact(&messages.join(". "))),
        Err(error) => check(
            "warn",
            "outbox",
            format!("outbox evidence is unreadable ({})", error.kind()),
        ),
    }
}

fn server_checks(config: Config) -> Vec<Check> {
    let path = config.path().map(std::path::Path::to_path_buf);
    let client = Client::with_timeout(config, Duration::from_secs(3));
    let health = match client.get("/cairn-memory/health") {
        Ok(health) => health,
        Err(error) => return vec![check("fail", "server", error.to_string())],
    };
    let mut checks = vec![check("ok", "server", "/health 200")];
    checks.push(if health["semantic_search"] == "enabled" {
        check("ok", "semantic", "enabled")
    } else {
        check("warn", "semantic", "disabled; search is keyword only")
    });
    checks.push(match client.get("/cairn-memory/auth/me") {
        Ok(_) => check("ok", "device", "token accepted"),
        Err(error) if error.account_closed() => check("fail", "device", "this account is closed"),
        Err(Error::Status { status: 401, .. }) => check(
            "fail",
            "device",
            format!(
                "device token rejected (HTTP 401); {}",
                crate::auth_hint(path.as_deref())
            ),
        ),
        Err(error) => check("fail", "device", error.to_string()),
    });
    checks
}

pub(crate) fn project_check() -> Check {
    let Ok(cwd) = env::current_dir() else {
        return check("warn", "project", "no current directory");
    };
    if project::toplevel(&cwd).is_none() {
        return check("ok", "project", "not in a git repository");
    }
    match project::read(&cwd) {
        Ok(Some(file)) => {
            // A committed id the server lacks (a wiped or new server) breaks every capture of this
            // checkout, though the file is fine: ask the server. An unreachable one is reported by
            // the server check, so it is not a second failure here.
            let listed = Config::load().ok().and_then(|config| {
                Client::with_timeout(config, Duration::from_secs(3))
                    .get("/cairn-memory/projects")
                    .ok()
            });
            match listed {
                Some(list)
                    if !list.as_array().is_some_and(|projects| {
                        projects.iter().any(|p| p["project_id"] == file.project_id)
                    }) =>
                {
                    check(
                        "fail",
                        "project",
                        format!(
                            "{} is not on the server (wiped or new?) or you are not a member; run cairn init to register or join it",
                            file.project_id
                        ),
                    )
                }
                _ => check("ok", "project", file.project_id),
            }
        }
        Ok(None) => check(
            "warn",
            "project",
            "no .cairn/project.json: project memories are hidden and saves are personal; run cairn init",
        ),
        Err(error) => check("fail", "project", error.to_string()),
    }
}

/// Check MCP and hooks for detected agents, and instruction drift for Cairn-managed installs.
pub(crate) fn agent_checks(home: &Path, config: &Path) -> Vec<Check> {
    let mut checks = Vec::new();
    for paths in &setup::agent_paths(home) {
        let setup::AgentPaths {
            agent,
            folder,
            mcp,
            hook,
            instruction: instruction_name,
        } = paths;
        if !folder.is_dir() {
            continue;
        }
        let managed_mcp = paths.has_mcp();
        let hook_text = fs::read_to_string(hook);
        let managed_hook = hook_text
            .as_ref()
            .is_ok_and(|text| setup::holds_managed(text));
        // A folder left behind by an agent that is not installed is no reason to run setup.
        if !managed_mcp && !managed_hook && !paths.cli_found() {
            continue;
        }
        let tools = if *agent == "hermes" {
            "memory provider"
        } else {
            "MCP entry"
        };
        checks.push(if managed_mcp && *agent == "hermes" && setup::hermes::gateway_profile(&mcp[0]) {
            // Doctor reads files: a gateway process that was running during setup still lacks the chat hook.
            check(
                "ok",
                "agents",
                "hermes gateway files present; a gateway process loads them only when it starts",
            )
        } else if managed_mcp && *agent == "hermes" {
            check(
                "ok",
                "agents",
                "hermes memory provider present; a running Hermes or Hermes gateway process loads it only when it starts",
            )
        } else if managed_mcp {
            check("ok", "agents", format!("{agent} {tools} present"))
        } else {
            check(
                "warn",
                "agents",
                format!("{agent} has no Cairn {tools}; run cairn setup"),
            )
        });
        checks.push(
            if hook_text
                .as_ref()
                .is_ok_and(|text| text.contains("cairn_hook.py") || text.contains("hook/run-hook"))
            {
                check(
                    "warn",
                    "hooks",
                    format!("{agent} hook still runs the retired Python script; run cairn setup"),
                )
            } else if managed_hook {
                let repair = hook_text
                    .as_ref()
                    .ok()
                    .filter(|_| *agent == "claude")
                    .map(|_| setup::claude::repair_save_matcher(hook, home, config));
                match repair {
                    Some(Ok(true)) => check(
                        "ok",
                        "hooks",
                        "Claude Code save hook repaired. Restart Claude Code to load it.",
                    ),
                    Some(Err(error)) => check(
                        "warn",
                        "hooks",
                        format!(
                            "Claude Code save hook repair failed ({}); run cairn setup",
                            redact(&error)
                        ),
                    ),
                    _ => check("ok", "hooks", format!("{agent} hook present")),
                }
            } else {
                check(
                    "warn",
                    "hooks",
                    format!("{agent} has no Cairn hook; run cairn setup"),
                )
            },
        );
        if managed_hook
            && let Ok(text) = &hook_text
            && let Some(problem) = setup::hook_problem(
                agent,
                text,
                cfg!(windows),
                || setup::claude_version(home),
                env::var("GROK_SHELL").ok(),
            )
        {
            checks.push(check(
                "warn",
                "hooks",
                format!("{agent} {problem}; run cairn setup --agent {agent}"),
            ));
        }
        if !managed_mcp && !managed_hook {
            continue;
        }
        if *agent == "claude"
            && managed_hook
            && hook_text
                .as_ref()
                .is_ok_and(|text| !setup::claude::has_question_hook(text))
        {
            checks.push(check(
                "warn",
                "hooks",
                "Claude Code is missing the Cairn question-answer hook. Run cairn setup claude and restart Claude Code.",
            ));
        }
        if *agent == "hermes"
            && let Some(warning) = setup::hermes::version_warning(home)
        {
            checks.push(check("warn", "hermes", warning));
        }
        let instruction = folder.join(instruction_name);
        if !(*agent == "hermes" && setup::hermes::gateway_profile(&folder.join("config.yaml")))
            && let Some(issue) = setup::instruction_issue(&instruction)
        {
            checks.push(check(
                "warn",
                "instructions",
                format!(
                    "{agent} {}: {issue}; run cairn setup {agent}",
                    redact(&instruction.display().to_string())
                ),
            ));
        }
        if let Some(length) = instruction_read(agent, folder, &instruction) {
            checks.push(length);
        }
        if *agent == "claude"
            && !setup::claude::keeps_native_memory(hook)
            && let Ok(cwd) = env::current_dir()
            && let Some(index) = claude_memory::index_without_pointer(&cwd, home)
        {
            checks.push(check(
                "warn",
                "claude-memory",
                format!(
                    "{} is missing the Cairn pointer; run cairn import claude-memory",
                    redact(&index.display().to_string())
                ),
            ));
        }
    }
    checks
}

/// A documented read limit for the instruction file this agent actually loads.
/// Grok documents no size cap. OpenCode's instructions page states no limit.
/// Hermes scales `SOUL.md` with the model window (floor 20,000 characters), so there is no single number to apply.
struct ReadLimit {
    name: &'static str,
    file: &'static str,
    limit: usize,
    /// How the vendor writes the number, for example `32 KiB`.
    says: &'static str,
    source: &'static str,
}

fn read_limit(agent: &str, folder: &Path) -> Option<ReadLimit> {
    match agent {
        "codex" => Some(match codex_configured_max(folder) {
            Some(limit) => ReadLimit {
                name: "Codex",
                file: "AGENTS.md",
                limit,
                says: "",
                source: "(project_doc_max_bytes in its config)",
            },
            None => ReadLimit {
                name: "Codex",
                file: "AGENTS.md",
                limit: CODEX_PROJECT_DOC_MAX_BYTES,
                says: "32 KiB",
                source: "by default (its docs)",
            },
        }),
        "claude" => Some(ReadLimit {
            name: "Claude Code",
            file: "CLAUDE.md",
            limit: CLAUDE_MD_MAX_BYTES,
            says: "4 MiB",
            source: "(its docs)",
        }),
        "antigravity" => Some(ReadLimit {
            name: "Antigravity",
            file: "AGENTS.md",
            limit: ANTIGRAVITY_RULE_MAX_BYTES,
            says: "24,000 bytes",
            source: "(its docs)",
        }),
        _ => None,
    }
}

fn codex_configured_max(folder: &Path) -> Option<usize> {
    let text = fs::read_to_string(folder.join("config.toml")).ok()?;
    let doc = text.parse::<toml_edit::DocumentMut>().ok()?;
    let value = doc.get("project_doc_max_bytes")?.as_integer()?;
    usize::try_from(value).ok()
}

fn format_bytes(bytes: usize) -> String {
    if bytes != 0 && bytes.is_multiple_of(1024 * 1024) {
        format!("{} MiB", bytes / (1024 * 1024))
    } else if bytes != 0 && bytes.is_multiple_of(1024) {
        format!("{} KiB", bytes / 1024)
    } else {
        format!("{bytes} bytes")
    }
}

/// `ok` when the file and the Cairn block both sit inside the vendor's read.
/// `warn` when the file is longer, or the block starts at or after the cut.
fn instruction_read(agent: &str, folder: &Path, path: &Path) -> Option<Check> {
    let spec = read_limit(agent, folder)?;
    let text = fs::read_to_string(path).ok()?;
    let size = text.len();
    let block = text.find(setup::INSTRUCTION_BEGIN);
    let over = size > spec.limit;
    let past = block.is_some_and(|start| start >= spec.limit);
    if block.is_none() && !over {
        return None;
    }
    let amount = if spec.says.is_empty() {
        format_bytes(spec.limit)
    } else {
        spec.says.to_owned()
    };
    let block_at = match block {
        Some(start) => format!("the Cairn block starts at {}", format_bytes(start)),
        None => "the Cairn block is missing".to_owned(),
    };
    Some(check(
        if over || past { "warn" } else { "ok" },
        "instructions",
        format!(
            "{} reads at most {amount} of {} {}; this file is {} and {block_at}",
            spec.name,
            spec.file,
            spec.source,
            format_bytes(size)
        ),
    ))
}

pub fn print(checks: &[Check]) -> bool {
    for check in checks {
        let (level, name, detail) = (check.level, check.name, &check.detail);
        match crate::v2::on() {
            true => println!("{level:<8}  {name:<8}  {detail}"),
            false => println!("{level:<4}  {name}  {detail}"),
        }
    }
    checks
        .iter()
        .any(|check| matches!(check.level, "fail" | "you"))
}
