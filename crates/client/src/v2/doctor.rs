//! `cairn doctor`: looks at every part on this computer, repairs a fixed list of faults and names the steps that
//! it can't take. The list: `apps/docs/content/v0.2.0/technical/operations.mdx#repairs`.

use crate::doctor::{Check, agent_checks, check, project_check};
use crate::{Client, Config, Error, hook, selected_config_path, setup, write_private};
use cairn_core::capture::redact_sensitive_content as redact;
use cairn_core::v2::at::At;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const OK: &str = "ok";
const REPAIRED: &str = "repaired";
/// A step that Cairn can't take.
const YOU: &str = "you";

/// For the page Fixes of the server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Repair {
    fault: String,
    did: String,
    worked: bool,
}

#[derive(Default)]
struct Doctor {
    checks: Vec<Check>,
    repairs: Vec<Repair>,
}

impl Doctor {
    fn says(&mut self, level: &'static str, name: &'static str, detail: impl Into<String>) {
        self.checks.push(check(level, name, redact(&detail.into())));
    }

    /// `did` says what was wrong and what Cairn did. `next` is a step of the person after it, or empty.
    fn repaired(&mut self, name: &'static str, fault: &str, did: String, next: &str) {
        self.says(REPAIRED, name, format!("{did}{next}"));
        self.repairs.push(Repair {
            fault: fault.to_owned(),
            did: redact(&did),
            worked: true,
        });
    }

    fn failed(&mut self, name: &'static str, fault: &str, did: String) {
        self.says(YOU, name, did.clone());
        self.repairs.push(Repair {
            fault: fault.to_owned(),
            did: redact(&did),
            worked: false,
        });
    }
}

pub fn run(home: &Path) -> Vec<Check> {
    let mut doctor = Doctor::default();
    let config = match selected_config_path() {
        Ok(path) if path.exists() => {
            settings(&mut doctor, &path);
            Config::load().map_err(|error| error.to_string())
        }
        Ok(_) => Err("this computer isn't connected. In the app: Settings, Devices".to_owned()),
        Err(error) => Err(error.to_string()),
    };
    let path = selected_config_path().unwrap_or_default();
    match config {
        Ok(config) => {
            let reached = server(&mut doctor, config.clone());
            outbox(&mut doctor, &config, reached);
            if let Some((runs, text)) = super::up::look() {
                doctor.says(if runs { OK } else { YOU }, "here", text);
            }
            agents(&mut doctor, home, &path);
            project(&mut doctor);
            tell(&config, &doctor.repairs);
        }
        Err(problem) => doctor.says(YOU, "key", problem),
    }
    doctor.checks
}

/// Others on this computer could read the key.
fn settings(doctor: &mut Doctor, path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let open = || fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o077 != 0);
        if open() {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
            match open() {
                false => doctor.repaired(
                    "settings",
                    "settings",
                    "others on this computer could read the key. Now only you can".to_owned(),
                    "",
                ),
                true => doctor.failed(
                    "settings",
                    "settings",
                    format!(
                        "others can read {} and its rights can't be changed",
                        path.display()
                    ),
                ),
            }
            return;
        }
    }
    doctor.says(OK, "settings", path.display().to_string());
}

/// Whether it answers and knows this key.
fn server(doctor: &mut Doctor, config: Config) -> bool {
    let url = config.url().to_owned();
    let client = Client::with_timeout(config, Duration::from_secs(3));
    let health = match client.get("/cairn-memory/health") {
        Ok(health) => health,
        Err(error) => {
            doctor.says(YOU, "server", format!("{url} doesn't answer: {error}"));
            return false;
        }
    };
    doctor.says(OK, "server", url);
    let known = match client.get("/cairn-memory/auth/me") {
        Ok(_) => {
            doctor.says(OK, "key", "the server knows it");
            true
        }
        Err(error) => {
            let why = match &error {
                error if error.account_closed() => {
                    "this account is closed. The administrator can open it again".to_owned()
                }
                Error::Status { status: 401, .. } => {
                    "switched off. In the app: Settings, Devices".to_owned()
                }
                error => error.to_string(),
            };
            doctor.says(YOU, "key", why);
            false
        }
    };
    let search = match health["semantic_search"] == "enabled" {
        true => "by words and by meaning",
        false => "by words. This server has no search model",
    };
    doctor.says(OK, "search", search);
    known
}

fn events(count: usize) -> String {
    match count {
        1 => "1 event".to_owned(),
        count => format!("{count} events"),
    }
}

