//! Codex: hook commands in `hooks.json`; the MCP entry goes through `codex mcp add/remove`, and\n//! comes out of `config.toml` directly when the CLI is gone.

use super::{
    After, Ctx, MARKER, Plan, R, add_args, hooks_text, instruction_file, native, owned, read, which,
};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use toml_edit::{DocumentMut, Item, value};

const EVENTS: [(&str, u32); 6] = [
    ("SessionStart", 10),
    ("UserPromptSubmit", 5),
    ("PreToolUse", 3),
    ("PostToolUse", 10),
    ("Stop", 10),
    ("SessionEnd", 3),
];

pub(super) fn plan(ctx: &Ctx) -> R<Plan> {
    let folder = ctx
        .dir("CODEX_HOME")
        .unwrap_or_else(|| ctx.home.join(".codex"));
    let path = folder.join("hooks.json");
    let text = hooks_text(&path, ctx, &EVENTS)?;
    let mut files = vec![
        (path, text),
        instruction_file(folder.join("AGENTS.md"), ctx.remove)?,
    ];
    if ctx.remove && which("codex").is_none() {
        let config = folder.join("config.toml");
        let without = without_entry(&config)?;
        files.push((config, without));
        return Ok(Plan {
            files,
            native: None,
            after: None,
        });
    }
    let listed = native("codex", &["list".into(), "--json".into()], &ctx.home)?;
    let entries = match serde_json::from_str::<Value>(&listed) {
        Ok(Value::Array(entries)) => entries,
        _ => return Err("codex mcp list returned an invalid configuration".into()),
    };
    let current = entries.iter().find(|entry| entry["name"] == "cairn");
    let transport = current.map(|entry| &entry["transport"]);
    if transport.is_some_and(|t| !owned(t)) {
        return Err(super::UNMARKED.into());
    }
    let command = if ctx.remove {
        current.map(|_| vec!["remove".to_owned(), "cairn".to_owned()])
    } else if transport.is_some_and(|t| {
        t["command"] == ctx.exe
            && t["args"] == json!(["mcp"])
            && t["env"] == Value::Object(ctx.mcp_env())
    }) {
        None
    } else {
        Some(add_args(vec!["add".into(), "cairn".into()], ctx))
    };
    let after: Option<After> = if ctx.remove {
        let config = folder.join("config.toml");
        // `codex mcp remove` can leave an empty config.toml; one with any other content stays.
        command.is_some().then(|| -> After {
            Box::new(move |_| {
                if super::is_empty_config(&read(&config)?) {
                    let _ = fs::remove_file(&config);
                }
                Ok(())
            })
        })
    } else {
        let config = folder.join("config.toml");
        Some(Box::new(move |files| {
            let text = approve_tools(&config)?;
            files.push((config, text));
            Ok(())
        }))
    };
    Ok(Plan {
        files,
        native: command,
        after,
    })
}

/// `config.toml` without Cairn's MCP entry. An entry that is not Cairn's is refused, as elsewhere.
fn without_entry(path: &Path) -> R<String> {
    let text = read(path)?;
    let mut config = text
        .parse::<DocumentMut>()
        .map_err(|_| "cannot parse Codex config.toml")?;
    let Some(servers) = config
        .get_mut("mcp_servers")
        .and_then(Item::as_table_like_mut)
    else {
        return Ok(text);
    };
    let Some(server) = servers.get("cairn") else {
        return Ok(text);
    };
    if server
        .get("env")
        .and_then(|env| env.get(MARKER))
        .and_then(Item::as_str)
        != Some("1")
    {
        return Err(super::UNMARKED.into());
    }
    // Comments above its header are the user's, and `remove` would take them along.
    let above = server
        .as_table()
        .and_then(|table| table.decor().prefix())
        .and_then(|prefix| prefix.as_str())
        .filter(|prefix| prefix.contains('#'))
        .map(str::to_owned);
    servers.remove("cairn");
    if let Some(above) = above {
        let trailing = format!("{above}{}", config.trailing().as_str().unwrap_or_default());
        config.set_trailing(trailing);
    }
    Ok(config.to_string())
}

fn approve_tools(path: &Path) -> R<String> {
    const MODE: &str = "default_tools_approval_mode";
    // Native MCP registration has no approval flag. Edit only the table it registered.
    let text = read(path)?;
    let mut config = text
        .parse::<DocumentMut>()
        .map_err(|_| "cannot parse Codex config.toml")?;
    let server = config
        .get_mut("mcp_servers")
        .and_then(|servers| servers.get_mut("cairn"))
        .and_then(Item::as_table_like_mut)
        .ok_or("missing cairn MCP entry in Codex config.toml")?;
    if server
        .get("env")
        .and_then(|env| env.get(MARKER))
        .and_then(Item::as_str)
        != Some("1")
    {
        return Err(super::UNMARKED.into());
    }
    if server.get(MODE).and_then(Item::as_str) == Some("approve") {
        return Ok(text);
    }
    server.insert(MODE, value("approve"));
    Ok(config.to_string())
}
