//! Hermes loads scoped MCP servers from YAML and native plugins from its profile directory.

use super::{Ctx, MARKER, Plan, R, UNMARKED, instruction_file, read, starts_with_line};
use serde_json::json;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::{env, fs};
use yaml_serde::{Mapping, Value};

const PLUGIN_NAME: &str = "cairn-memory";
const ENABLED_MARKER: &str = "CAIRN_SETUP_PLUGIN_ENABLED";
const FILE_MARKER: &str = "# CAIRN_SETUP_MANAGED";
const MANIFEST: &str = include_str!("hermes/plugin.yaml");
const PLUGIN: &str = include_str!("hermes/plugin.py");

pub(crate) fn config_dir(home: &Path) -> PathBuf {
    if let Ok(dir) = env::var("HERMES_HOME")
        && !dir.trim().is_empty()
    {
        let dir = dir.trim();
        return dir
            .strip_prefix("~/")
            .map_or_else(|| PathBuf::from(dir), |relative| home.join(relative));
    }
    let suffix = env::var("HERMES_DATA_DIR_SUFFIX").unwrap_or_default();
    if cfg!(windows) {
        let local = env::var_os("LOCALAPPDATA")
            .filter(|dir| !dir.is_empty())
            .map_or_else(|| home.join("AppData/Local"), PathBuf::from);
        return local.join(format!("hermes{suffix}"));
    }
    home.join(format!(".hermes{suffix}"))
}

/// The oldest Hermes with the plugin and provider surface Cairn uses (`transform_tool_result`,
/// bound gateway session context).
const MIN_RELEASE: (u32, u32, u32) = (2026, 4, 23);

/// A warning when the installed Hermes is older than Cairn needs or its version cannot be read. Reads
/// the release date the installer's checkout carries; never runs Hermes.
pub(crate) fn version_warning(home: &Path) -> Option<String> {
    let profile = config_dir(home);
    // Profiles live in `<root>/profiles/<name>`; the installer's checkout is `<root>/hermes-agent`.
    let root = (profile.parent().and_then(Path::file_name) == Some("profiles".as_ref()))
        .then(|| {
            profile
                .parent()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
        })
        .flatten();
    let found = [Some(profile), root, Some(home.join(".hermes"))]
        .into_iter()
        .flatten()
        .find_map(|dir| release_date(&dir.join("hermes-agent/hermes_cli/__init__.py")));
    let needed = "Cairn needs Hermes v2026.4.23 or newer; older Hermes never delivers command warnings or failed-command recall, and gateway chat memory is off";
    match found {
        Some(release) if release >= MIN_RELEASE => None,
        Some((year, month, day)) => Some(format!(
            "Hermes v{year}.{month}.{day} found. {needed}. Run hermes update."
        )),
        None => Some(format!(
            "Hermes version unknown (no hermes-agent/hermes_cli/__init__.py found). {needed}."
        )),
    }
}

