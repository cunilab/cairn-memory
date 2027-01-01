//! The computer that runs the server is the first one that uses it: its agents get connected, and one memory is
//! saved and found.

use super::{body, system};
use crate::update::agent;
use crate::{Client, Config, Error, setup};
use serde_json::{Value, json};
use std::io::IsTerminal;
use std::time::{Duration, Instant};

const ANSWER: Duration = Duration::from_secs(20);
/// As long as the link works.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// A server that starts, and a certificate: both are there within seconds when nothing is wrong.
pub fn patience() -> Duration {
    let given = std::env::var("CAIRN_TEST_PATIENCE").ok();
    let given = given.filter(|_| cfg!(debug_assertions));
    Duration::from_secs(given.and_then(|it| it.parse().ok()).unwrap_or(120))
}

fn answer(
    reply: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<(u16, Value), Error> {
    let mut reply = reply.map_err(|error| Error::Request(error.to_string()))?;
    let status = reply.status().as_u16();
    Ok((status, reply.body_mut().read_json().unwrap_or_default()))
}

fn post(server: &str, path: &str, body: &Value) -> Result<(u16, Value), Error> {
    let url = format!("{server}/cairn-memory/v2/{path}");
    answer(agent(server, ANSWER).post(&url).send_json(body))
}

pub fn answers(server: &str) -> bool {
    let url = format!("{server}/cairn-memory/health");
    answer(agent(server, Duration::from_secs(5)).get(&url).call())
        .is_ok_and(|(status, _)| status == 200)
}

/// Until the server answers under this address.
pub fn wait_for(server: &str) -> Result<(), Error> {
    let begun = Instant::now();
    loop {
        let url = format!("{server}/cairn-memory/health");
        let why = match answer(agent(server, ANSWER).get(&url).call()) {
            Ok((200, _)) => return Ok(()),
            Ok((status, _)) => Error::Request(format!("the address answers with {status}")),
            Err(error) => Error::Request(format!("the server doesn't answer: {error}")),
        };
        if begun.elapsed() > patience() {
            return Err(why);
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Until the app shows something under this address.
pub fn wait_for_page(url: &str) -> Result<(), Error> {
    let begun = Instant::now();
    loop {
        let why = match agent(url, ANSWER).get(url).call() {
            Ok(reply) if reply.status().as_u16() < 500 => return Ok(()),
            Ok(reply) => Error::Request(format!("the app answers with {}", reply.status())),
            Err(error) => Error::Request(format!("the app doesn't answer: {error}")),
        };
        if begun.elapsed() > patience() {
            return Err(why);
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// True when somebody used the link. Without a terminal nobody sees it before this ends, so it doesn't wait.
pub fn wait_for_account(server: &str, secret: &str, page: &str) -> Result<bool, Error> {
    if !std::io::stdout().is_terminal() {
        return Ok(false);
    }
    system::open(page);
    let begun = Instant::now();
    while begun.elapsed() < DAY {
        match post(server, "start/page", &body(secret)) {
            Ok((200, page)) if page["used"] == true => return Ok(true),
            // A backup took the place of the link.
            Ok((404, _)) => return Ok(true),
            _ => std::thread::sleep(Duration::from_secs(1)),
        }
    }
    Ok(false)
}

fn name() -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|name| std::env::var(name).ok())
        .filter(|name| !name.is_empty())
        .or_else(|| system::output("hostname", &[]))
        .unwrap_or_else(|| "server".to_owned())
}

/// Connects this computer, or with `known` only tries one that is connected already, unless it uses another server, and says if a memory was saved and found on it.
/// `key` asks the server for a key with a name.
pub fn connect(
    url: &str,
    local: &str,
    secret: Option<&str>,
    known: bool,
    key: &dyn Fn(&str) -> Result<Option<String>, Error>,
) -> Result<bool, Error> {
    let (saved, _) = setup::saved_server()?;
    let same = |saved: &str| {
        [url, local].contains(&saved) || saved.replace("//localhost:", "//127.0.0.1:") == local
    };
    if let Some(saved) = saved.filter(|saved| !same(saved)) {
        println!("This computer uses Cairn at {saved}, and that stays so");
        return Ok(false);
    }
    let knows_us = Config::load().is_ok_and(|config| {
        Client::with_timeout(config, ANSWER)
            .get("/cairn-memory/auth/me")
            .is_ok()
    });
    let (mut connected, mut problem) = (Vec::new(), None);
    if knows_us {
        for line in setup::refresh(&std::env::current_exe().unwrap_or_default()) {
            if line.contains("warning") {
                eprintln!("{line}");
            }
        }
    } else if known {
        return Ok(false);
    } else {
        let Some(key) = key(&name())? else {
            return Ok(false);
        };
        setup::save_server(Some(url), Some(&key))?;
        for found in setup::detect(&setup::home_dir()?)
            .iter()
            .filter(|it| it.found)
        {
            let name = setup::label(found.agent);
            match setup::configure(found.agent, false) {
                Ok(_) => connected.push(name.to_owned()),
                Err(error) => {
                    eprintln!("{name} isn't connected: {error}");
                    problem = Some(format!("{name} isn't connected"));
                }
            }
        }
        match connected.as_slice() {
            [] => println!("No agent found here. Once one is installed: cairn setup"),
            names => println!("Connected: {}", names.join(", ")),
        }
    }
    let tried = Config::load()
        .map(|config| Client::with_timeout(config, ANSWER))
        .and_then(|client| {
            let at = cairn_core::v2::At::default().header();
            client
                .post_from("/cairn-memory/v2/try", &json!({}), Some(&at))
                .0
        });
    let works = tried.as_ref().is_ok_and(|tried| tried["works"] == true);
    if works {
        println!("Works: saved a memory, found it again");
    } else {
        problem = Some(match &tried {
            Ok(_) => "the memory was saved and not found again".to_owned(),
            Err(error) => error.to_string(),
        });
    }
    if let Some(secret) = secret {
        let told = json!({"connected": connected, "works": works, "problem": problem});
        let mut body = body(secret);
        body["told"] = told;
        // Only the page shows less then.
        let _ = post(local, "start/told", &body);
    }
    match problem {
        Some(problem) if !works => Err(Error::Request(problem)),
        _ => Ok(works),
    }
}
