//! The five tools of 0.2.0, for MCP, for Hermes and as commands. An agent gets text, not JSON.

use super::checks;
use super::files::Shelf;
use super::here::Here;
use crate::hook::spool::Spool;
use crate::tools::Tool;
use crate::{Client, Config, Error};
use cairn_core::v2::checked::{CheckResult, Checks};
use cairn_core::v2::explain::{self, Explained};
use cairn_core::v2::recall::{self, Done, Item, Left, Moment, Search, Tested, Told};
use cairn_core::v2::reply::{Memory, Saved, Settle, Settled};
use cairn_core::v2::work::{self, Update, Work};
use cairn_core::v2::{At, Check, Refusal, Save, rows};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

const MEMORIES: &str = "/cairn-memory/v2/memories";
const WORK: &str = "/cairn-memory/v2/work";
const RECALLED: &str = "/cairn-memory/v2/recall/done";
/// For the checks of one search. Nobody waits for a command here, so it is more than a hook has.
const CHECKS: Duration = Duration::from_secs(1);
/// A person's words are on their way while an agent quotes them. This long a save waits for them.
const WAIT_FOR_WORDS: Duration = Duration::from_secs(5);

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

pub const TOOLS: [Tool; 5] = [
    Tool {
        name: "memory_save",
        description: "Save one thing a new agent would get wrong: when it applies, what to do, why. Not what the code already says, and not what was done. Unasked, add files the work rests on that git lacks. Send it with your next tool call.",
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
                    "files": list(20, "paths on this computer"),
                    "space": json!({"type": "string", "enum": ["project", "me", "team", "chat"]}),
                    "project": text("another project of the person"),
                }),
                &["answer", "topic"],
            )
        },
    },
    Tool {
        name: "memory_search",
        description: "Search before work that is new to you, before a decision, and after an error. Name a file, a command or the error itself.",
        cli: "search",
        route: "",
        schema: || {
            object(
                json!({
                    "query": text("what you need to know, in a few words"),
                    "topic": text("only this topic"),
                    "about": text("only this library or tool"),
                    "rules_only": flag("all rules, also those for others"),
                    "as_of": text("what counted on that day, 2026-11-30"),
                    "projects": list(5, "other projects of the person by ID or name, or all"),
                    "limit": json!({"type": "integer", "minimum": 1, "maximum": 20}),
                }),
                &[],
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
        schema: || {
            object(
                json!({"code": text(""), "open": flag("bring its files to this computer")}),
                &["code"],
            )
        },
    },
    Tool {
        name: "work_update",
        description: "Keep the open work of this session up to date, so that the next agent can go on: when you begin something bigger, finish a part, or stop.",
        cli: "work",
        route: "",
        schema: || {
            object(
                json!({
                    "goal": text("what this is about, in one line. Another goal begins new work"),
                    "next": text("the next step"),
                    "done": list(10, "parts that are finished now"),
                    "open": list(10, "questions that are open"),
                    "dead_end": list(10, "what didn't work, and why"),
                    "state": json!({"type": "string", "enum": ["active", "done"]}),
                    "shared": flag("everyone in the project may take it over. Only when the person wants that"),
                    "code": text("other work than this session's"),
                }),
                &[],
            )
        },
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
        "memory_search" => search(link, args),
        "memory_settle" => settle(link, args),
        "memory_get" => get(link, args),
        "work_update" => work(link, args),
        _ => Err(Error::Input(format!("there is no tool {name}"))),
    }
}

/// What an agent often sends instead: one text for a list, and a check as `file: text`.
fn tidy(args: &mut Map<String, Value>) {
    args.retain(|_, value| !value.is_null());
    for key in [
        "asks",
        "instead_of",
        "proof",
        "because",
        "check",
        "files",
        "projects",
        "done",
        "open",
        "dead_end",
    ] {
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
    let paths: Vec<String> = match args.remove("files") {
        Some(paths) => serde_json::from_value(paths)
            .map_err(|_| Error::Input("validation: `files` is a list of paths.".into()))?,
        None => Vec::new(),
    };
    let mut save: Save = read::<Save>(args)?.checked().map_err(refused)?;
    let here = link.here;
    checks::must_hold(here.top.as_deref(), &save.check).map_err(refused)?;
    save.held_commit = held_commit(here, &save.check);
    // A line of a real file is more certain than any page.
    let (agent, session) = (here.at.agent.as_deref(), here.at.session.as_deref());
    save.outside = save.check.is_empty()
        && super::outside::wrote(
            link.config,
            agent,
            session,
            &save.answer,
            save.said.as_deref(),
        );
    if save.said.is_some() {
        send_words(link)?;
    }
    if let Some(old) = &save.replaces {
        note_broken(link, old);
    }
    if paths.is_empty() {
        let saved: Saved = ask(link, MEMORIES, &json!(save))?;
        return Ok(rows::saved(&saved));
    }
    // The name of a file in a message makes it the project's, so the server has to know the message.
    send_words(link)?;
    let shelf = Shelf::open(link.config).map_err(|error| Error::Input(error.to_string()))?;
    let taken = shelf.take(here, &paths)?;
    save.files = taken.iter().map(|one| one.file.clone()).collect();
    let saved: Saved = ask(link, MEMORIES, &json!(save))?;
    shelf.keep(taken, &saved.code, &saved.files)?;
    Ok(rows::saved(&saved))
}

fn search(link: &Link, mut args: Map<String, Value>) -> Result<String, Error> {
    tidy(&mut args);
    args.remove("since");
    let mut search: Search = read(args)?;
    search.since = shortened(link);
    let told: Told = ask(link, &format!("{MEMORIES}/search"), &json!(search))?;
    let mut tester = checks::Tester::new(CHECKS);
    let filled = recall::fill(Moment::Search, &told, None, |item| {
        tester.test(link.config, link.here, item)
    });
    tester.job.start(link.config, link.here);
    let text = filled.parts.concat();
    let done = Done {
        receipt: told.receipt,
        moment: Some(Moment::Search),
        query: search.query,
        shown: filled.shown,
        left_out: filled.left_out,
        ..Done::default()
    };
    // The agent has its answer, whatever becomes of the report.
    let _ = ask::<Value>(link, RECALLED, &json!(done));
    Ok(text)
}

/// When the agent's text was shortened the last time. `None` when no hook would know.
fn shortened(link: &Link) -> Option<i64> {
    let at = &link.here.at;
    let state = crate::hook::state::of(link.config, at.agent.as_deref()?, at.session.as_deref()?)?;
    Some(state.v2.since.unwrap_or_default())
}

/// `cairn why`: what happened to one memory in the last 7 days.
pub(crate) fn why(link: &Link, code: &str) -> Result<String, Error> {
    let mut args = Map::from_iter([("code".to_owned(), json!(code))]);
    let code = self::code(&mut args)?;
    let path = format!("/cairn-memory/v2/why/{code}");
    let (reply, why) = link.client.get_from(&path, Some(&link.here.at.header()));
    let mut about: Explained = answer(reply, why)?;
    let item = Item {
        code: about.code.clone(),
        checks: about.checks.clone(),
        ..Item::default()
    };
    let tested = checks::Tester::new(CHECKS).test(link.config, link.here, &item);
    if matches!(tested, Tested::Broken { .. }) {
        about.now.insert(0, Left::CheckBroken);
    }
    Ok(explain::text(&about))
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
    let open = args.remove("open") == Some(json!(true));
    let (reply, why) = link
        .client
        .get_from(&format!("{MEMORIES}/{code}"), Some(&link.here.at.header()));
    let mut memory: Memory = answer(reply, why)?;
    if !open {
        return Ok(rows::memory(&memory));
    }
    if memory.files.is_empty() {
        return Err(Error::Input(format!(
            "not_found: {} has no files.",
            memory.code
        )));
    }
    let shelf = Shelf::open(link.config).map_err(|error| Error::Input(error.to_string()))?;
    let problems = shelf.bring(link, &mut memory);
    let mut text = rows::memory(&memory);
    for problem in problems {
        text.push_str(&format!("Not opened: {problem}\n"));
    }
    Ok(text)
}

fn work(link: &Link, mut args: Map<String, Value>) -> Result<String, Error> {
    tidy(&mut args);
    if args.is_empty() {
        return works(link, false);
    }
    let update: Update = read(args)?;
    let work: Work = ask(link, WORK, &json!(update.checked().map_err(refused)?))?;
    Ok(work::text(&work))
}

/// `cairn work`: what is open, or everything there ever was.
pub(crate) fn works(link: &Link, all: bool) -> Result<String, Error> {
    let path = format!("{WORK}{}", if all { "?all=true" } else { "" });
    let (reply, why) = link.client.get_from(&path, Some(&link.here.at.header()));
    let works: Vec<Work> = answer(reply, why)?;
    if works.is_empty() {
        return Ok("No open work.\n".to_owned());
    }
    Ok(works.iter().map(work::text).collect())
}

/// The file of the old answer may have changed here. An agent may carry a rule on only then, so the server
/// has to know it first.
fn note_broken(link: &Link, old: &str) {
    let (reply, why) = link
        .client
        .get_from(&format!("{MEMORIES}/{old}"), Some(&link.here.at.header()));
    let Ok(memory) = answer::<Memory>(reply, why) else {
        return;
    };
    let top = link.here.top.as_deref();
    let results = memory.checks.iter().filter_map(|check| {
        let holds = match checks::look(top, &check.path, check.has.as_deref()) {
            checks::Found::Holds => true,
            checks::Found::Broken => false,
            checks::Found::Unknown => return None,
        };
        Some(CheckResult {
            code: memory.code.clone(),
            n: check.n,
            holds,
            everyone: false,
            held: None,
        })
    });
    let report = Checks {
        results: results.collect(),
        ..Checks::default()
    };
    if !report.results.is_empty() {
        let _ = ask::<Value>(link, "/cairn-memory/v2/checks", &json!(report));
    }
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
    let mut first = true;
    while spool.has_pending(session) {
        spool.drain_session(agent, session, std::mem::take(&mut first));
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
