//! A throwaway home with stand-in agent CLIs, for the `cairn setup` tests.

use super::{command, temp_dir, with_stdin};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

pub const TOKEN: &str = "device-secret-value";
pub const URL: &str = "http://127.0.0.1:9";

pub struct Home {
    pub dir: PathBuf,
}

impl Home {
    /// `clis` go on `PATH`: `codex` and `opencode` as working stand-ins, the others as files
    /// that only have to exist. `codex:broken` is a `codex` whose native commands all fail.
    pub fn new(name: &str, clis: &[&str]) -> Self {
        let dir = temp_dir(&format!("setup-{name}"));
        fs::create_dir_all(dir.join("bin")).unwrap();
        // The hidden token prompt runs `stty`.
        #[cfg(unix)]
        std::os::unix::fs::symlink("/bin/stty", dir.join("bin/stty")).unwrap();
        let home = Self { dir };
        for cli in clis {
            match *cli {
                "codex:broken" => home.cli("codex", b"#!/bin/sh\nexit 1\n"),
                "codex" | "opencode" => home.cli(cli, include_bytes!("../fixtures/native_mcp.sh")),
                _ => home.cli(cli, b"#!/bin/sh\n"),
            }
        }
        home
    }

    pub fn cli(&self, name: &str, script: &[u8]) {
        let file = self.dir.join("bin").join(name);
        fs::write(&file, script).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }

    pub fn config(&self) -> PathBuf {
        self.dir.join(".config/cairn/config.json")
    }

    pub fn saved(&self) -> Option<Value> {
        let raw = fs::read_to_string(self.config()).ok()?;
        Some(serde_json::from_str(&raw).unwrap())
    }

    pub fn write_config(&self, value: Value) {
        fs::create_dir_all(self.config().parent().unwrap()).unwrap();
        fs::write(self.config(), value.to_string()).unwrap();
    }

    pub fn configured(self) -> Self {
        self.write_config(json!({"url": URL, "token": TOKEN}));
        self
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut cmd = command(&self.dir.join(".config"));
        cmd.env("HOME", &self.dir)
            .env("USERPROFILE", &self.dir)
            .env("PATH", self.dir.join("bin"))
            .env("CODEX_HOME", self.dir.join(".codex"))
            .current_dir(&self.dir)
            .args(args);
        cmd
    }

    /// Runs with no terminal and nothing on stdin.
    pub fn run(&self, args: &[&str]) -> Output {
        no_token(self.command(args).stdin(Stdio::null()).output().unwrap())
    }

    pub fn run_with(&self, args: &[&str], stdin: &str) -> Output {
        no_token(with_stdin(&mut self.command(args), stdin))
    }

    pub fn ok(&self, args: &[&str]) -> String {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?}: {}", text(&output));
        text(&output)
    }

    pub fn fails(&self, args: &[&str], needle: &str) -> String {
        let output = self.run(args);
        let all = text(&output);
        assert!(
            !output.status.success() && all.contains(needle),
            "{args:?} wants {needle:?}: {all}"
        );
        all
    }

    pub fn installed(&self, agent: &str) -> bool {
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

    /// Every file under the home, for before/after comparison.
    pub fn snapshot(&self) -> Vec<(PathBuf, Vec<u8>)> {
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

pub fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The token is never printed, whatever the command did.
fn no_token(output: Output) -> Output {
    let all = text(&output);
    assert!(
        !all.contains(TOKEN) && !all.contains("SECRET"),
        "printed a token: {all}"
    );
    output
}
