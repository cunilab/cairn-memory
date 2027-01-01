//! `cairn setup`: its options, the guided run and the checklist of agents.

use crate::read_token;
use cairn_client::{Client, Config, Error, setup, v2, warn_ignored_legacy_config};
use console::{Key, Term};
use std::io::{self, BufRead, IsTerminal};
use std::time::Duration;

const FLAGS: [&str; 8] = [
    "--url",
    "--token",
    "--agent",
    "--all",
    "--remove",
    "--gateway",
    "--keep-native-memory",
    "--yes",
];

const NO_TOKEN: &str = "no device token is saved; run `cairn setup --token <token>`";

#[derive(Debug, Default)]
pub struct Options {
    url: Option<String>,
    /// The old `cairn setup <server-url>` form: the token is typed or piped.
    ask_token: bool,
    token: Option<String>,
    agent: Option<String>,
    all: bool,
    remove: bool,
    gateway: bool,
    keep_native_memory: bool,
    yes: bool,
}

impl Options {
    /// Plain `cairn setup`, with or without `--yes`.
    fn guided(&self) -> bool {
        self.url.is_none() && self.token.is_none() && self.agent.is_none() && !self.all
    }

    /// `cairn setup <server-url> --agent <name> --remove` never saved the URL.
    fn ignores_url(&self) -> bool {
        self.remove && self.ask_token
    }

    /// Refused here, before anything is read or saved.
    pub fn need_terminal(&self, interactive: bool) -> Result<(), Error> {
        if (self.guided() || self.all) && !self.yes && !interactive {
            return Err(Error::Input(
                "the checklist needs a terminal; use --yes to set up every agent found, \
                 or --agent <name> for one"
                    .to_owned(),
            ));
        }
        Ok(())
    }
}

/// Flags in any order, and at most one positional word: an agent or, as before, the server URL.
pub fn parse(args: &[String]) -> Result<Options, Error> {
    let bad = |message: &str| Error::Input(format!("{message}; run `cairn setup --help`"));
    let mut options = Options::default();
    let (mut agent_flag, mut word) = (false, None);
    let mut given = Vec::new();
    let mut rest = args.iter().peekable();
    while let Some(arg) = rest.next() {
        if !arg.starts_with('-') {
            if word.replace(arg).is_some() {
                // A second bare word, such as a token, was always a usage error: exit code 2.
                eprintln!("cairn: unexpected argument; run `cairn setup --help`");
                std::process::exit(2);
            }
            continue;
        }
        // `--token=...` carries a secret: only the name of a flag is ever repeated.
        let name = arg.split('=').next().unwrap_or_default();
        if !FLAGS.contains(&arg.as_str()) {
            if name.len() < arg.len() && matches!(name, "--url" | "--token" | "--agent") {
                return Err(bad(&format!("write {name} <value>, without =")));
            }
            return Err(bad(&format!("unexpected option {name:?}")));
        }
        if given.contains(&arg) {
            return Err(bad(&format!("{name} given twice")));
        }
        given.push(arg);
        let mut value = || rest.next_if(|next| !next.starts_with('-')).cloned();
        let needed =
            |value: Option<String>| value.ok_or_else(|| bad(&format!("{name} needs a value")));
        match arg.as_str() {
            "--url" => options.url = Some(needed(value())?),
            "--token" => options.token = Some(needed(value())?),
            "--agent" => {
                agent_flag = true;
                options.agent = value();
            }
            "--all" => options.all = true,
            "--remove" => options.remove = true,
            "--gateway" => options.gateway = true,
            "--keep-native-memory" => options.keep_native_memory = true,
            _ => options.yes = true,
        }
    }
    if let Some(word) = word {
        if setup::AGENTS.contains(&word.as_str()) {
            if agent_flag {
                return Err(bad("give the agent once"));
            }
            options.agent = Some(word.clone());
        } else {
            if options.url.is_some() {
                return Err(bad("give the server URL once"));
            }
            options.ask_token = options.token.is_none();
            options.url = Some(word.clone());
        }
    }

    let agent = options.agent.as_deref();
    if agent_flag && !options.all && agent.is_none() {
        return Err(bad("--agent needs a name or --all"));
    }
    if options.all && !agent_flag {
        return Err(bad("--all goes with --agent: `cairn setup --agent --all`"));
    }
    if options.all && agent.is_some() {
        return Err(bad("give --agent a name or --all, not both"));
    }
    if agent.is_some_and(|agent| !setup::AGENTS.contains(&agent)) {
        return Err(bad(&format!(
            "agent must be one of {}",
            setup::AGENTS.join(", ")
        )));
    }
    let actions = [options.remove, options.gateway, options.keep_native_memory];
    if actions.into_iter().filter(|given| *given).count() > 1 {
        return Err(bad(
            "use only one of --remove, --gateway and --keep-native-memory",
        ));
    }
    if options.remove && agent.is_none() {
        return Err(bad("--remove needs --agent <name>"));
    }
    if options.gateway && agent != Some("hermes") {
        return Err(bad("--gateway applies only to Hermes Agent"));
    }
    if options.keep_native_memory && agent != Some("claude") {
        return Err(bad("--keep-native-memory applies only to Claude Code"));
    }
    if options.yes && !options.all && !options.guided() {
        return Err(bad("--yes applies only to the checklist"));
    }
    if let Some(url) = options.url.as_deref().filter(|_| !options.ignores_url()) {
        setup::check_url(url)?;
    }
    Ok(options)
}

