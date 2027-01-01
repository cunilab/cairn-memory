//! The services of the system that keep a direct server running: systemd, launchd or the Task Scheduler, each
//! for this user and without administrator rights. They start `cairn`, which knows the settings and the version
//! (`launch`), so an update changes no service.

use super::system;
use crate::{Error, create_private_dir, write_private};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const NAMES: [&str; 3] = ["server", "web", "backup"];

fn fail(text: impl Into<String>) -> Error {
    Error::Config(text.into())
}

/// What a service starts.
pub struct Start {
    /// This `cairn`.
    pub program: PathBuf,
    /// The folder `server` with the settings.
    pub folder: PathBuf,
    pub logs: PathBuf,
}

fn run(program: &str, words: &[&str]) -> Result<String, Error> {
    let output = Command::new(program)
        .args(words)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| fail(format!("cannot start {program}: {error}")))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    }
    let said = [output.stderr, output.stdout].concat();
    let said = String::from_utf8_lossy(&said);
    let words = words.first().unwrap_or(&"");
    let last = said.trim().lines().last().unwrap_or_default();
    Err(fail(format!("{program} {words}: {last}")))
}

fn write(path: &Path, text: &[u8]) -> Result<(), Error> {
    let folder = path.parent().unwrap_or(Path::new("."));
    create_private_dir(folder)
        .and_then(|()| write_private(path, text))
        .map_err(|error| fail(format!("cannot write {}: {error}", path.display())))
}

/// This system can keep a program running for this user.
pub fn are_possible() -> Result<(), Error> {
    if cfg!(any(windows, target_os = "macos")) {
        return Ok(());
    }
    run("systemctl", &["--user", "show-environment"])
        .map(drop)
        .map_err(|error| {
            fail(format!(
                "a server without Docker needs systemd for your user, and it doesn't answer here ({error}). Nothing was changed"
            ))
        })
}

/// They were written once, and not taken away since.
pub fn are_there() -> bool {
    if cfg!(windows) {
        return run("schtasks", &["/Query", "/TN", "\\Cairn\\server"]).is_ok();
    }
    let (folder, name) = match cfg!(target_os = "macos") {
        true => (agents(), "cairn.server.plist"),
        false => (units(), "cairn-server.service"),
    };
    folder.is_ok_and(|folder| folder.join(name).exists())
}

fn add_task(name: &str, start: &Start, text: &str) -> Result<(), Error> {
    let file = start.folder.join(format!("{name}.xml"));
    // The Task Scheduler wants UTF-16.
    let bytes: Vec<u8> = format!("\u{feff}{text}")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    write(&file, &bytes)?;
    let (task, path) = (format!("\\Cairn\\{name}"), file.to_string_lossy());
    let added = run("schtasks", &["/Create", "/F", "/TN", &task, "/XML", &path]);
    let _ = fs::remove_file(&file);
    added.map(drop)
}

