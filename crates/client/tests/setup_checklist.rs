//! The `cairn setup` checklist on a real pseudo-terminal: the real binary, a temporary home and
//! stand-in agent CLIs. Unix only; Windows has no `openpty`.
#![cfg(unix)]

mod common;

use common::{command, temp_dir};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const TOKEN: &str = "device-secret-value";
const URL: &str = "http://127.0.0.1:9";
/// The first line of the list, printed again after every key.
const TITLE: &str = "Choose the agents";
const DOWN: &str = "\x1b[B";
const SPACE: &str = " ";
const ENTER: &str = "\r";
const ESC: &str = "\x1b";
const CTRL_C: &str = "\x03";

struct Home {
    dir: PathBuf,
}

impl Home {
    fn new(name: &str, clis: &[&str]) -> Self {
        let dir = temp_dir(&format!("checklist-{name}"));
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        for cli in clis {
            let file = bin.join(cli);
            fs::write(&file, include_bytes!("fixtures/native_mcp.sh")).unwrap();
            fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
        }
        // The hidden token prompt runs `stty`.
        std::os::unix::fs::symlink("/bin/stty", bin.join("stty")).unwrap();
        Self { dir }
    }

    fn configured(self) -> Self {
        let config = self.dir.join(".config/cairn/config.json");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(config, json!({"url": URL, "token": TOKEN}).to_string()).unwrap();
        self
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = command(&self.dir.join(".config"));
        cmd.env("HOME", &self.dir)
            .env("USERPROFILE", &self.dir)
            .env("PATH", self.dir.join("bin"))
            .env("CODEX_HOME", self.dir.join(".codex"))
            .current_dir(&self.dir)
            .args(args);
        cmd
    }

