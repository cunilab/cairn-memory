//! `cairn`: the agent CLI. REST calls authenticate with the device token in the selected
//! config file. Humans manage the server through the web console.

use cairn_client::tools::{self, Tool};
use cairn_client::{
    Client, Config, Error, claude_memory, doctor, fixes, hook, mcp, project, update, v2,
};
use serde_json::{Map, Value, json};
use std::env;
use std::io::{self, BufRead, IsTerminal};
use std::path::PathBuf;
use std::process;

#[path = "cairn/help.rs"]
mod help;
#[path = "cairn/setup_cli.rs"]
mod setup_cli;

const USAGE: &str = "Usage:
  cairn setup                   (guided: asks for the server and token, then lists the agents)
  cairn setup --agent <name>|--all [--yes]   (claude|codex|opencode|grok|antigravity|hermes)
  cairn setup [--url <server-url>] [--token <token>] [--agent ...]
  cairn setup <server-url> [--agent <name>] [--remove|--keep-native-memory|--gateway]
  cairn setup <agent> [--remove|--gateway]
  cairn init [name] [--yes] [--about <text>]  (create or join; write .cairn/project.json; --yes re-registers an id the server lost; --about sets the one-line project description)
  cairn import claude-memory [--yes]
  cairn fixes [apply [fx_id]]  (list or apply this device's fixes)
  cairn doctor                  (check config, server, device, project, agents)
  cairn mcp
  cairn outbox drain            (retry retained hook events)
  cairn update [--check]        (install the latest release; --check only reports)
  cairn --version
  cairn search <query> [--kind <kind>] [--limit <n>]
  cairn get <id>... [--detail]
  cairn save [JSON-record|-]    (SaveInput JSON; stdin when absent or -)
  cairn feedback <id> helpful|wrong
  cairn forget <id>
Run `cairn help <command>`, or add --help to a command or to one of its options, for details
and examples. Create the device token in the web console; it is an agent credential. Account and
device management stay in the web console.";

fn print_usage() {
    println!("{USAGE}");
}

fn usage() -> ! {
    print_usage();
    process::exit(2);
}

/// Help and argument errors are handled before config, stdin, requests or update checks.
/// `Some` is the help page asked for.
fn check_arguments(args: &[String]) -> Result<Option<String>, Error> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let asked = match words.as_slice() {
        ["help" | "--help" | "-h"] => Some(USAGE.to_owned()),
        ["help", name] if v2::on() && v2::help(name).is_some() => v2::help(name),
        [name, rest @ ..]
            if v2::on()
                && v2::help(name).is_some()
                && rest.iter().any(|it| matches!(*it, "--help" | "-h")) =>
        {
            v2::help(name)
        }
        ["help", rest @ ..] => help::page(rest),
        _ if words.iter().any(|word| matches!(*word, "--help" | "-h")) => help::page(&words),
        _ => None,
    };
    if asked.is_some() {
        return Ok(asked);
    }
    match words.first() {
        // `hook` parses its own options (they come from the host config); so does `search`.
        Some(&("hook" | "search")) => return Ok(None),
        Some(name) if v2::on() && v2::cli::is_command(name) => return Ok(None),
        Some(name) if v2::on() && v2::help(name).is_some() => return Ok(None),
        Some(&"setup") => {
            let interactive = io::stdin().is_terminal() && io::stderr().is_terminal();
            setup_cli::parse(&args[1..])?.need_terminal(interactive)?;
            return Ok(None);
        }
        _ => {}
    }
    for (index, value) in args.iter().enumerate() {
        let allowed = (index == 0 && value == "--version")
            || (index == 1
                && args[0] == "update"
                && matches!(value.as_str(), "--check" | "--refresh"))
            || (args[0] == "init" && value == "--yes")
            || (args[0] == "init" && value == "--about")
            || (args[0] == "get" && index + 1 == args.len() && value == "--detail")
            || (index == 2 && args[0] == "import" && value == "--yes")
            || (index == 2 && args[0] == "outbox" && args[1] == "drain" && value == "--scheduled");
        if value.starts_with('-') && value != "-" && !allowed {
            // `--token=...` typed at another command: the value is never repeated.
            let name = value.split('=').next().unwrap_or_default();
            return Err(Error::Input(format!(
                "unexpected option {name:?}; run `cairn --help`"
            )));
        }
    }
    Ok(None)
}

