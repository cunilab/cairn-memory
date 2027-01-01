//! The five tools of 0.2.0, for MCP, for Hermes and as commands. An agent gets text, not JSON.

use super::checks;
use super::here::Here;
use crate::hook::spool::Spool;
use crate::tools::Tool;
use crate::{Client, Config, Error};
use cairn_core::v2::reply::{Memory, Saved, Settle, Settled};
use cairn_core::v2::{At, Check, Refusal, Save, rows};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

const MEMORIES: &str = "/cairn-memory/v2/memories";
/// A person's words are on their way while an agent quotes them. This long a save waits for them.
const WAIT_FOR_WORDS: Duration = Duration::from_secs(2);

/// Where a call comes from, and with what it asks the server.
pub(crate) struct Link<'a> {
    pub client: &'a Client,
    pub config: &'a Config,
    pub here: &'a Here,
}

fn text(about: &str) -> Value {
    json!({"type": "string", "description": about})
}

fn list(most: usize, about: &str) -> Value {
    json!({"type": "array", "maxItems": most, "items": {"type": "string"}, "description": about})
}

fn flag(about: &str) -> Value {
    json!({"type": "boolean", "description": about})
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required})
}

/// `file: text` or `{"path", "has"}`.
const CHECK: &str = "file: exact text of one line that proves it, such as limits.toml: max_mb = 50";

pub const TOOLS: [Tool; 3] = [
    Tool {
        name: "memory_save",
        description: "Save one thing a new agent would get wrong: when it applies, what to do, why. Not what the code already says, and not what was done. Send it with your next tool call.",
        cli: "save",
        route: "",
        schema: || {
            object(
                json!({
                    "answer": text("1 or 2 sentences, at most 240 characters"),
                    "topic": text("1 or 2 words. An existing topic if it fits"),
                    "asks": list(3, "what somebody would type who needs this, in other words, one in the person's language"),
                    "instead_of": list(3, "wrong commands this prevents"),
                    "check": list(3, CHECK),
                    "proof": list(5, "commit, command or link"),
                    "more": text("steps that don't fit"),
                    "replaces": text("code of the memory this corrects"),
                    "rule": flag("must always be followed. Needs said"),
                    "said": text("the person's exact words"),
                    "stop": flag("a rule that blocks instead_of"),
                    "for": text("who gets a rule: main, worker, codex, a role"),
                    "because": list(5, "codes of its reasons"),
                    "except": text("code of the memory this is an exception to"),
                    "about": text("one library or tool, such as sqlx"),
                    "general": flag("true in any project that uses about"),
                    "until": text("last day it counts, 2027-01-31"),
                    "space": json!({"type": "string", "enum": ["project", "me", "team", "chat"]}),
                    "project": text("another project of the person"),
                }),
                &["answer", "topic"],
            )
        },
    },
    Tool {
        name: "memory_settle",
        description: "Say which of two memories counts, or judge one.",
        cli: "settle",
        route: "",
        schema: || {
            object(
                json!({
                    "code": text(""),
                    "choice": json!({"type": "string", "enum": ["replaces", "same", "both", "unsure", "right", "wrong", "forget", "restore"],
                        "description": "the first four are about two memories. forget and restore need said"}),
                    "other": text("the other code"),
                    "said": text("the person's exact words"),
                    "check": list(3, "with right: as in memory_save"),
                    "except": text("with both: the code that is the exception"),
                    "for": text("with right: who gets this rule"),
                }),
                &["code", "choice"],
            )
        },
    },
    Tool {
        name: "memory_get",
        description: "Read one memory in full, with its proof and history.",
        cli: "get",
        route: "",
        schema: || object(json!({"code": text("")}), &["code"]),
    },
];

pub fn find(name: &str) -> Option<&'static Tool> {
    TOOLS
        .iter()
        .find(|tool| tool.name == name || tool.cli == name)
}

/// Runs one tool. An agent reads the text, also of a refusal.
pub(crate) fn call(link: &Link, name: &str, args: Map<String, Value>) -> Result<String, Error> {
    match name {
        "memory_save" => save(link, args),
        "memory_settle" => settle(link, args),
        "memory_get" => get(link, args),
        _ => Err(Error::Input(format!("there is no tool {name}"))),
    }
}

/// What an agent often sends instead: one text for a list, and a check as `file: text`.
fn tidy(args: &mut Map<String, Value>) {
    args.retain(|_, value| !value.is_null());
    for key in ["asks", "instead_of", "proof", "because", "check", "files"] {
        if let Some(value) = args.get_mut(key)
            && matches!(value, Value::String(_) | Value::Object(_))
        {
            *value = json!([value.take()]);
        }
    }
    if let Some(Value::Array(checks)) = args.get_mut("check") {
        for check in checks {
            if let Value::String(text) = check {
                *check = json!(Check::parse(text));
            }
        }
    }
}

