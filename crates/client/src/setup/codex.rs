//! Codex: hook commands in `hooks.json`; the MCP entry goes through `codex mcp add/remove`, and
//! comes out of `config.toml` directly when the CLI is gone.

use super::{
    After, Ctx, MARKER, Plan, R, add_args, hooks_text, instruction_file, native, owned, read, which,
};
use serde_json::{Value, json};
use std::fs;
use std::ops::Range;
use std::path::Path;
use toml_edit::{Document, DocumentMut, Item, Key, Table, value};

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

/// `config.toml` without Cairn's MCP entry. Only the lines of the entry are cut, by the parser's
/// positions, so every other byte stays. An entry that is not Cairn's is refused, as elsewhere.
fn without_entry(path: &Path) -> R<String> {
    let text = read(path)?;
    let config = Document::parse(text.as_str()).map_err(|_| "cannot parse Codex config.toml")?;
    let Some(servers) = config.get("mcp_servers") else {
        return Ok(text);
    };
    let Some((key, server)) = servers
        .as_table_like()
        .and_then(|servers| servers.get_key_value("cairn"))
    else {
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
    // Servers written inside one pair of braces share lines: none of them is Cairn's alone.
    if servers.as_inline_table().is_some() {
        let mut config = config.into_mut();
        if let Some(servers) = config["mcp_servers"].as_table_like_mut() {
            servers.remove("cairn");
        }
        return Ok(keeping_endings(&text, config.to_string()));
    }
    let mut cuts = Vec::new();
    entry_lines(&text, key, server, &mut cuts);
    cuts.sort_unstable_by_key(|cut| cut.start);
    // Blank lines between two statements of the entry are part of it.
    let mut joined: Vec<Range<usize>> = Vec::new();
    for cut in cuts {
        match joined.last_mut() {
            Some(last) if text[last.end..cut.start].trim().is_empty() => last.end = cut.end,
            _ => joined.push(cut),
        }
    }
    let mut left = text.clone();
    for cut in joined.into_iter().rev() {
        left.replace_range(cut, "");
    }
    // Never write a file that Codex cannot read, or one that still holds the entry.
    let cut_through = Document::parse(left.as_str()).is_ok_and(|config| {
        config
            .get("mcp_servers")
            .and_then(|servers| servers.get("cairn"))
            .is_none()
    });
    if !cut_through {
        return Err(
            "cannot take Cairn's MCP entry out of Codex config.toml; remove it by hand".into(),
        );
    }
    Ok(left)
}

/// The lines of each statement that makes up the item under `key`: table headers and `key = value`
/// pairs. A comment on a line of its own is the user's and is not part of it.
fn entry_lines(text: &str, key: &Key, item: &Item, cuts: &mut Vec<Range<usize>>) {
    match item {
        Item::Value(value) => {
            if let (Some(key), Some(value)) = (key.span(), value.span()) {
                cuts.push(whole_lines(text, key.start..value.end));
            }
        }
        Item::Table(table) => table_lines(text, table, cuts),
        Item::ArrayOfTables(tables) => {
            for table in tables.iter() {
                table_lines(text, table, cuts);
            }
        }
        Item::None => {}
    }
}

fn table_lines(text: &str, table: &Table, cuts: &mut Vec<Range<usize>>) {
    // A dotted or implicit table has no header.
    if !table.is_dotted()
        && !table.is_implicit()
        && let Some(header) = table.span()
    {
        cuts.push(whole_lines(text, header));
    }
    for (name, _) in table.iter() {
        if let Some((key, item)) = table.get_key_value(name) {
            entry_lines(text, key, item, cuts);
        }
    }
}

/// `span` widened to whole lines. A byte order mark is not part of the first line.
fn whole_lines(text: &str, span: Range<usize>) -> Range<usize> {
    let first = text.len() - text.trim_start_matches('\u{feff}').len();
    let start = text[..span.start].rfind('\n').map_or(first, |at| at + 1);
    let end = text[span.end..]
        .find('\n')
        .map_or(text.len(), |at| span.end + at + 1);
    start..end
}

/// The TOML library writes each line ending as `\n`: a file with Windows endings keeps them.
fn keeping_endings(original: &str, edited: String) -> String {
    if original.contains("\r\n") && !original.replace("\r\n", "").contains('\n') {
        edited.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        edited
    }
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
    Ok(keeping_endings(&text, config.to_string()))
}