/// What agents did and the server doesn't know yet.
fn outbox(doctor: &mut Doctor, config: &Config, reached: bool) {
    let (before, late) = match hook::spool::waiting(config) {
        Ok(waiting) => waiting,
        Err(error) => {
            return doctor.says(YOU, "outbox", format!("it can't be read: {error}"));
        }
    };
    if reached && (before > 0 || late) {
        let _ = hook::drain_outbox(false);
    }
    let after = hook::spool::waiting(config).unwrap_or((before, late));
    match (before, late, after) {
        (_, true, (0, false)) => doctor.repaired(
            "outbox",
            "outbox",
            format!("{} waited for the server. Sent", events(before)),
            "",
        ),
        (.., (0, _)) => doctor.says(OK, "outbox", "everything is on the server"),
        (.., (count, _)) if !reached => doctor.says(
            OK,
            "outbox",
            format!("{} wait, and go by themselves", events(count)),
        ),
        (.., (_, true)) => {
            let why = hook::spool::diagnostics(config).unwrap_or_default();
            doctor.failed("outbox", "outbox", why.join(". "));
        }
        (.., (count, _)) => doctor.says(OK, "outbox", format!("{} on their way", events(count))),
    }
    if let Some(waiting) = super::files::waiting(config) {
        doctor.says(OK, "files", waiting);
    }
}

fn agents(doctor: &mut Doctor, home: &Path, config: &Path) {
    let (mut fine, mut without) = (Vec::new(), Vec::new());
    for paths in &setup::agent_paths(home) {
        let name = setup::label(paths.agent);
        match setup::mend(paths, || starts(paths, config)) {
            None if paths.has_mcp() => fine.push(name),
            None if paths.cli_found() => without.push(paths.agent),
            None => {}
            Some(setup::Mended { what, done: Ok(()) }) => {
                fine.push(name);
                doctor.repaired(
                    "agents",
                    "agent",
                    format!("{name}: {what}. Written again"),
                    &format!(". Restart {name}"),
                );
            }
            Some(setup::Mended {
                what,
                done: Err(problem),
            }) => doctor.failed(
                "agents",
                "agent",
                format!(
                    "{name}: {what}, and the repair failed, so its files are as before: {problem}"
                ),
            ),
        }
    }
    if !fine.is_empty() {
        doctor.says(OK, "agents", fine.join(", "));
    }
    for agent in without {
        let name = setup::label(agent);
        doctor.says(
            OK,
            "agents",
            format!("{name} doesn't use Cairn. `cairn setup --agent {agent}` connects it"),
        );
    }
    // What a repair can't change: an older agent, a text that is too long, a switched off hook.
    for one in agent_checks(home, config) {
        let known = one.detail.ends_with("; run cairn setup");
        if one.level != "ok" && !known {
            doctor.says(YOU, one.name, one.detail);
        }
    }
}

/// Starts a hook as the agent does, with an event that nobody records.
fn starts(paths: &setup::AgentPaths, config: &Path) -> Result<(), String> {
    let own = || {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let (exe, config) = (exe.display().to_string(), config.display().to_string());
        let words = [
            "hook",
            "SessionStart",
            "--agent",
            paths.agent,
            "--config",
            &config,
        ];
        Ok::<_, String>(
            std::iter::once(exe)
                .chain(words.map(str::to_owned))
                .collect(),
        )
    };
    let words: Vec<String> = match setup::hook_start(&paths.hook) {
        Some(words) => words,
        None => own()?,
    };
    let mut child = Command::new(&words[0])
        .args(&words[1..])
        .env(hook::TRY, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("its hook doesn't start: {error}"))?;
    let event = json!({"session_id": "cairn-doctor", "hook_event_name": "SessionStart"});
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(event.to_string().as_bytes());
    }
    let until = Instant::now() + Duration::from_secs(10);
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            return Err("its hook doesn't answer".to_owned());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut said = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut said);
    }
    match said.contains(hook::TRIED) {
        true => Ok(()),
        false => Err("its hook doesn't work".to_owned()),
    }
}

fn project(doctor: &mut Doctor) {
    let one = project_check();
    let level = if one.level == "ok" { OK } else { YOU };
    doctor.says(level, one.name, one.detail);
}

/// Everything that no server knows yet, for the next time.
fn record() -> Option<PathBuf> {
    Some(hook::spool::state_root().ok()?.join("repairs.json"))
}

/// The page Fixes shows it. Without a server it waits here.
fn tell(config: &Config, new: &[Repair]) {
    let Some(file) = record() else { return };
    let older = fs::read_to_string(&file).ok();
    let mut all: Vec<Repair> = older
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    all.extend(new.iter().cloned());
    if all.is_empty() {
        return;
    }
    // A fault that comes back each time says nothing new.
    all.dedup();
    let all = &all[all.len().saturating_sub(20)..];
    let client = Client::with_timeout(config.clone(), Duration::from_secs(3));
    let (sent, ..) = client.post_from(
        "/cairn-memory/v2/repairs",
        &json!({"repairs": all}),
        Some(&At::default().header()),
    );
    let _ = match sent {
        Ok(_) => fs::remove_file(&file),
        Err(_) => write_private(&file, json!(all).to_string().as_bytes()),
    };
}
