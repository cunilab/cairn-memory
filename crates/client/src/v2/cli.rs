//! The tools as commands, for agents without MCP and for scripts. What is typed in a terminal counts as an
//! agent, because agents type commands too.

use super::here::Here;
use super::tools::{self, Link};
use crate::{Client, Config, Error};
use serde_json::{Map, Value, json};
use std::io::Read;

/// The options of one command: with one value, with a value and more than once, and without a value.
struct Options {
    one: &'static [&'static str],
    many: &'static [&'static str],
    flags: &'static [&'static str],
}

const SAVE: Options = Options {
    one: &[
        "topic", "more", "said", "until", "replaces", "except", "about", "space", "project", "for",
    ],
    many: &["instead-of", "check", "proof", "asks", "because", "file"],
    flags: &["rule", "stop", "general"],
};
const SETTLE: Options = Options {
    one: &["said", "except", "for"],
    many: &["check"],
    flags: &[],
};
const SEARCH: Options = Options {
    one: &["topic", "about", "as-of", "limit"],
    many: &["projects"],
    flags: &["rules-only"],
};
const WORK: Options = Options {
    one: &["goal", "next", "code"],
    many: &["done-line", "open", "dead-end"],
    flags: &["share", "done", "all"],
};
const GET: Options = Options {
    one: &[],
    many: &[],
    flags: &["open"],
};

/// `cairn save`, `search`, `get`, `settle`, `work` and `why`, and nothing else.
pub fn is_command(name: &str) -> bool {
    name == "why" || tools::TOOLS.iter().any(|tool| tool.cli == name)
}

/// Runs a command and gives the text it prints.
pub fn run(name: &str, words: &[String]) -> Result<String, Error> {
    let mut args = arguments(name, words, || {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| Error::Input(error.to_string()))?;
        Ok(text)
    })?;
    let config = Config::load()?;
    let client = Client::new(config.clone());
    let cwd = std::env::current_dir()
        .map_err(|error| Error::Input(format!("no working folder: {error}")))?;
    let agent = std::env::var("CAIRN_AGENT")
        .ok()
        .filter(|name| !name.trim().is_empty());
    let session = std::env::var("CAIRN_SESSION").ok();
    let here = Here::find(&config, agent.as_deref(), session.as_deref(), &cwd);
    let link = Link {
        client: &client,
        config: &config,
        here: &here,
    };
    if name == "why" {
        return tools::why(&link, args["code"].as_str().unwrap_or_default());
    }
    let tool =
        tools::find(name).ok_or_else(|| Error::Input(format!("there is no command {name}")))?;
    if name == "work" && args.remove("all").is_some() {
        return tools::works(&link, true);
    }
    tools::call(&link, tool.name, args)
}

/// The same arguments as the tool has.
fn arguments(
    name: &str,
    words: &[String],
    stdin: impl FnOnce() -> Result<String, Error>,
) -> Result<Map<String, Value>, Error> {
    let options = match name {
        "save" => &SAVE,
        "settle" => &SETTLE,
        "search" => &SEARCH,
        "work" => &WORK,
        _ => &GET,
    };
    let (mut args, rest) = parse(options, words)?;
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    match (name, &rest[..]) {
        ("save", ["-"]) if args.is_empty() => {
            return match serde_json::from_str(&stdin()?) {
                Ok(Value::Object(record)) => Ok(record),
                Ok(_) => Err(Error::Input("expected one JSON object".into())),
                Err(error) => Err(Error::Input(format!("this isn't JSON: {error}"))),
            };
        }
        ("save", [answer]) => {
            args.insert("answer".into(), json!(answer));
            if let Some(files) = args.remove("file") {
                args.insert("files".into(), files);
            }
        }
        ("save", []) => {
            return Err(Error::Input(
                "say what to save: cairn save \"…\" --topic Uploads".into(),
            ));
        }
        ("save", _) => {
            return Err(Error::Input(
                "put the answer in quotes, so that it is one word for the shell".into(),
            ));
        }
        ("search", words) => {
            if !words.is_empty() {
                args.insert("query".into(), json!(words.join(" ")));
            }
            if let Some(limit) = args.get_mut("limit") {
                let number = limit.as_str().and_then(|text| text.parse::<u32>().ok());
                *limit = json!(number.ok_or_else(|| Error::Input("--limit is a number".into()))?);
            }
        }
        ("work", code) if code.len() < 2 => {
            if let [code] = code {
                args.insert("code".into(), json!(code));
            }
            if args.remove("share").is_some() {
                args.insert("shared".into(), json!(true));
            }
            if args.remove("done").is_some() {
                args.insert("state".into(), json!("done"));
            }
            if let Some(lines) = args.remove("done_line") {
                args.insert("done".into(), lines);
            }
        }
        ("work", _) => {
            return Err(Error::Input(
                "cairn work [code] --next \"…\" --dead-end \"…\" --done".into(),
            ));
        }
        ("settle", [code, choice, other @ ..]) if other.len() < 2 => {
            args.insert("code".into(), json!(code));
            args.insert("choice".into(), json!(choice));
            if let [other] = other {
                args.insert("other".into(), json!(other));
            }
        }
        ("settle", _) => {
            return Err(Error::Input(
                "cairn settle <code> <choice> [other code]".into(),
            ));
        }
        (_, [code]) => {
            args.insert("code".into(), json!(code));
        }
        _ => return Err(Error::Input(format!("cairn {name} <code>"))),
    }
    Ok(args)
}

/// Splits the options from the other words. `--` ends the options. A value is never repeated in an error,
/// because it could be a secret that was typed at the wrong place.
fn parse(options: &Options, words: &[String]) -> Result<(Map<String, Value>, Vec<String>), Error> {
    let (mut args, mut rest) = (Map::new(), Vec::new());
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let Some(option) = word.strip_prefix("--") else {
            rest.push(word.clone());
            continue;
        };
        if option.is_empty() {
            rest.extend(words.cloned());
            break;
        }
        let (name, given) = match option.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (option, None),
        };
        let key = name.replace('-', "_");
        if options.flags.contains(&name) && given.is_none() {
            args.insert(key, json!(true));
            continue;
        }
        let many = options.many.contains(&name);
        if !many && !options.one.contains(&name) {
            return Err(Error::Input(format!("there is no option --{name} here")));
        }
        let value = given
            .or_else(|| words.next().cloned())
            .ok_or_else(|| Error::Input(format!("--{name} needs a value")))?;
        if many {
            let list = args.entry(key).or_insert_with(|| json!([]));
            list.as_array_mut().expect("a list").push(json!(value));
        } else if args.insert(key, json!(value)).is_some() {
            return Err(Error::Input(format!("--{name} is there twice")));
        }
    }
    Ok((args, rest))
}

#[cfg(test)]
mod tests;