/// Writes them and starts them again, with what the settings say now.
pub fn start(start: &Start) -> Result<(), Error> {
    create_private_dir(&start.logs)
        .map_err(|error| fail(format!("cannot make {}: {error}", start.logs.display())))?;
    if cfg!(windows) {
        stop(start)?;
        let user = who_am_i();
        for name in NAMES {
            // Only an administrator may keep it on without anybody signed in.
            add_task(name, start, &task(start, name, &user, true))
                .or_else(|_| add_task(name, start, &task(start, name, &user, false)))?;
            run("schtasks", &["/Run", "/TN", &format!("\\Cairn\\{name}")])?;
        }
    } else if cfg!(target_os = "macos") {
        for name in NAMES {
            let file = agents()?.join(format!("cairn.{name}.plist"));
            write(&file, plist(start, name).as_bytes())?;
            let file = file.to_string_lossy().into_owned();
            let label = format!("{}/cairn.{name}", domain());
            let _ = run("launchctl", &["bootout", &label]);
            // It needs a moment to forget the old one.
            let mut tries = 0;
            while let Err(error) = run("launchctl", &["bootstrap", &domain(), &file]) {
                tries += 1;
                if tries > 20 {
                    return Err(error);
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    } else {
        for name in NAMES {
            let file = units()?.join(format!("cairn-{name}.service"));
            write(&file, unit(start, name).as_bytes())?;
        }
        run("systemctl", &["--user", "daemon-reload"])?;
        for name in NAMES {
            let unit = format!("cairn-{name}.service");
            run("systemctl", &["--user", "enable", &unit])?;
            run("systemctl", &["--user", "restart", &unit])?;
        }
    }
    Ok(())
}

/// Ends them. They start again with the computer, unless `remove` takes them away.
pub fn stop(start: &Start) -> Result<(), Error> {
    if cfg!(windows) {
        for name in NAMES {
            let _ = run("schtasks", &["/End", "/TN", &format!("\\Cairn\\{name}")]);
        }
        // Ending a task ends its first program only.
        let script = "Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -and \
            $_.ProcessId -ne $PID -and $_.CommandLine.Contains($env:CAIRN_PART) } | \
            ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }";
        for part in [
            format!(
                "launch --folder {}",
                quoted(&start.folder.to_string_lossy())
            ),
            programs()?.to_string_lossy().into_owned(),
        ] {
            let _ = Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .env("CAIRN_PART", part)
                .stdin(Stdio::null())
                .status();
        }
    } else if cfg!(target_os = "macos") {
        for name in NAMES {
            let _ = run(
                "launchctl",
                &["bootout", &format!("{}/cairn.{name}", domain())],
            );
        }
    } else {
        for name in NAMES {
            let _ = run(
                "systemctl",
                &["--user", "stop", &format!("cairn-{name}.service")],
            );
        }
    }
    Ok(())
}

pub fn remove(start: &Start) -> Result<(), Error> {
    if cfg!(target_os = "linux") {
        for name in NAMES {
            let _ = run(
                "systemctl",
                &["--user", "disable", &format!("cairn-{name}.service")],
            );
        }
    }
    stop(start)?;
    for name in NAMES {
        if cfg!(windows) {
            let _ = run(
                "schtasks",
                &["/Delete", "/F", "/TN", &format!("\\Cairn\\{name}")],
            );
        } else if cfg!(target_os = "macos") {
            let _ = fs::remove_file(agents()?.join(format!("cairn.{name}.plist")));
        } else {
            let _ = fs::remove_file(units()?.join(format!("cairn-{name}.service")));
        }
    }
    if cfg!(target_os = "linux") {
        let _ = run("systemctl", &["--user", "daemon-reload"]);
    }
    Ok(())
}

/// The last lines of the server.
pub fn log(start: &Start) -> String {
    if cfg!(target_os = "linux") {
        let words = [
            "--user",
            "-u",
            "cairn-server",
            "-n",
            "30",
            "--no-pager",
            "-o",
            "cat",
        ];
        return run("journalctl", &words).unwrap_or_default();
    }
    let text = fs::read(start.logs.join("server.log")).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(30)..].join("\n")
}

/// Where a person finds all lines.
pub fn logs_are(logs: &Path) -> String {
    match cfg!(target_os = "linux") {
        true => "journalctl --user -u cairn-server".to_owned(),
        false => logs.display().to_string(),
    }
}

/// On Linux the services end with the last sign-out, unless the system lets them linger. Says the line that an
/// administrator runs once, when this user may not.
pub fn stay_on() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let user = system::output("id", &["-un"])?;
    let lingers = || {
        system::output("loginctl", &["show-user", &user, "-p", "Linger", "--value"])
            .is_some_and(|it| it == "yes")
    };
    if lingers() {
        return None;
    }
    // Some systems allow it for oneself.
    let _ = run("loginctl", &["--no-ask-password", "enable-linger", &user]);
    (!lingers()).then(|| format!("sudo loginctl enable-linger {user}"))
}

fn home() -> Result<PathBuf, Error> {
    crate::setup::home_dir()
}

fn from_env(name: &str, or: PathBuf) -> PathBuf {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or(or)
}

/// The programs of each version, in a folder of its own.
pub fn programs() -> Result<PathBuf, Error> {
    let home = home()?;
    Ok(if cfg!(windows) {
        from_env("LOCALAPPDATA", home.join("AppData").join("Local"))
            .join("cairn")
            .join("server")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Cairn")
    } else {
        from_env("XDG_DATA_HOME", home.join(".local/share")).join("cairn")
    })
}

pub fn logs() -> Result<PathBuf, Error> {
    let home = home()?;
    Ok(if cfg!(windows) {
        from_env("LOCALAPPDATA", home.join("AppData").join("Local"))
            .join("cairn")
            .join("logs")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Logs/Cairn")
    } else {
        // systemd keeps them.
        programs()?.join("logs")
    })
}

fn units() -> Result<PathBuf, Error> {
    Ok(from_env("XDG_CONFIG_HOME", home()?.join(".config")).join("systemd/user"))
}

fn agents() -> Result<PathBuf, Error> {
    Ok(home()?.join("Library/LaunchAgents"))
}

/// Of launchd: the desktop of this user, or without one the user alone.
fn domain() -> String {
    let id = system::output("id", &["-u"]).unwrap_or_default();
    let desktop = format!("gui/{id}");
    match run("launchctl", &["print", &desktop]) {
        Ok(_) => desktop,
        Err(_) => format!("user/{id}"),
    }
}

fn who_am_i() -> String {
    system::output("whoami", &[]).unwrap_or_default()
}

/// In a unit `%` starts a name of systemd and `$` a variable.
fn unit_word(text: &str) -> String {
    let text = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    format!("\"{text}\"")
}

fn unit(start: &Start, name: &str) -> String {
    format!(
        "# Written by `cairn up --direct`, again at each start.
[Unit]
Description=Cairn, {name}
StartLimitIntervalSec=0

[Service]
ExecStart={} launch --folder {} {name}
Environment=CAIRN_V2=1
Restart=always
RestartSec=2

[Install]
WantedBy=default.target
",
        unit_word(&start.program.to_string_lossy()),
        unit_word(&start.folder.to_string_lossy()),
    )
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn plist(start: &Start, name: &str) -> String {
    let program = start.program.to_string_lossy();
    let folder = start.folder.to_string_lossy();
    let words: String = [&*program, "launch", "--folder", &*folder, name]
        .iter()
        .map(|word| format!("    <string>{}</string>\n", xml(word)))
        .collect();
    let log = start.logs.join(format!("{name}.log"));
    let log = xml(&log.to_string_lossy());
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">
<!-- Written by `cairn up --direct`, again at each start. -->
<plist version=\"1.0\">
<dict>
  <key>Label</key>
  <string>cairn.{name}</string>
  <key>ProgramArguments</key>
  <array>
{words}  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>CAIRN_V2</key>
    <string>1</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"
    )
}

/// One word of a Windows command line. No path holds a quote there.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.trim_end_matches('\\'))
}

