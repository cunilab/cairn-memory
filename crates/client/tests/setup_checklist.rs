//! The `cairn setup` checklist on a real pseudo-terminal: the real binary, a temporary home and
//! stand-in agent CLIs. Unix only; Windows has no `openpty`.
#![cfg(unix)]

mod common;

use common::home::{Home, TOKEN, URL};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::{Child, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// The first line of the list, printed again after every key.
const TITLE: &str = "Choose the agents";
const DOWN: &str = "\x1b[B";
const SPACE: &str = " ";
const ENTER: &str = "\r";
const ESC: &str = "\x1b";
const CTRL_C: &str = "\x03";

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

/// The pty's far end, so a plain `sh` can be the one that owns it, as on a real terminal.
fn own_the_terminal(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        })
    };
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
        Self::spawn(home.command(args), columns)
    }

    fn spawn(mut command: std::process::Command, columns: u16) -> Self {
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
                &raw mut size,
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
        let child = command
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
    // None uses Cairn yet, so found ones start ticked: untick Codex, row two. Letters do not move.
    terminal.keys(&[DOWN, "j", SPACE, ENTER]);
    let (status, out) = terminal.finish();
    assert!(status.success(), "{out}");
    assert!(home.installed("claude") && home.installed("grok"), "{out}");
    assert!(!home.installed("codex"), "{out}");
    assert!(out.contains("Cairn claude integration installed"), "{out}");
}

#[test]
fn while_no_agent_uses_cairn_every_found_one_starts_ticked() {
    let home = Home::new("ticks-first", &["claude", "grok"]).configured();
    let mut terminal = Terminal::start(&home, &["setup", "--agent", "--all"], 100);
    terminal.key(ENTER);
    let (status, out) = terminal.finish();
    assert!(status.success(), "{out}");
    assert!(
        out.contains("[x] Claude Code") && out.contains("[x] Grok Build"),
        "{out}"
    );
    assert!(home.installed("claude") && home.installed("grok"), "{out}");
}

#[test]
fn beside_a_set_up_agent_a_found_one_starts_unticked() {
    let home = Home::new("ticks-second", &["claude", "grok"]).configured();
    home.ok(&["setup", "--agent", "grok"]);
    let mut terminal = Terminal::start(&home, &["setup", "--agent", "--all"], 100);
    terminal.key(ENTER);
    let (status, out) = terminal.finish();
    assert!(status.success(), "{out}");
    assert!(
        out.contains("[ ] Claude Code") && out.contains("[x] Grok Build"),
        "{out}"
    );
    assert!(!out.contains("[y/N]"), "{out}");
    assert!(!home.installed("claude") && home.installed("grok"), "{out}");
}

#[test]
fn a_removed_agent_stays_removed_when_setup_runs_again() {
    let home = Home::new("ticks-removed", &["claude", "grok"]).configured();
    let list = || Terminal::start(&home, &["setup", "--agent", "--all"], 100);
    let mut both = list();
    both.key(ENTER);
    assert!(both.finish().0.success());
    // Claude Code, the first row, is unticked and its removal confirmed.
    let mut remove = list();
    remove.keys(&[SPACE, ENTER]);
    remove.see("[y/N]");
    remove.line("y");
    assert!(remove.finish().0.success());
    assert!(!home.installed("claude") && home.installed("grok"));
    let mut again = list();
    again.key(ENTER);
    let (status, out) = again.finish();
    assert!(status.success(), "{out}");
    assert!(out.contains("[ ] Claude Code"), "{out}");
    assert!(!home.installed("claude") && home.installed("grok"), "{out}");
}

#[test]
fn yes_sets_up_every_found_agent_beside_a_set_up_one() {
    let home = Home::new("ticks-yes", &["claude", "grok"]).configured();
    home.ok(&["setup", "--agent", "grok"]);
    home.ok(&["setup", "--agent", "--all", "--yes"]);
    assert!(home.installed("claude") && home.installed("grok"));
}