/// Claude Code before 2.1.139 and Grok Build drop the `args` of Claude's exec-form hooks and
/// start this program bare. Usage exits 2, which both read as "block this". Only Windows gets
/// that form, so every piped bare start there is quiet, whatever the host calls its variables.
fn started_bare_by_a_hook(args: &[String], stdin_is_terminal: bool, windows: bool) -> bool {
    windows && args.is_empty() && !stdin_is_terminal
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if started_bare_by_a_hook(&args, io::stdin().is_terminal(), cfg!(windows)) {
        return;
    }
    match check_arguments(&args) {
        Ok(Some(page)) => {
            println!("{page}");
            return;
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("cairn: {error}");
            process::exit(1);
        }
    }
    let pre_tool_use = args.first().is_some_and(|arg| arg == "hook")
        && args.get(1).is_some_and(|arg| arg == "PreToolUse");
    if !pre_tool_use && args.first().is_none_or(|arg| arg != "import") {
        update::remove_old_exe();
    }
    if matches!(args.first().map(String::as_str), Some("init" | "doctor")) {
        let _ = fixes::apply_automatically();
    }
    let result = match args.first().map(String::as_str) {
        Some("fixes") => match &args[1..] {
            [] => fixes::list(),
            [apply] if apply == "apply" => fixes::apply(None),
            [apply, id] if apply == "apply" => fixes::apply(Some(id)),
            _ => usage(),
        },
        Some("setup") => setup_cli::run(&args[1..]),
        Some("up") if v2::on() => v2::up::run(&args[1..]),
        Some("uninstall") if v2::on() => v2::uninstall::run(&args[1..]),
        Some("init") => init(&args[1..]),
        Some("import") => match &args[1..] {
            [source] if source == "claude-memory" => claude_memory::import(false),
            [source, flag] if source == "claude-memory" && flag == "--yes" => {
                claude_memory::import(true)
            }
            _ => usage(),
        },
        Some("mcp") if args.len() == 1 => Config::load().and_then(mcp::run_stdio),
        Some("doctor") if args.len() == 1 => doctor_command(),
        Some("outbox") => match args[1..]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["drain"] => hook::drain_outbox(false),
            ["drain", "--scheduled"] => hook::drain_outbox(true),
            _ => usage(),
        },
        Some("checks") if args.len() == 3 && args[1] == "run" && cairn_client::v2::on() => {
            cairn_client::v2::background::run(std::path::Path::new(&args[2]))
        }
        Some("hook") => match hook::run(&args[1..]) {
            Ok(code) => process::exit(code),
            Err(error) => Err(error),
        },
        Some("version" | "--version") if args.len() == 1 => {
            println!("cairn {}", update::VERSION);
            Ok(())
        }
        Some("update") => match &args[1..] {
            [] => update::update(false).map(|_| ()),
            [flag] if flag == "--check" => update::update(true).map(|_| ()),
            [flag] if flag == "--refresh" => update::refresh(),
            _ => usage(),
        },
        Some(name) if v2::on() && v2::cli::is_command(name) => {
            v2::cli::run(name, &args[1..]).map(|text| print!("{text}"))
        }
        Some(name) => match tools::find(name).filter(|tool| tool.cli == name) {
            Some(tool) => run(tool, &args[1..]),
            None => usage(),
        },
        None => usage(),
    };
    let failed = result.is_err();
    if let Err(error) = result {
        eprintln!("cairn: {error}");
    }
    // Keep protocol, diagnostic and import commands free of background update requests.
    if !matches!(
        args.first().map(String::as_str),
        Some(
            "mcp"
                | "update"
                | "version"
                | "--version"
                | "doctor"
                | "hook"
                | "import"
                | "outbox"
                | "checks"
                | "up"
                | "uninstall"
        )
    ) {
        update::notify();
    }
    if failed {
        process::exit(1);
    }
}