pub fn run(args: &[String]) -> Result<(), Error> {
    let options = parse(args)?;
    if options.guided() {
        return guided(options.yes);
    }
    let given = options.url.is_some() || options.token.is_some();
    let connected = options.ask_token && !options.remove && is_connected(options.url.as_deref());
    let saves = given && !options.ignores_url() && !connected;
    // Removing needs no server, so it works without a saved one.
    if let Some(agent) = options
        .agent
        .as_deref()
        .filter(|_| options.remove && !saves)
    {
        println!("{}", setup::configure(agent, true)?);
        return Ok(());
    }
    warn_ignored_legacy_config();
    if saves {
        let token = match &options.token {
            Some(token) => Some(token.clone()),
            None if options.ask_token => Some(read_token()?),
            None => None,
        };
        save(options.url.as_deref(), token.as_deref())?;
        // Without a token an agent would guard Claude's own memory while Cairn cannot save either.
        let sets_up = options.all || (options.agent.is_some() && !options.remove);
        if sets_up && !setup::saved_server()?.1 {
            return Err(Error::Input(NO_TOKEN.to_owned()));
        }
    } else {
        if let (Some(_), false) = setup::saved_server()? {
            return Err(Error::Input(NO_TOKEN.to_owned()));
        }
        Config::load()?;
    }
    if !options.remove {
        warn_if_closed();
    }
    match options.agent.as_deref() {
        Some(agent) if options.remove => println!("{}", setup::configure(agent, true)?),
        Some(agent) => {
            // The old URL form installs as it always did. Otherwise an earlier choice about
            // Claude's own memory stays unless the flag is given.
            let done = if options.ask_token || options.keep_native_memory || options.gateway {
                setup::install(agent, options.keep_native_memory, options.gateway)?
            } else {
                setup::configure(agent, false)?
            };
            println!("{done}");
            advise(&[agent], options.gateway);
        }
        None if options.all => return checklist(options.yes, || Ok(())),
        None => {}
    }
    Ok(())
}

/// With 0.2.0 the line of the page Devices can be pasted again, to update. It asks for no second token then.
fn is_connected(url: Option<&str>) -> bool {
    let saved = Config::load()
        .ok()
        .filter(|config| v2::on() && url.is_some_and(|url| setup::same_url(url, config.url())));
    saved.is_some_and(|config| {
        Client::with_timeout(config, Duration::from_secs(10))
            .get("/cairn-memory/auth/me")
            .is_ok()
    })
}

fn advise(installed: &[&str], gateway: bool) {
    if !gateway && !installed.is_empty() {
        println!(
            "Set CAIRN_SESSION_ORIGIN=automation in dedicated worker launchers. Run cairn doctor in the launcher environment to check it."
        );
    }
    if installed.contains(&"codex") {
        println!("Review and trust the installed hooks with /hooks in Codex before they run.");
    }
}

fn warn_if_closed() {
    // Setup can still finish offline. Only an explicit account closure adds a message.
    if let Ok(config) = Config::load()
        && Client::with_timeout(config, Duration::from_secs(1))
            .get("/cairn-memory/auth/me")
            .is_err_and(|error| error.account_closed())
    {
        eprintln!("cairn: this account is closed");
    }
}

