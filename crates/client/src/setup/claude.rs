//! Claude Code: hooks and MCP permissions, the MCP entry and the global `CLAUDE.md` block.

use super::{
    Ctx, KEEP_NATIVE_MEMORY, MANAGED_FLAG, Plan, R, command_line, edit_json, hooks_text,
    instruction_file, jsonc, managed, mcp_text, pre_tool_hook, read, write_private,
};
use crate::claude_memory;
use serde_json::{Value, json};
use std::path::Path;

pub(crate) const SAVE_TOOL: &str = "mcp__cairn__memory_save";

/// Tools that have to know for which session they are called. Claude Code tells only its hooks.
pub(super) fn session_tools() -> &'static str {
    if crate::v2::on() {
        "mcp__cairn__memory_save|mcp__cairn__memory_search|mcp__cairn__memory_settle|mcp__cairn__memory_get|mcp__cairn__work_update"
    } else {
        SAVE_TOOL
    }
}

pub(crate) fn has_question_hook(text: &str) -> bool {
    jsonc::read(text).is_ok_and(|root| {
        root.value["hooks"]["PostToolUse"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|group| {
                let matcher = group["matcher"].as_str().unwrap_or_default();
                (matches!(matcher, "" | "*" | ".*")
                    || matcher.split('|').any(|name| name == "AskUserQuestion"))
                    && group["hooks"].as_array().into_iter().flatten().any(managed)
            })
    })
}

pub(super) const EVENTS: [(&str, u32); 8] = [
    ("SessionStart", 10),
    ("UserPromptSubmit", 5),
    ("PreToolUse", 3),
    ("PostToolUse", 10),
    ("PostToolUseFailure", 3),
    ("Stop", 10),
    ("PreCompact", 10),
    ("SessionEnd", 3),
];

pub(super) fn plan(ctx: &Ctx) -> R<Plan> {
    let folder = claude_memory::config_dir(&ctx.home);
    let settings = folder.join("settings.json");
    // The default `~/.claude.json` sits beside `~/.claude`; a custom config dir holds its own.
    let mcp = if ctx.dir("CLAUDE_CONFIG_DIR").is_some() {
        folder.join(".claude.json")
    } else {
        ctx.home.join(".claude.json")
    };
    let entry = json!({"type": "stdio", "command": ctx.exe, "args": ["mcp"], "env": ctx.mcp_env()});
    let settings_text = permissions_text(hooks_text(&settings, ctx, &EVENTS)?, ctx.remove)?;
    let mut files = vec![
        (settings, settings_text),
        (mcp.clone(), mcp_text(&mcp, &entry, ctx.remove)?),
    ];
    // Register the server before granting its permission and revoke permission before removal.
    if !ctx.remove {
        files.reverse();
    }
    files.push(instruction_file(folder.join("CLAUDE.md"), ctx.remove)?);
    Ok(Plan {
        files,
        native: None,
        after: None,
    })
}

pub(crate) fn keeps_native_memory(settings: &Path) -> bool {
    let Ok(root) = read(settings).and_then(|text| jsonc::read(&text)) else {
        return false;
    };
    root.value["hooks"]["SessionStart"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|group| group["hooks"].as_array())
        .flatten()
        .any(|handler| {
            let flags = format!(" {MANAGED_FLAG} {KEEP_NATIVE_MEMORY}");
            managed(handler) && command_line(handler).ends_with(&flags)
        })
}

/// Whether an installed Cairn handler is in exec form, so that a repair writes the same.
fn uses_exec_form(settings: &Path) -> bool {
    let Ok(root) = read(settings).and_then(|text| jsonc::read(&text)) else {
        return false;
    };
    root.value["hooks"]
        .as_object()
        .into_iter()
        .flat_map(|events| events.values())
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(|group| group["hooks"].as_array())
        .flatten()
        .any(|handler| handler["args"].is_array() && managed(handler))
}

/// Repairs older managed installs without rewriting other hook settings or MCP registrations.
pub(crate) fn repair_save_matcher(settings: &Path, home: &Path, config: &Path) -> R<bool> {
    let restore = |text: &str, path: &[&str]| {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let exe = exe.to_string_lossy();
        let ctx = Ctx {
            agent: "claude",
            remove: false,
            exe: &super::plain_path(&exe),
            config,
            home: home.to_path_buf(),
            keep_native_memory: keeps_native_memory(settings),
            gateway: false,
            exec_form: uses_exec_form(settings),
        };
        let timeout = EVENTS
            .iter()
            .find(|(event, _)| *event == "PreToolUse")
            .unwrap()
            .1;
        jsonc::push(text, path, &pre_tool_hook(&ctx, timeout))
    };
    let mut changed = false;
    let after = edit_json(settings, |text, root| {
        let path = ["hooks", "PreToolUse"];
        let groups = root
            .get("hooks")
            .and_then(|hooks| hooks["PreToolUse"].as_array())
            .map_or(&[][..], Vec::as_slice);
        let mut older = None;
        for (index, group) in groups.iter().enumerate() {
            let Some(handlers) = group["hooks"].as_array() else {
                continue;
            };
            let ours: Vec<_> = handlers.iter().filter(|handler| managed(handler)).collect();
            if ours.is_empty() {
                continue;
            }
            let matcher = group["matcher"].as_str().unwrap_or_default();
            if matcher.is_empty()
                || matcher == ".*"
                || matcher.split('|').any(|name| name == SAVE_TOOL)
            {
                return Ok(text.to_owned());
            }
            older = Some((index, matcher, ours, handlers.len()));
        }
        changed = true;
        let Some((index, matcher, ours, count)) = older else {
            return restore(text, &path);
        };
        if ours.len() == count {
            jsonc::put(
                text,
                &["hooks", "PreToolUse", &index.to_string(), "matcher"],
                &json!(format!("{matcher}|{SAVE_TOOL}")),
            )
        } else {
            jsonc::push(text, &path, &json!({"matcher": SAVE_TOOL, "hooks": ours}))
        }
    })?;
    if !changed {
        return Ok(false);
    }
    write_private(settings, after.as_bytes()).map_err(|error| error.to_string())?;
    Ok(true)
}

fn permissions_text(mut text: String, remove: bool) -> R<String> {
    const RULE: &str = "mcp__cairn";
    const ALLOW: &[&str] = &["permissions", "allow"];
    if text.trim().is_empty() {
        return Ok(text);
    }
    let root = jsonc::read(&text)?.value;
    let allow = match root.get("permissions") {
        None => None,
        Some(Value::Object(map)) => map.get("allow"),
        Some(_) => return Err("permissions must be an object".into()),
    };
    let rules = match allow {
        None => &[][..],
        Some(Value::Array(rules)) => rules,
        Some(_) => return Err("permissions.allow must be an array".into()),
    };
    if remove {
        for (index, rule) in rules.iter().enumerate().rev() {
            if rule == RULE {
                text = jsonc::delete_item(&text, &["permissions", "allow", &index.to_string()])?;
            }
        }
    } else if !rules
        .iter()
        .any(|rule| rule == RULE || rule == "mcp__cairn__*")
    {
        return jsonc::push(&text, ALLOW, &json!(RULE));
    }
    Ok(text)
}