#[test]
fn unticking_a_set_up_agent_asks_before_removing_it() {
    let home = Home::new("remove", &["grok"]).configured();
    home.ok(&["setup", "--agent", "grok"]);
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
    home.ok(&["setup", "--agent", "grok"]);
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

/// What a plain `sh` sees: `stty -a`, the command, its exit status, `stty -a` again. It has job
/// control, so the keys that signal reach the command; `trap` keeps the shell going after it, as
/// an interactive one does.
const SHELL: &str = r#"trap : INT; echo __before__; stty -a; echo __run__; "$0" "$@"
echo "__status=$?"; echo __after__; stty -a; echo __done__
while read -r line; do [ "$line" = go ] && break; done"#;

/// Sends `keys` at the token prompt and returns the exit status and everything on the screen.
fn at_token_prompt(home: &Home, args: &[&str], keys: &str) -> (i32, String) {
    let cairn = home.command(args);
    // dash does not put the terminal back itself, as zsh and bash would.
    let shell = ["/bin/dash", "/bin/sh"]
        .into_iter()
        .find(|path| std::path::Path::new(path).exists())
        .unwrap();
    let mut command = std::process::Command::new(shell);
    command
        .args(["-mc", SHELL])
        .arg(cairn.get_program())
        .args(cairn.get_args())
        .current_dir(&home.dir);
    for (name, value) in cairn.get_envs() {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    own_the_terminal(&mut command);
    let mut terminal = Terminal::spawn(command, 100);
    terminal.see("(input hidden): ");
    terminal.master.write_all(keys.as_bytes()).unwrap();
    terminal.see("__done__");
    let out = terminal.text();
    terminal.line("go");
    let part = |from: &str, to: &str| {
        let rest = out.split_once(from).unwrap().1;
        // `pendin` is the kernel noting input it still has to show, not a mode anyone set.
        let part = rest.split_once(to).unwrap().0;
        part.replace("-pendin", "").replace("pendin", "")
    };
    assert_eq!(
        part("__before__\n", "__run__"),
        part("__after__\n", "__done__"),
        "terminal left changed:\n{out}"
    );
    let status = out.split_once("__status=").unwrap().1;
    (status.lines().next().unwrap().parse().unwrap(), out)
}

#[test]
fn the_hidden_token_prompt_can_be_cancelled() {
    for (name, keys) in [
        ("ctrl-c", "\x03"),
        ("ctrl-c-typed", "abc\x03"),
        ("ctrl-z", "\x1a\r"),
        ("ctrl-backslash", "\x1c\r"),
        ("arrow", "\x1b[A\r"),
        ("end-of-input", "\x04"),
    ] {
        let home = Home::new(&format!("prompt-{name}"), &["grok"]);
        let (status, out) = at_token_prompt(&home, &["setup", URL], keys);
        assert_ne!(status, 0, "{name}: {out}");
        assert_eq!(home.saved(), None, "{name}: {out}");
        assert!(!home.installed("grok"), "{name}: {out}");
    }
    // The guided run stops before the list, with the URL still to be saved.
    let home = Home::new("prompt-guided", &["grok"]);
    home.write_config(json!({"url": URL}));
    let (status, out) = at_token_prompt(&home, &["setup"], "\x03");
    assert!(status != 0 && !out.contains(TITLE), "{out}");
    assert_eq!(home.saved(), Some(json!({"url": URL})), "{out}");
}

#[test]
fn a_pasted_token_is_saved_and_not_shown() {
    let home = Home::new("prompt-paste", &[]);
    let (status, out) = at_token_prompt(&home, &["setup", URL], &format!("{TOKEN}\r"));
    assert_eq!(status, 0, "{out}");
    assert_eq!(home.saved(), Some(json!({"url": URL, "token": TOKEN})));
    assert!(!out.contains(TOKEN), "echoed:\n{out}");
}

#[test]
fn a_terminal_that_cannot_hide_input_still_asks_for_the_token() {
    // No `stty`, as on Windows: what is typed shows, and the prompt names it.
    let home = Home::new("prompt-visible", &[]);
    fs::remove_file(home.dir.join("bin/stty")).unwrap();
    let mut terminal = Terminal::start(&home, &["setup", URL], 100);
    terminal.see("Device token: ");
    terminal.line("visible-value");
    let (status, out) = terminal.finish();
    assert!(status.success(), "{out}");
    assert!(out.contains("token input is visible"), "{out}");
    assert_eq!(
        home.saved(),
        Some(json!({"url": URL, "token": "visible-value"}))
    );
}

#[test]
fn unticking_codex_without_its_command_removes_cairn_from_it() {
    let home = Home::new("codex-unticked", &["codex"]).configured();
    home.ok(&["setup", "--agent", "codex"]);
    fs::remove_file(home.dir.join("bin/codex")).unwrap();
    // Codex is the only agent that can be ticked, so the list starts on it.
    let mut terminal = Terminal::start(&home, &["setup", "--agent", "--all"], 100);
    terminal.keys(&[SPACE, ENTER]);
    terminal.see("[y/N]");
    terminal.line("y");
    let (status, out) = terminal.finish();
    assert!(status.success(), "{out}");
    assert!(out.contains("set up; no codex on PATH"), "{out}");
    assert!(!out.contains("not removed"), "{out}");
    assert!(!home.dir.join(".codex/config.toml").exists(), "{out}");
    // With another agent to list, Codex now shows as not there at all.
    home.cli("grok", b"#!/bin/sh\n");
    let mut again = Terminal::start(&home, &["setup", "--agent", "--all"], 100);
    again.key(ESC);
    let (_, out) = again.finish();
    assert!(out.contains("not found: no codex on PATH"), "{out}");
}

#[test]
fn the_removal_list_names_every_file_that_changes() {
    let unticked = |home: &Home| {
        // Antigravity and Hermes are the two that can be ticked.
        let mut terminal = Terminal::start(home, &["setup", "--agent", "--all"], 120);
        terminal.keys(&[SPACE, DOWN, SPACE, ENTER]);
        terminal.see("[y/N]");
        terminal.line("n");
        terminal.finish().1
    };
    let home = Home::new("listed", &[]).configured();
    for agent in ["antigravity", "hermes"] {
        home.ok(&["setup", "--agent", agent]);
    }
    let out = unticked(&home);
    for file in [
        "antigravity-cli/settings.json",
        "plugins/cairn-memory/plugin.yaml",
    ] {
        assert!(out.contains(file), "{file} is missing:\n{out}");
    }

    // A permission the user added stays on removal, so it is not listed.
    let own = Home::new("listed-own-rule", &[]).configured();
    let settings = own.dir.join(".gemini/antigravity-cli/settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(&settings, r#"{"permissions":{"allow":["mcp(cairn/*)"]}}"#).unwrap();
    for agent in ["antigravity", "hermes"] {
        own.ok(&["setup", "--agent", agent]);
    }
    let out = unticked(&own);
    assert!(!out.contains("antigravity-cli/settings.json"), "{out}");
}

#[test]
fn a_url_without_a_token_stops_before_the_list() {
    let home = Home::new("list-no-token", &["grok"]);
    let mut terminal = Terminal::start(&home, &["setup", "--url", URL, "--agent", "--all"], 100);
    terminal.see("no device token is saved; run");
    let (status, out) = terminal.finish();
    assert!(!status.success() && !out.contains(TITLE), "{out}");
    assert!(!home.installed("grok"), "{out}");
}

#[test]
fn a_hermes_gateway_profile_stays_one() {
    let home = Home::new("gateway", &["hermes"]).configured();
    home.ok(&["setup", "--agent", "hermes", "--gateway"]);
    let gateway = |step: &str| {
        let read = |file: &str| fs::read_to_string(home.dir.join(".hermes").join(file)).unwrap();
        assert!(
            read("config.yaml").contains("cairn_gateway: true")
                && read("plugins/cairn-memory/__init__.py").contains("\nGATEWAY = True\n"),
            "not a gateway profile after {step}"
        );
    };
    gateway("--gateway");
    home.ok(&["setup", "--agent", "hermes"]);
    gateway("--agent hermes");
    home.ok(&["setup", "--agent", "--all", "--yes"]);
    gateway("--yes");
    let mut terminal = Terminal::start(&home, &["setup", "--agent", "--all"], 100);
    terminal.keys(&[ENTER]);
    let (status, out) = terminal.finish();
    assert!(status.success(), "{out}");
    assert!(out.contains("Cairn hermes integration installed"), "{out}");
    gateway("the list");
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