fn save(url: Option<&str>, token: Option<&str>) -> Result<(), Error> {
    let saved = setup::save_server(url, token)?;
    let (at, path) = (&saved.url, saved.path.display());
    match (url, token) {
        (Some(_), Some(_)) => println!("Cairn configured for {at} ({path})"),
        (None, _) => println!("Cairn device token saved for {at} ({path})"),
        (Some(_), None) => {
            println!("Cairn server URL saved: {at} ({path})");
            eprintln!(
                "cairn: warning: {}, run `cairn setup --token <token>`",
                if saved.has_token {
                    "the saved device token was kept; if this server needs another one"
                } else {
                    "no device token is saved, so Cairn cannot reach the server yet; to set it"
                }
            );
        }
    }
    Ok(())
}

fn read_line() -> Result<String, Error> {
    let mut line = String::new();
    io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|error| Error::Input(format!("cannot read from the terminal: {error}")))?;
    Ok(line.trim().to_owned())
}

/// Plain `cairn setup`: asks for what is not saved, then shows the list. Nothing is saved when
/// the list is cancelled.
fn guided(yes: bool) -> Result<(), Error> {
    warn_ignored_legacy_config();
    let (saved_url, has_token) = setup::saved_server()?;
    if !io::stdin().is_terminal() {
        let missing = match (&saved_url, has_token) {
            (None, _) => {
                Some("no server is saved; run `cairn setup --url <server-url> --token <token>`")
            }
            (Some(_), false) => Some(NO_TOKEN),
            (Some(_), true) => None,
        };
        if let Some(missing) = missing {
            return Err(Error::Input(format!("{missing} first")));
        }
    }
    let url = if saved_url.is_none() {
        eprint!("Server URL: ");
        let url = read_line()?;
        setup::check_url(&url)?;
        Some(url)
    } else {
        None
    };
    let token = if has_token { None } else { Some(read_token()?) };
    checklist(yes, || {
        if url.is_some() || token.is_some() {
            save(url.as_deref(), token.as_deref())?;
        }
        warn_if_closed();
        Ok(())
    })
}

/// One row of the checklist.
struct Row {
    agent: setup::Detected,
    ticked: bool,
}

impl Row {
    fn set_up(&self) -> bool {
        !self.agent.files.is_empty()
    }

    /// Only an agent found here, or already using Cairn, can be ticked.
    fn can_tick(&self) -> bool {
        self.agent.found || self.set_up()
    }

    fn state(&self) -> String {
        let cli = self.agent.cli;
        match (self.set_up(), self.agent.found) {
            (true, true) => "set up".to_owned(),
            (true, false) => format!("set up; no {cli} on PATH"),
            (false, true) => "found".to_owned(),
            (false, false) => format!("not found: no {cli} on PATH"),
        }
    }
}

/// Picks the agents, runs `save` once nothing can be cancelled any more, then applies the ticks.
/// With `yes` there is no list: every agent found is set up and none is removed.
fn checklist(yes: bool, save: impl FnOnce() -> Result<(), Error>) -> Result<(), Error> {
    let mut rows: Vec<Row> = setup::detect(&setup::home_dir()?)
        .into_iter()
        .map(|agent| Row {
            agent,
            ticked: false,
        })
        .collect();
    // A found agent starts ticked only while none uses Cairn: beside one that does, Enter must
    // not set a removed agent up again. `--yes` sets up every agent found.
    let tick_found = yes || !rows.iter().any(Row::set_up);
    for row in &mut rows {
        row.ticked = row.set_up() || tick_found && row.agent.found;
    }
    if !rows.iter().any(Row::can_tick) {
        save()?;
        let clis: Vec<&str> = rows.iter().map(|row| row.agent.cli).collect();
        println!(
            "No supported agent found on this device (looked for {} on PATH). \
             `cairn setup --agent <name>` sets one up anyway.",
            clis.join(", ")
        );
        return Ok(());
    }
    if !yes {
        let entered = choose(&mut rows)
            .map_err(|error| Error::Input(format!("cannot use the terminal: {error}")))?;
        if !entered {
            return Err(Error::Input("cancelled; no agent was changed".to_owned()));
        }
        confirm_removals(&rows)?;
    }
    save()?;
    apply(&rows)
}