fn read<T: DeserializeOwned>(args: Map<String, Value>) -> Result<T, Error> {
    serde_json::from_value(Value::Object(args)).map_err(|error| {
        let text = error.to_string();
        // The list of every field that exists would be longer than the answer.
        let text = text.split(", expected one of").next().unwrap_or_default();
        Error::Input(format!("validation: {text}"))
    })
}

fn refused(refusal: Refusal) -> Error {
    Error::Input(refusal.to_string())
}

fn save(link: &Link, mut args: Map<String, Value>) -> Result<String, Error> {
    tidy(&mut args);
    for ours in ["held_commit", "outside", "from"] {
        args.remove(ours);
    }
    let mut save: Save = read::<Save>(args)?.checked().map_err(refused)?;
    let here = link.here;
    checks::must_hold(here.top.as_deref(), &save.check).map_err(refused)?;
    save.held_commit = held_commit(here, &save.check);
    if save.said.is_some() {
        send_words(link)?;
    }
    let saved: Saved = ask(link, MEMORIES, &json!(save))?;
    Ok(rows::saved(&saved))
}

fn settle(link: &Link, mut args: Map<String, Value>) -> Result<String, Error> {
    tidy(&mut args);
    args.remove("held_commit");
    let code = code(&mut args)?;
    let mut settle: Settle = read(args)?;
    for check in &mut settle.check {
        *check = check.clone().checked().map_err(refused)?;
    }
    checks::must_hold(link.here.top.as_deref(), &settle.check).map_err(refused)?;
    settle.held_commit = held_commit(link.here, &settle.check);
    if settle.said.is_some() {
        send_words(link)?;
    }
    let settled: Settled = ask(link, &format!("{MEMORIES}/{code}/settle"), &json!(settle))?;
    Ok(rows::settled(&settled))
}

fn get(link: &Link, mut args: Map<String, Value>) -> Result<String, Error> {
    let code = code(&mut args)?;
    let (reply, why) = link
        .client
        .get_from(&format!("{MEMORIES}/{code}"), Some(&link.here.at.header()));
    let memory: Memory = answer(reply, why)?;
    Ok(rows::memory(&memory))
}

/// Only letters and digits reach the address of the request.
fn code(args: &mut Map<String, Value>) -> Result<String, Error> {
    let code = args
        .remove("code")
        .and_then(|code| code.as_str().map(|code| code.trim().to_lowercase()));
    match code {
        Some(code) if cairn_core::v2::memory::is_reference(&code) => Ok(code),
        Some(code) => Err(refused(Refusal::not_found(&code))),
        None => Err(Error::Input("validation: missing field `code`".into())),
    }
}

/// The commit in which the checks hold, when the default branch is checked out and the files are as in it.
fn held_commit(here: &Here, checks: &[Check]) -> Option<String> {
    let commit = here.main_commit().filter(|_| !checks.is_empty())?;
    let top = here.top.as_deref()?;
    checks
        .iter()
        .all(|check| checks::committed(top, &check.path))
        .then_some(commit)
}

/// The messages of this session that still wait on this computer go out first. Else the server would say
/// that the person never wrote them.
fn send_words(link: &Link) -> Result<(), Error> {
    let At {
        session: Some(session),
        agent,
        ..
    } = &link.here.at
    else {
        return Ok(());
    };
    let Ok(spool) = Spool::open(link.config) else {
        return Ok(());
    };
    let agent = agent.as_deref().unwrap_or_default();
    let spool = spool.for_agent(agent);
    let end = Instant::now() + WAIT_FOR_WORDS;
    while spool.has_pending(session) {
        spool.drain_hook(agent, session);
        if !spool.has_pending(session) {
            break;
        }
        // The hook may be sending the same lines. Or nothing knows the server yet.
        spool.kick();
        if Instant::now() > end {
            return Err(Error::Input(
                "said_not_sent: A message of this session is still on its way. Send the same call again.".into(),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

pub(crate) fn ask<T: DeserializeOwned>(link: &Link, path: &str, body: &Value) -> Result<T, Error> {
    let (reply, why, _) = link
        .client
        .post_from(path, body, Some(&link.here.at.header()));
    answer(reply, why)
}

/// A refusal of Cairn becomes `code: what to do`, without the number of HTTP.
fn answer<T: DeserializeOwned>(
    reply: Result<Value, Error>,
    why: Option<String>,
) -> Result<T, Error> {
    let value = reply.map_err(|error| match (error, why) {
        (Error::Status { status, message }, Some(why)) if status != 401 => {
            Error::Input(format!("{why}: {message}"))
        }
        (error, _) => error,
    })?;
    serde_json::from_value(value).map_err(|error| {
        Error::Request(format!(
            "the server's answer doesn't fit this cairn: {error}. Run cairn update"
        ))
    })
}