/// Creates (or finds) the caller's project for this folder and writes
/// `.cairn/project.json`. Inside git the root is the checkout; otherwise it is the working
/// folder and the repository is `local:<folder name>`. Without a remote or project file,
/// creates a new project. This never stages or commits.
fn init(args: &[String]) -> Result<(), Error> {
    let mut args: Vec<String> = args.to_vec();
    let about = match args.iter().position(|arg| arg == "--about") {
        Some(index) => {
            let text = args.get(index + 1).cloned();
            let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
                return Err(Error::Input("--about needs a text".to_owned()));
            };
            args.drain(index..=index + 1);
            Some(text)
        }
        None => None,
    };
    let yes = args.iter().any(|arg| arg == "--yes");
    let args: Vec<String> = args.into_iter().filter(|arg| arg != "--yes").collect();
    let name = match args.as_slice() {
        [] => None,
        [name] => Some(name.trim()),
        _ => usage(),
    };
    if name.is_some_and(str::is_empty) {
        return Err(Error::Input("project name must not be empty".to_owned()));
    }
    let cwd = env::current_dir()
        .map_err(|error| Error::Input(format!("cannot read the current directory: {error}")))?;
    let git_top = project::toplevel(&cwd);
    let top = git_top.clone().unwrap_or(cwd);
    let repository = project::repository_name(&top);
    let existing = project::read_at(&top)?;
    if let (Some(requested), Some(recorded)) = (
        name,
        existing.as_ref().and_then(|file| file.name.as_deref()),
    ) && requested != recorded
    {
        return Err(Error::Input(format!(
            "project file names {recorded:?}; rename it in the web console"
        )));
    }
    let client = Client::new(Config::load()?);
    let mut body = json!({ "repository": repository, "confirm_register": yes });
    if let Some(file) = &existing {
        body["project_id"] = json!(file.project_id);
    }
    if let Some(name) = name.or_else(|| existing.as_ref().and_then(|file| file.name.as_deref())) {
        body["name"] = json!(name);
    }
    if let Some(text) = &about {
        body["about"] = json!(text);
    }
    let created = client.post("/cairn-memory/projects/init", &body)?;
    let project_id = created["project_id"]
        .as_str()
        .ok_or_else(|| Error::Input("the server sent no project id".to_owned()))?;
    let name = created["name"]
        .as_str()
        .ok_or_else(|| Error::Input("the server sent no project name".to_owned()))?;
    let written = project::write(&top, project_id, &repository, name)?;
    if existing
        .as_ref()
        .and_then(|file| file.name.as_deref())
        .is_some_and(|old| old != name)
    {
        println!(
            "Project renamed to {name:?} in the web; updated .cairn/project.json — commit it."
        );
    }
    if created["created"] == true && existing.is_some() {
        println!(
            "Warning: the server did not know project {project_id} (a wiped or new server). Registered it again with the same id and repository {repository}; you are now its owner. Tell your team if you did not expect this."
        );
    } else if !written {
        println!("already initialized, you are a member");
    }
    let path = top.join(".cairn/project.json");
    println!(
        "Cairn project {project_id} ({repository}) {}: {}",
        if written { "written" } else { "already set" },
        path.display()
    );
    if git_top.is_some() && !project::project_file_tracked(&top) {
        println!(
            "Commit .cairn/project.json so clones and worktrees attach: git add .cairn/project.json && git commit"
        );
    } else if git_top.is_none() {
        println!(
            "Keep .cairn/project.json with this folder; copies of the folder attach to the same project."
        );
    }
    Ok(())
}

/// How the token is read: piped, typed without echo, or typed with echo.
#[derive(Debug, PartialEq)]
enum TokenInput {
    Piped,
    Hidden,
    Visible,
}

/// `hide` runs only for a terminal, and a terminal that cannot hide input falls back to visible.
fn token_input(interactive: bool, hide: impl FnOnce() -> bool) -> TokenInput {
    match (interactive, interactive && hide()) {
        (false, _) => TokenInput::Piped,
        (true, true) => TokenInput::Hidden,
        (true, false) => TokenInput::Visible,
    }
}

/// The token never appears in argv or shell history: one line from stdin, typed without
/// echo on a unix terminal. Elsewhere (or without `stty`) it is typed visibly, with a warning.
fn read_token() -> Result<String, Error> {
    let stdin = io::stdin();
    let mut shown = None;
    let mode = token_input(stdin.is_terminal(), || {
        shown = hide_input();
        shown.is_some()
    });
    match mode {
        TokenInput::Piped => {}
        TokenInput::Hidden => eprint!("Device token (input hidden): "),
        TokenInput::Visible => {
            eprintln!(
                "cairn: warning: token input is visible on this terminal; piping it on stdin is recommended"
            );
            eprint!("Device token: ");
        }
    }
    let failed = |error: io::Error| Error::Input(format!("cannot read the device token: {error}"));
    if let Some(shown) = shown {
        let typed = read_hidden(stdin.lock());
        stty(&[&shown]);
        eprintln!();
        return typed.map_err(failed)?.ok_or_else(|| {
            Error::Input("cancelled at the token prompt; nothing was saved".to_owned())
        });
    }
    let mut line = String::new();
    stdin.lock().read_line(&mut line).map_err(failed)?;
    Ok(line)
}

/// One line typed with echo off, or `None` when it was cancelled: Ctrl-C, end of input, or any
/// other control character, which would otherwise be saved as part of the token.
fn read_hidden(input: impl BufRead) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    // Byte by byte: Ctrl-C ends the terminal's line without a newline to wait for.
    for byte in input.bytes() {
        match byte? {
            b'\n' => {
                let token = String::from_utf8(line).ok();
                return Ok(token
                    .map(|token| token.trim().to_owned())
                    .filter(|token| !token.chars().any(char::is_control)));
            }
            3 => break,
            byte => line.push(byte),
        }
    }
    Ok(None)
}