/// `__release_date__ = "2026.4.23"` from Hermes's `hermes_cli/__init__.py`.
fn release_date(path: &Path) -> Option<(u32, u32, u32)> {
    let text = fs::read_to_string(path).ok()?;
    let value = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("__release_date__"))?
        .split('"')
        .nth(1)?;
    let mut parts = value.split('.').map(|part| part.parse().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

pub(crate) fn hook_file(home: &Path) -> PathBuf {
    config_dir(home)
        .join("plugins")
        .join(PLUGIN_NAME)
        .join("__init__.py")
}

pub(super) fn plan(ctx: &Ctx) -> R<Plan> {
    let folder = config_dir(&ctx.home);
    let hook = hook_file(&ctx.home);
    let manifest = hook.with_file_name("plugin.yaml");
    for path in [&hook, &manifest] {
        let before = read(path)?;
        if !starts_with_line(&before, FILE_MARKER) && path.symlink_metadata().is_ok() {
            return Err("an unmarked Hermes cairn-memory plugin exists; move it first".into());
        }
    }
    if !ctx.remove
        && ["plugin.yml", "plugin.json"]
            .iter()
            .any(|name| hook.with_file_name(name).exists())
    {
        return Err("an unmarked Hermes cairn-memory plugin exists; move it first".into());
    }
    let config = folder.join("config.yaml");
    let (text, gateway) = config_text(&config, ctx)?;
    let config = (config, text);
    let instructions = instruction_file(folder.join("SOUL.md"), ctx.remove || gateway)?;
    if ctx.remove {
        let root = folder.clone();
        let after: super::After = Box::new(move |_| {
            let mut owned = false;
            for path in [&manifest, &hook] {
                if starts_with_line(&read(path)?, FILE_MARKER) {
                    fs::remove_file(path)
                        .or_else(|error| match error.kind() {
                            ErrorKind::NotFound => Ok(()),
                            _ => Err(error),
                        })
                        .map_err(|error| format!("cannot remove {}: {error}", path.display()))?;
                    owned = true;
                }
            }
            // Hermes's Python caches bytecode for our __init__.py; drop only that cache, and only from
            // our own plugin's real cache folder, never through a link.
            let cache = hook.with_file_name("__pycache__");
            if owned
                && cache.symlink_metadata().is_ok_and(|meta| meta.is_dir())
                && super::below(&root, &cache)
            {
                for entry in fs::read_dir(&cache).into_iter().flatten().flatten() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if name.starts_with("__init__.") && name.ends_with(".pyc") {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
            // Only empty folders inside the profile go; one holding the user's files stays.
            for folder in std::iter::once(cache.as_path()).chain(hook.ancestors().skip(1).take(2)) {
                if super::below(&root, folder) {
                    let _ = fs::remove_dir(folder);
                }
            }
            Ok(())
        });
        return Ok(Plan {
            files: vec![config, instructions],
            native: None,
            after: Some(after),
        });
    }
    let paths = json!([ctx.exe, ctx.config.to_string_lossy()]).to_string();
    let tools = crate::tools::tools_list()["tools"].to_string();
    let script = PLUGIN
        .replacen("__CAIRN_PATHS__", &paths, 1)
        .replacen(
            "__CAIRN_GATEWAY__",
            if gateway { "True" } else { "False" },
            1,
        )
        .replacen("__CAIRN_TOOLS__", &json!(tools).to_string(), 1);
    Ok(Plan {
        files: vec![
            config,
            (hook, script),
            (manifest, MANIFEST.to_owned()),
            instructions,
        ],
        native: None,
        after: None,
    })
}

fn parse_config(raw: &str) -> R<Value> {
    let mut root: Value =
        yaml_serde::from_str(raw).map_err(|_| "cannot parse Hermes config.yaml")?;
    root.apply_merge()
        .map_err(|_| "cannot resolve Hermes config.yaml merges")?;
    Ok(root)
}

fn plugin_settings(root: &Value) -> &Value {
    &root["plugins"]["entries"][PLUGIN_NAME]["settings"]
}

/// Whether the profile selects Cairn as its Hermes memory provider.
pub(crate) fn provider_set(path: &Path) -> bool {
    read(path)
        .and_then(|raw| parse_config(&raw))
        .is_ok_and(|root| root["memory"]["provider"].as_str() == Some(PLUGIN_NAME))
}

pub(crate) fn gateway_profile(path: &Path) -> bool {
    read(path)
        .and_then(|raw| parse_config(&raw))
        .is_ok_and(|root| plugin_settings(&root)["cairn_gateway"].as_bool() == Some(true))
}

/// `[]` when `memory.provider` was absent, `[value]` with its exact value otherwise.
const PREVIOUS_PROVIDER: &str = "previous_memory_provider";

fn config_text(path: &Path, ctx: &Ctx) -> R<(String, bool)> {
    let raw = read(path)?;
    let mut root = parse_config(&raw)?;
    let before = root.clone();
    let settings = plugin_settings(&root);
    let had_settings = settings.is_mapping();
    let gateway = !ctx.remove && (ctx.gateway || settings["cairn_gateway"].as_bool() == Some(true));
    let saved = settings.get(PREVIOUS_PROVIDER).cloned();
    let mut owns_enable = settings[ENABLED_MARKER].as_bool() == Some(true);
    let config = as_mapping(&mut root, "Hermes config.yaml")?;

    // Cairn's provider tools replace the MCP entry in Hermes; earlier setups left one.
    let servers = as_mapping(
        config.entry("mcp_servers".into()).or_insert(Value::Null),
        "mcp_servers",
    )?;
    if let Some(existing) = servers.get("cairn") {
        let marked = |marker| existing["env"][marker].as_str() == Some("1");
        if !marked(MARKER) {
            return Err(UNMARKED.into());
        }
        owns_enable |= marked(ENABLED_MARKER);
        servers.remove("cairn");
    }
    if servers.is_empty() {
        config.remove("mcp_servers");
    }

    let memory = as_mapping(
        config.entry("memory".into()).or_insert(Value::Null),
        "memory",
    )?;
    let current = memory.get("provider").cloned();
    let ours = current.as_ref().and_then(Value::as_str) == Some(PLUGIN_NAME);
    let mut previous = None;
    if ctx.remove {
        // Restore only while Cairn still holds the slot: a later user choice wins.
        if ours {
            match saved
                .as_ref()
                .and_then(Value::as_sequence)
                .and_then(|v| v.first())
            {
                Some(value) => memory.insert("provider".into(), value.clone()),
                None => memory.remove("provider"),
            };
        }
    } else if !ours {
        previous = Some(Value::Sequence(current.into_iter().collect()));
        memory.insert("provider".into(), PLUGIN_NAME.into());
    }
    if memory.is_empty() {
        config.remove("memory");
    }

    if !ctx.remove || owns_enable {
        let plugins = as_mapping(
            config.entry("plugins".into()).or_insert(Value::Null),
            "plugins",
        )?;
        let name = Value::from(PLUGIN_NAME);
        if !ctx.remove
            && plugins
                .get("disabled")
                .and_then(Value::as_sequence)
                .is_some_and(|list| list.contains(&name))
        {
            return Err("cairn-memory is disabled in Hermes plugins.disabled".into());
        }
        let enabled = plugins.entry("enabled".into()).or_insert(Value::Null);
        if enabled.is_null() {
            *enabled = Value::Sequence(Vec::new());
        }
        let enabled = enabled
            .as_sequence_mut()
            .ok_or("plugins.enabled must be a list")?;
        if ctx.remove {
            enabled.retain(|entry| entry != &name);
        } else if !enabled.contains(&name) {
            enabled.push(name);
            owns_enable = true;
        }
    }

    if !ctx.remove || had_settings {
        let settings = settings_mut(config)?;
        for key in ["chat_owner_hashes", "chat_projects"] {
            settings.remove(key);
        }
        if ctx.remove {
            // The chat salt stays so a later setup finds the profile's chat memories.
            for key in ["cairn_gateway", ENABLED_MARKER, PREVIOUS_PROVIDER] {
                settings.remove(key);
            }
        } else {
            if owns_enable {
                settings.insert(ENABLED_MARKER.into(), true.into());
            }
            if let Some(previous) = previous {
                settings.insert(PREVIOUS_PROVIDER.into(), previous);
            }
            if gateway {
                settings.insert("cairn_gateway".into(), true.into());
                settings
                    .entry("chat_salt".into())
                    .or_insert_with(|| cairn_core::id::new_id("salt").into());
            }
        }
        prune_settings(config);
    }
    if root == before {
        return Ok((raw, gateway));
    }
    let text = yaml_serde::to_string(&root).map_err(|_| "cannot serialize Hermes config.yaml")?;
    Ok((text, gateway))
}

fn settings_mut(config: &mut Mapping) -> R<&mut Mapping> {
    let mut map = config;
    for (key, name) in [
        ("plugins", "plugins"),
        ("entries", "plugins.entries"),
        (PLUGIN_NAME, PLUGIN_NAME),
        ("settings", "Cairn plugins settings"),
    ] {
        map = as_mapping(map.entry(key.into()).or_insert(Value::Null), name)?;
    }
    Ok(map)
}

/// Drops the settings path's mappings that this run left empty, innermost first.
fn prune_settings(config: &mut Mapping) {
    fn prune(map: &mut Mapping, path: &[&str]) {
        let Some((key, rest)) = path.split_first() else {
            return;
        };
        if let Some(child) = map.get_mut(*key).and_then(Value::as_mapping_mut) {
            prune(child, rest);
            if child.is_empty() {
                map.remove(*key);
            }
        }
    }
    prune(config, &["plugins", "entries", PLUGIN_NAME, "settings"]);
}

fn as_mapping<'a>(value: &'a mut Value, name: &str) -> R<&'a mut Mapping> {
    if value.is_null() {
        *value = Value::Mapping(Mapping::new());
    }
    value
        .as_mapping_mut()
        .ok_or_else(|| format!("{name} must be a mapping"))
}
