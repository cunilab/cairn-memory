//! An agent reads a command's output to its end. The drainer that command starts stays on after it,
//! so it must not hold the output open: on Windows a child inherits every inheritable handle.

mod common;

use cairn_client::Config;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Fixture {
    home: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let repo = common::checkout(name);
        let home = repo.parent().unwrap().join("home");
        // Nothing listens here, so the capture stays and the drainer with it.
        let config = Config::new("http://127.0.0.1:9", "cm_device_detached").unwrap();
        config.save(&home.join("cairn/config.json")).unwrap();
        Self { home, repo }
    }

    /// `program` in this fixture's home, free to start a drainer.
    fn command(&self, program: impl Into<PathBuf>) -> Command {
        let mut command = Command::new(program.into());
        common::isolate(&mut command, &self.home);
        command
            .current_dir(&self.repo)
            .env_remove("CAIRN_TEST_OUTBOX_MANUAL")
            .env("CAIRN_TEST_OUTBOX_PAUSE_MS", "200");
        command
    }

    fn hook(&self) -> Vec<String> {
        let config = self.home.join("cairn/config.json");
        [
            env!("CARGO_BIN_EXE_cairn"),
            "hook",
            "UserPromptSubmit",
            "--agent",
            "claude",
            "--config",
            config.to_str().unwrap(),
        ]
        .map(str::to_owned)
        .to_vec()
    }

    fn payload(&self) -> String {
        json!({"session_id": "s1", "cwd": self.repo, "prompt": "kept for the drainer"}).to_string()
    }

    /// Whether a Cairn process that outlived its command runs: each holds a lock on its record.
    fn drainer_runs(&self) -> bool {
        std::fs::read_dir(self.home.join("state/cairn/running"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|record| {
                std::fs::File::open(record.path()).is_ok_and(|file| file.try_lock_shared().is_err())
            })
    }

    /// Saves a capture through a hook that starts no drainer itself.
    fn queue(&self) {
        let hook = self.hook();
        let mut queue = common::command(&self.home);
        queue.current_dir(&self.repo).args(&hook[1..]);
        let queued = common::with_stdin(&mut queue, &self.payload());
        assert!(queued.status.success(), "{queued:?}");
        assert!(!self.drainer_runs());
    }

    /// `cairn update` to the version that runs, which installs nothing and refreshes.
    fn update(&self) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_cairn"));
        command
            .arg("update")
            .env("CAIRN_UPDATE_URL", same_release());
        command
    }

    /// Runs `command` with both outputs piped and reads them to their end, as an agent does, then
    /// requires that the drainer it started still runs.
    fn output_ends_while_the_drainer_runs(&self, mut command: Command) {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A command that takes no input may be gone already.
        let _ = writeln!(child.stdin.take().unwrap(), "{}", self.payload());
        let (ended, output) = mpsc::channel();
        thread::spawn(move || ended.send(child.wait_with_output().unwrap()));
        let output = output.recv_timeout(Duration::from_secs(20));
        let runs = within(Duration::from_secs(20), || self.drainer_runs());
        // Without a config nothing can be sent, and the drainer leaves.
        std::fs::remove_file(self.home.join("cairn/config.json")).unwrap();
        let left = within(Duration::from_secs(60), || !self.drainer_runs());
        let output = output.expect("the output stayed open: the drainer holds it");
        assert!(output.status.success(), "{output:?}");
        assert!(runs, "no drainer ran when the output ended: {output:?}");
        assert!(left, "the drainer did not leave");
    }
}

fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() > end {
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// OpenCode and Hermes start the hook themselves.
#[test]
fn a_hooks_output_ends_while_its_drainer_runs() {
    let fixture = Fixture::new("detached-direct");
    let hook = fixture.hook();
    let mut command = fixture.command(&hook[0]);
    command.args(&hook[1..]);
    fixture.output_ends_while_the_drainer_runs(command);
}

/// Claude Code runs a hook command through a POSIX shell, which on Windows is Git Bash.
#[test]
fn a_hook_run_by_a_shell_ends_its_output_while_its_drainer_runs() {
    let fixture = Fixture::new("detached-shell");
    let shell = if cfg!(windows) {
        PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join(r"Git\bin\bash.exe")
    } else {
        "sh".into()
    };
    let mut command = fixture.command(shell);
    command.args(["-c", &posix_line(&fixture.hook())]);
    fixture.output_ends_while_the_drainer_runs(command);
}

fn posix_line(words: &[String]) -> String {
    words
        .iter()
        .map(|word| format!("'{}'", word.replace('\'', r#"'\''"#)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A caller that sends the hook's output elsewhere may keep the agent's pipe open as a handle of
/// its own, which the hook inherits without using. `cmd` does, and so does an older `cairn update`
/// that runs the new file's refresh.
#[test]
fn a_hook_with_redirected_output_leaves_its_callers_output_free() {
    let fixture = Fixture::new("detached-redirect");
    let hook = fixture.hook();
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        let words: Vec<_> = hook.iter().map(|word| format!("\"{word}\"")).collect();
        let mut command = fixture.command("cmd");
        command.raw_arg(format!("/d /s /c \"{} > NUL\"", words.join(" ")));
        command
    };
    #[cfg(not(windows))]
    let command = {
        let mut command = fixture.command("sh");
        command.args(["-c", &format!("{} >/dev/null", posix_line(&hook))]);
        command
    };
    fixture.output_ends_while_the_drainer_runs(command);
}

/// `cairn update` starts the new file's `update --refresh`, which starts the drainer.
#[test]
fn update_output_ends_while_its_drainer_runs() {
    let fixture = Fixture::new("detached-update");
    fixture.queue();
    fixture.output_ends_while_the_drainer_runs(fixture.update());
}

/// A drainer at work during an update leaves without sending once its binary is replaced, so the
/// update starts the new one however recently a drainer was started.
#[test]
fn an_update_starts_a_drainer_right_after_another_was_started() {
    let fixture = Fixture::new("detached-update-again");
    fixture.queue();
    // As a hook leaves it that started a drainer a moment ago.
    let spool = std::fs::read_dir(fixture.home.join("state/cairn/spool"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let token = format!(
        "{:x}",
        Sha256::digest("cairn-outbox-v3\0cm_device_detached")
    );
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    std::fs::write(
        spool.join(format!("last-wake-{}", &token[..32])),
        now.to_string(),
    )
    .unwrap();
    fixture.output_ends_while_the_drainer_runs(fixture.update());
}

/// A release listing for this very version, so `cairn update` installs nothing.
fn same_release() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let listing = json!({
        "tag_name": format!("v{}", env!("CARGO_PKG_VERSION")),
        "assets": [{"name": "SHA256SUMS", "browser_download_url": format!("{origin}/sums")}],
    })
    .to_string();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0u8; 4096]);
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{listing}",
                listing.len()
            );
        }
    });
    format!("{origin}/releases/latest")
}
