//! Small questions to this computer. Each uses a program that the system has.

use std::io::ErrorKind;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};

/// What a program printed, when it ended well.
pub fn output(program: &str, words: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(words)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (output.status.success() && !text.is_empty()).then_some(text)
}

pub fn is_free(port: u16) -> bool {
    match TcpListener::bind(("127.0.0.1", port)) {
        Ok(_) => true,
        // Linux lets only root listen on 80 and 443. Docker may, and takes them on every address of this computer.
        Err(error) if error.kind() == ErrorKind::PermissionDenied => {
            TcpStream::connect(("127.0.0.1", port)).is_err()
                && output("ss", &["-Hltn", &format!("sport = :{port}")]).is_none()
        }
        Err(_) => false,
    }
}

/// The program that listens there, as far as this user may see it.
pub fn who_listens(port: u16) -> Option<String> {
    if let Some(name) = output(
        "docker",
        &[
            "ps",
            "--filter",
            &format!("publish={port}"),
            "--format",
            "{{.Names}}",
        ],
    ) {
        return Some(format!("the container {}", name.lines().next()?));
    }
    if cfg!(windows) {
        let all = output("netstat", &["-ano", "-p", "TCP"])?;
        let end = format!(":{port}");
        let id = all.lines().find_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let [_, here, _, "LISTENING", id] = words.as_slice() else {
                return None;
            };
            here.ends_with(&end).then(|| (*id).to_owned())
        })?;
        let filter = format!("PID eq {id}");
        let row = output("tasklist", &["/FI", &filter, "/FO", "CSV", "/NH"])?;
        return row.split('"').nth(1).map(str::to_owned);
    }
    let at = format!("-iTCP:{port}");
    if let Some(found) = output("lsof", &["-nP", &at, "-sTCP:LISTEN", "-Fc"]) {
        return found
            .lines()
            .find_map(|line| line.strip_prefix('c'))
            .map(str::to_owned);
    }
    let found = output("ss", &["-Hltnp", &format!("sport = :{port}")])?;
    found.split('"').nth(1).map(str::to_owned)
}

/// As `America/Lima`, for the hour of the backup.
pub fn time_zone() -> String {
    let after = |path: &str| {
        path.split_once("zoneinfo/")
            .map(|(_, name)| name.to_owned())
    };
    let given = std::env::var("TZ").ok();
    let linked = || after(std::fs::canonicalize("/etc/localtime").ok()?.to_str()?);
    let written = || std::fs::read_to_string("/etc/timezone").ok();
    let on_windows = || {
        let hours = "[int][TimeZoneInfo]::Local.BaseUtcOffset.TotalHours";
        let hours: i32 = output("powershell", &["-NoProfile", "-Command", hours])?
            .parse()
            .ok()?;
        // Its names have the sign the other way round.
        Some(format!("Etc/GMT{:+}", -hours))
    };
    let found = match cfg!(windows) {
        true => given.or_else(on_windows),
        false => given.or_else(linked).or_else(written),
    };
    found
        .map(|name| name.trim().trim_start_matches(':').to_owned())
        .filter(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
        })
        .unwrap_or_else(|| "UTC".to_owned())
}

/// `1000:1000`. Nothing on Windows, where files in a container belong to nobody.
pub fn user() -> Option<String> {
    if cfg!(windows) {
        return None;
    }
    Some(format!(
        "{}:{}",
        output("id", &["-u"])?,
        output("id", &["-g"])?
    ))
}

pub fn has_selinux() -> bool {
    Path::new("/sys/fs/selinux/enforce").exists()
}

/// Opens a page, when somebody sits here. The page also stands in the terminal.
pub fn open(url: &str) {
    let set = |name: &str| std::env::var_os(name).is_some_and(|it| !it.is_empty());
    if set("SSH_CONNECTION") || set("CI") {
        return;
    }
    let (program, words): (&str, &[&str]) = if cfg!(windows) {
        ("rundll32", &["url.dll,FileProtocolHandler"])
    } else if cfg!(target_os = "macos") {
        ("open", &[])
    } else if set("DISPLAY") || set("WAYLAND_DISPLAY") {
        ("xdg-open", &[])
    } else {
        return;
    };
    let _ = Command::new(program)
        .args(words)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// 32 bytes as hex, so that no address and no file needs quotes around it.
// Deprecated for its key exchange, as in `crate::tls`.
#[expect(deprecated)]
pub fn password() -> Result<String, crate::Error> {
    let mut bytes = [0u8; 32];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| crate::Error::Config("this computer gives no random numbers".to_owned()))?;
    Ok(cairn_core::id::hex(&bytes))
}