/// Turns echo off and returns what `stty -g` printed before, to put back exactly.
fn hide_input() -> Option<String> {
    let shown = stty(&["-g"])?;
    // `-isig`: Ctrl-C, Ctrl-Z and Ctrl-\ arrive as characters instead of ending or stopping the
    // program with echo off. `eol ^C`: Ctrl-C ends the line, so the read returns.
    if stty(&["-echo", "-isig", "eol", "^C"]).is_none() {
        stty(&[&shown]);
        return None;
    }
    Some(shown)
}

/// shortcut: `stty` is unix only and may be missing; the caller falls back to visible input.
fn stty(args: &[&str]) -> Option<String> {
    if !cfg!(unix) {
        return None;
    }
    let output = process::Command::new("stty")
        .args(args)
        // `output` would give it no terminal to work on.
        .stdin(process::Stdio::inherit())
        .output()
        .ok()?;
    let printed = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    output.status.success().then_some(printed)
}

fn doctor_command() -> Result<(), Error> {
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| Error::Config("no home directory (set HOME)".to_owned()))?;
    if doctor::print(&doctor::run(&home)) {
        process::exit(1);
    }
    Ok(())
}

fn run(tool: &Tool, args: &[String]) -> Result<(), Error> {
    let mut arguments = tool_arguments(tool, args)?;
    if tool.name == "memory_save" {
        // Only a host names the session, as for MCP and Hermes; the CLI has none.
        arguments.remove("session_id");
    }
    let client = Client::new(Config::load()?);
    // The CLI has no session id; only the environment mark says the caller is automated.
    let hold = tool.name == "memory_save" && hook::env_automated();
    println!("{}", tools::call_held(&client, tool, arguments, hold)?);
    Ok(())
}

/// Maps the verb's positionals and flags onto the tool's JSON arguments.
fn tool_arguments(tool: &Tool, args: &[String]) -> Result<Map<String, Value>, Error> {
    let mut arguments = Map::new();
    match tool.cli {
        "search" => {
            let mut words = Vec::new();
            let mut rest = args.iter();
            while let Some(arg) = rest.next() {
                match arg.as_str() {
                    "--kind" => {
                        let kind = rest
                            .next()
                            .ok_or_else(|| Error::Input("--kind needs a value".to_owned()))?;
                        arguments.insert("kind".to_owned(), json!(kind));
                    }
                    "--limit" => {
                        let limit = rest
                            .next()
                            .and_then(|value| value.parse::<u64>().ok())
                            .ok_or_else(|| {
                                Error::Input("--limit must be a positive integer".to_owned())
                            })?;
                        arguments.insert("limit".to_owned(), json!(limit));
                    }
                    flag if flag.starts_with("--") => {
                        // `--token=...` typed here: the value is never repeated.
                        let name = flag.split('=').next().unwrap_or_default();
                        return Err(Error::Input(format!(
                            "unexpected option {name:?}; run `cairn --help`"
                        )));
                    }
                    word => words.push(word),
                }
            }
            if !words.is_empty() {
                arguments.insert("query".to_owned(), json!(words.join(" ")));
            }
        }
        "get" => {
            let args = if let Some((flag, ids)) = args.split_last()
                && flag == "--detail"
            {
                arguments.insert("detail".to_owned(), json!(true));
                ids
            } else {
                args
            };
            arguments.insert("ids".to_owned(), json!(args));
        }
        "save" => {
            let raw = match args {
                [] => read_stdin()?,
                [dash] if dash == "-" => read_stdin()?,
                [raw] => raw.clone(),
                _ => {
                    return Err(Error::Input(
                        "save takes one JSON record, - or stdin".to_owned(),
                    ));
                }
            };
            return serde_json::from_str::<Value>(&raw)
                .map_err(|e| Error::Input(format!("memory record is not valid JSON: {e}")))?
                .as_object()
                .cloned()
                .ok_or_else(|| Error::Input("memory record must be a JSON object".to_owned()));
        }
        "feedback" => {
            if let [id, vote] = args {
                arguments.insert("id".to_owned(), json!(id));
                arguments.insert("vote".to_owned(), json!(vote));
            } else {
                usage();
            }
        }
        _ => {
            if let [id] = args {
                arguments.insert("id".to_owned(), json!(id));
            } else {
                usage();
            }
        }
    }
    Ok(arguments)
}

fn read_stdin() -> Result<String, Error> {
    let mut raw = String::new();
    io::Read::read_to_string(&mut io::stdin(), &mut raw)
        .map_err(|e| Error::Input(e.to_string()))?;
    Ok(raw)
}

#[cfg(test)]
#[path = "cairn/tests.rs"]
mod tests;