fn screen(rows: &[Row], cursor: usize) -> Vec<String> {
    let mut lines = vec![
        "Choose the agents that should use Cairn.".to_owned(),
        "up/down move, space tick, enter apply, esc cancel".to_owned(),
    ];
    lines.extend(rows.iter().enumerate().map(|(index, row)| {
        let pointer = if index == cursor { '>' } else { ' ' };
        let tick = match (row.can_tick(), row.ticked) {
            (false, _) => '-',
            (true, true) => 'x',
            (true, false) => ' ',
        };
        let (name, state) = (setup::label(row.agent.agent), row.state());
        format!("{pointer} [{tick}] {name:<15}  {state}")
    }));
    lines
}

/// The list on the terminal: `true` on Enter, `false` on Esc or Ctrl-C.
fn choose(rows: &mut [Row]) -> io::Result<bool> {
    let term = Term::stderr();
    // Without this a terminal it cannot read would answer "unknown key" for ever.
    if !term.is_term() {
        return Err(io::Error::other(
            "no keys can be read here; use --yes or --agent <name>",
        ));
    }
    let mut cursor = rows.iter().position(Row::can_tick).unwrap_or(0);
    let mut drawn = 0;
    loop {
        term.clear_last_lines(drawn)?;
        // One terminal line for each, however narrow the window, so the next redraw finds them.
        let width = usize::from(term.size().1).saturating_sub(1);
        let lines = screen(rows, cursor);
        for line in &lines {
            term.write_line(&line.chars().take(width).collect::<String>())?;
        }
        drawn = lines.len();
        // The raw read hands Ctrl-C over as a key, and restores the terminal after each one.
        // The cursor stays visible: a Ctrl-C between two reads ends the program.
        let key = term.read_key_raw()?;
        // A key that arrived between two reads was echoed here, on the line under the list.
        term.clear_line()?;
        match key {
            Key::ArrowUp => cursor = (cursor + rows.len() - 1) % rows.len(),
            Key::ArrowDown => cursor = (cursor + 1) % rows.len(),
            Key::Char(' ') if rows[cursor].can_tick() => rows[cursor].ticked ^= true,
            Key::Enter => return Ok(true),
            Key::Escape | Key::CtrlC => return Ok(false),
            _ => {}
        }
    }
}

/// Shows what unticking takes away and asks first: only `y` or `yes` goes on.
fn confirm_removals(rows: &[Row]) -> Result<(), Error> {
    let removals: Vec<&Row> = rows
        .iter()
        .filter(|row| row.set_up() && !row.ticked)
        .collect();
    if removals.is_empty() {
        return Ok(());
    }
    eprintln!("\nCairn's hooks, MCP entry, permissions and instructions will be removed from:");
    for row in removals {
        eprintln!("  {}", setup::label(row.agent.agent));
        for file in &row.agent.files {
            eprintln!("    {}", file.display());
        }
    }
    eprint!("Remove them? [y/N] ");
    if matches!(read_line()?.to_ascii_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        Err(Error::Input(
            "removal not confirmed; no agent was changed".to_owned(),
        ))
    }
}

/// One result for each agent touched; one that fails does not stop the others.
fn apply(rows: &[Row]) -> Result<(), Error> {
    let (mut installed, mut failed, mut touched) = (Vec::new(), Vec::new(), false);
    for row in rows {
        let agent = row.agent.agent;
        let remove = match (row.ticked, row.set_up(), row.agent.found) {
            (true, _, true) => false,
            (false, true, _) => true,
            (true, true, false) => {
                println!("{agent}: left as is (no {} on PATH)", row.agent.cli);
                touched = true;
                continue;
            }
            _ => continue,
        };
        touched = true;
        match setup::configure(agent, remove) {
            Ok(done) => {
                println!("{done}");
                if !remove {
                    installed.push(agent);
                }
            }
            Err(error) => {
                eprintln!("cairn: {agent}: {error}");
                failed.push(agent);
            }
        }
    }
    if !touched {
        println!("Nothing to change.");
    }
    advise(&installed, false);
    if failed.is_empty() {
        return Ok(());
    }
    let agents = if failed.len() == 1 { "agent" } else { "agents" };
    Err(Error::Config(format!(
        "{} {agents} failed: {}",
        failed.len(),
        failed.join(", ")
    )))
}