/// Starts without a window, and again after a minute when `cairn` itself ended. `always`: with the computer. Else when this
/// user signs in.
fn task(start: &Start, name: &str, user: &str, always: bool) -> String {
    let user = xml(user);
    let (trigger, token) = match always {
        true => (
            "<BootTrigger><Enabled>true</Enabled></BootTrigger>".to_owned(),
            "S4U",
        ),
        false => (
            format!("<LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger>"),
            "InteractiveToken",
        ),
    };
    let words = format!(
        "--headless {} launch --folder {} {name}",
        quoted(&start.program.to_string_lossy()),
        quoted(&start.folder.to_string_lossy())
    );
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">
  <RegistrationInfo><Description>Cairn, {name}. Written by cairn up --direct</Description></RegistrationInfo>
  <Triggers>{trigger}</Triggers>
  <Principals><Principal id=\"me\"><UserId>{user}</UserId><LogonType>{token}</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure><Interval>PT1M</Interval><Count>999</Count></RestartOnFailure>
    <StartWhenAvailable>true</StartWhenAvailable>
  </Settings>
  <Actions Context=\"me\"><Exec><Command>conhost.exe</Command><Arguments>{}</Arguments></Exec></Actions>
</Task>
",
        xml(&words),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn odd() -> Start {
        Start {
            program: "/home/a b/100% \"x\" & $y/cairn".into(),
            folder: "/home/a b/<server>".into(),
            logs: "/home/a b/logs".into(),
        }
    }

    #[test]
    fn a_path_stays_one_word() {
        let unit = unit(&odd(), "web");
        assert!(unit.contains(
            "ExecStart=\"/home/a b/100%% \\\"x\\\" & $$y/cairn\" launch --folder \"/home/a b/<server>\" web\n"
        ), "{unit}");
        let plist = plist(&odd(), "backup");
        assert!(
            plist.contains("<string>/home/a b/100% &quot;x&quot; &amp; $y/cairn</string>"),
            "{plist}"
        );
        assert!(plist.contains("<string>/home/a b/&lt;server&gt;</string>"));
        let windows = Start {
            program: "C:\\Users\\A & B\\cairn.exe".into(),
            folder: "C:\\Users\\A & B\\server".into(),
            logs: "C:\\x".into(),
        };
        let always = task(&windows, "server", "PC\\a", true);
        assert!(always.contains("BootTrigger") && always.contains(">S4U<"));
        let task = task(&windows, "server", "PC\\a", false);
        assert!(task.contains(
            "<Arguments>--headless &quot;C:\\Users\\A &amp; B\\cairn.exe&quot; launch --folder &quot;C:\\Users\\A &amp; B\\server&quot; server</Arguments>"
        ), "{task}");
    }
}