    fn set_up(&self, agent: &str) {
        let output = self
            .command(&["setup", "--agent", agent])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn installed(&self, agent: &str) -> bool {
        let file = match agent {
            "claude" => ".claude/settings.json",
            "codex" => ".codex/hooks.json",
            "opencode" => ".config/opencode/plugins/cairn/index.js",
            "grok" => ".grok/hooks/cairn.json",
            "antigravity" => ".gemini/config/hooks.json",
            _ => ".hermes/plugins/cairn-memory/__init__.py",
        };
        fs::read_to_string(self.dir.join(file)).is_ok_and(|text| text.contains("--cairn-managed"))
    }

    fn snapshot(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut found = Vec::new();
        let mut stack = vec![self.dir.clone()];
        while let Some(path) = stack.pop() {
            if path.is_symlink() {
                continue;
            }
            if path.is_dir() {
                stack.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            } else {
                found.push((path.clone(), fs::read(&path).unwrap()));
            }
        }
        found.sort();
        found
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn termios(fd: &OwnedFd) -> libc::termios {
    let mut termios = std::mem::MaybeUninit::<libc::termios>::uninit();
    let got = unsafe { libc::tcgetattr(fd.as_raw_fd(), termios.as_mut_ptr()) };
    assert_eq!(got, 0, "tcgetattr");
    unsafe { termios.assume_init() }
}

/// The terminal's input, output and local flags.
fn modes(fd: &OwnedFd) -> [libc::tcflag_t; 3] {
    let termios = termios(fd);
    // PENDIN is the kernel noting input it still has to show, not a mode anyone set.
    [
        termios.c_iflag,
        termios.c_oflag,
        termios.c_lflag & !libc::PENDIN,
    ]
}

struct Terminal {
    child: Child,
    master: File,
    /// Kept open so the output is not thrown away when the child exits.
    slave: OwnedFd,
    before: [libc::tcflag_t; 3],
    output: Arc<Mutex<Vec<u8>>>,
    drawn: usize,
}

impl Terminal {
    fn start(home: &Home, args: &[&str], columns: u16) -> Self {
        let (mut master, mut slave) = (0, 0);
        let mut size = libc::winsize {
            ws_row: 40,
            ws_col: columns,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let opened = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            )
        };
        assert_eq!(opened, 0, "openpty");
        for fd in [master, slave] {
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        let master = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { OwnedFd::from_raw_fd(slave) };
        let before = modes(&slave);
        let stdio = || Stdio::from(slave.try_clone().unwrap());
        let child = home
            .command(args)
            .stdin(stdio())
            .stdout(stdio())
            .stderr(stdio())
            .spawn()
            .unwrap();
        let output = Arc::new(Mutex::new(Vec::new()));
        let (mut reader, sink) = (master.try_clone().unwrap(), Arc::clone(&output));
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            // Linux answers EIO once the other end is closed; macOS answers 0.
            while let Ok(read @ 1..) = reader.read(&mut buffer) {
                sink.lock().unwrap().extend_from_slice(&buffer[..read]);
            }
        });
        Self {
            child,
            master,
            slave,
            before,
            output,
            drawn: 0,
        }
    }

    /// The output as a person sees it: no escape sequences, no carriage returns.
    fn text(&self) -> String {
        let raw = String::from_utf8_lossy(&self.output.lock().unwrap()).into_owned();
        let mut clean = String::new();
        let mut chars = raw.chars();
        while let Some(c) = chars.next() {
            match c {
                '\x1b' => while chars.next().is_some_and(|c| !c.is_ascii_alphabetic()) {},
                '\r' => {}
                c => clean.push(c),
            }
        }
        clean
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let mut end = Instant::now() + Duration::from_secs(30);
        while !done(self) {
            // After the exit only what is still on its way can arrive.
            if self.child.try_wait().unwrap().is_some() {
                end = end.min(Instant::now() + Duration::from_secs(2));
            }
            assert!(
                Instant::now() < end,
                "timed out on {what}:\n{}",
                self.text()
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn see(&mut self, needle: &str) {
        self.until(needle, |terminal| terminal.text().contains(needle));
    }

    /// One key at the list, sent once it has been redrawn and the terminal reads single keys.
    fn key(&mut self, key: &str) {
        self.drawn += 1;
        let drawn = self.drawn;
        self.until("the next list", |terminal| {
            terminal.text().matches(TITLE).count() >= drawn
                && termios(&terminal.slave).c_lflag & libc::ICANON == 0
        });
        self.master.write_all(key.as_bytes()).unwrap();
    }

    fn keys(&mut self, keys: &[&str]) {
        for key in keys {
            self.key(key);
        }
    }

    fn line(&mut self, line: &str) {
        writeln!(self.master, "{line}").unwrap();
    }

    /// Waits for the exit, checks the terminal is as it was and returns everything printed.
    fn finish(mut self) -> (ExitStatus, String) {
        let end = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < end, "no exit:\n{}", self.text());
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(modes(&self.slave), self.before, "terminal left changed");
        File::from(self.slave.try_clone().unwrap())
            .write_all(b"\n__end__\n")
            .unwrap();
        self.see("__end__");
        let text = self.text();
        assert!(!text.contains(TOKEN), "printed the token:\n{text}");
        (status, text)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn space_unticks_and_enter_applies() {
    let home = Home::new("apply", &["claude", "codex", "grok"]).configured();
    let mut terminal = Terminal::start(&home, &["setup", "--agent", "--all"], 100);
    // Found agents start ticked: untick Codex, the second row.
    terminal.keys(&[DOWN, SPACE, ENTER]);
    let (status, out) = terminal.finish();
    assert!(status.success(), "{out}");
    assert!(home.installed("claude") && home.installed("grok"), "{out}");
    assert!(!home.installed("codex"), "{out}");
    assert!(out.contains("Cairn claude integration installed"), "{out}");
}

#[test]
fn unticking_a_set_up_agent_asks_before_removing_it() {
    let home = Home::new("remove", &["grok"]).configured();
    home.set_up("grok");
    let before = home.snapshot();

    let mut declined = Terminal::start(&home, &["setup", "--agent", "--all"], 100);
    declined.keys(&[SPACE, ENTER]);
    declined.see("[y/N]");
    declined.line("n");
    let (status, out) = declined.finish();
    assert!(!status.success(), "{out}");
    assert!(
        out.contains("Grok Build") && out.contains("hooks/cairn.json"),
        "{out}"
    );
    assert!(out.contains("no agent was changed"), "{out}");
    assert_eq!(home.snapshot(), before);

    // Enter alone is a no.
    let mut empty = Terminal::start(&home, &["setup", "--agent", "--all"], 100);
    empty.keys(&[SPACE, ENTER]);
    empty.see("[y/N]");
    empty.line("");
    assert!(!empty.finish().0.success());
    assert_eq!(home.snapshot(), before);

    let mut confirmed = Terminal::start(&home, &["setup", "--agent", "--all"], 100);
    confirmed.keys(&[SPACE, ENTER]);
    confirmed.see("[y/N]");
    confirmed.line("y");
    let (status, out) = confirmed.finish();
    assert!(status.success(), "{out}");
    assert!(out.contains("Cairn grok integration removed"), "{out}");
    assert!(!home.installed("grok"));
}

#[test]
fn escape_and_ctrl_c_change_nothing() {
    let home = Home::new("cancel", &["claude", "grok"]).configured();
    home.set_up("grok");
    let before = home.snapshot();
    for cancel in [ESC, CTRL_C] {
        let mut terminal = Terminal::start(&home, &["setup", "--agent", "--all"], 100);
        terminal.keys(&[DOWN, SPACE, cancel]);
        let (status, out) = terminal.finish();
        assert_eq!(status.code(), Some(1), "{out}");
        assert!(out.contains("no agent was changed"), "{out}");
        assert_eq!(home.snapshot(), before);
    }
}

#[test]
fn a_missing_agent_says_why_and_cannot_be_ticked() {
    let home = Home::new("missing", &["claude"]).configured();
    let mut terminal = Terminal::start(&home, &["setup", "--agent", "--all"], 100);
    terminal.keys(&[DOWN, DOWN, SPACE, ENTER]);
    let (status, out) = terminal.finish();
    assert!(status.success(), "{out}");
    assert!(out.contains("not found: no opencode on PATH"), "{out}");
    assert!(out.contains("no agy on PATH"), "{out}");
    assert!(
        !home.installed("opencode") && home.installed("claude"),
        "{out}"
    );
}

#[test]
fn a_narrow_window_keeps_one_line_for_each_row() {
    let home = Home::new("narrow", &["claude"]).configured();
    let mut terminal = Terminal::start(&home, &["setup", "--agent", "--all"], 20);
    terminal.keys(&[DOWN, ESC]);
    let (_, out) = terminal.finish();
    let rows: Vec<&str> = out.lines().filter(|line| line.contains("] ")).collect();
    assert_eq!(rows.len(), 12, "six rows, drawn twice:\n{out}");
    for line in out
        .lines()
        .filter(|line| line.contains(TITLE) || line.contains("] "))
    {
        assert!(line.chars().count() <= 19, "{line:?}");
    }
}

#[test]
fn guided_setup_asks_for_url_and_token_and_saves_them_with_the_choice() {
    let home = Home::new("guided", &["grok"]);
    let before = home.snapshot();
    let ask = |terminal: &mut Terminal| {
        terminal.see("Server URL: ");
        terminal.line(URL);
        terminal.see("(input hidden): ");
        terminal.line(TOKEN);
    };
    let mut cancelled = Terminal::start(&home, &["setup"], 100);
    ask(&mut cancelled);
    cancelled.key(ESC);
    assert!(!cancelled.finish().0.success());
    assert_eq!(home.snapshot(), before, "Esc saves nothing");

    let mut terminal = Terminal::start(&home, &["setup"], 100);
    ask(&mut terminal);
    terminal.key(ENTER);
    let (status, out) = terminal.finish();
    assert!(status.success(), "{out}");
    let saved: Value = serde_json::from_str(
        &fs::read_to_string(home.dir.join(".config/cairn/config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(saved, json!({"url": URL, "token": TOKEN}));
    assert!(home.installed("grok"), "{out}");

    // With both saved, nothing is asked; the set-up agent shows as such.
    let mut again = Terminal::start(&home, &["setup"], 100);
    again.key(ESC);
    let (_, out) = again.finish();
    assert!(
        !out.contains("Server URL: ") && !out.contains("input hidden"),
        "{out}"
    );
    assert!(out.contains("set up"), "{out}");
}
