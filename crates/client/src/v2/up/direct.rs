//! Cairn without Docker: the same programs, started by the system, with a PostgreSQL that is already there.

use super::database::{self, Tools};
use super::services::{self, Start};
use super::settings::{FILE, Folder, Settings};
use super::{Options, Way, computer, system};
use crate::{Error, create_private_dir, update};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What the app was built for.
const NODE: u32 = 24;

pub struct Direct {
    pub folder: Folder,
}

fn fail(text: impl Into<String>) -> Error {
    Error::Config(text.into())
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The folder of one version: `cairn-server`, `web` and `model`. A service doesn't see what your terminal sets,
/// such as `XDG_DATA_HOME`, so the settings say where it was.
fn programs(settings: &Settings) -> Result<PathBuf, Error> {
    let all = match settings.get("CAIRN_PROGRAMS") {
        Some(folder) => folder.into(),
        None => services::programs()?,
    };
    Ok(all.join(settings.get("CAIRN_VERSION").unwrap_or_default()))
}

fn start_of(folder: &Folder) -> Result<Start, Error> {
    Ok(Start {
        program: std::env::current_exe().map_err(|error| fail(error.to_string()))?,
        folder: folder.0.clone(),
        logs: services::logs()?,
    })
}

/// What each of the three is started with.
fn program(settings: &Settings, folder: &Folder, name: &str) -> Result<Command, Error> {
    let programs = programs(settings)?;
    let port = |name| settings.get(name).unwrap_or_default();
    if name == "web" {
        let web = programs.join("web");
        let mut command = Command::new(settings.get("CAIRN_NODE").unwrap_or("node"));
        command
            .arg(web.join("server.js"))
            .current_dir(&web)
            .env("NODE_ENV", "production")
            .env("NEXT_TELEMETRY_DISABLED", "1")
            .env("HOSTNAME", "127.0.0.1")
            .env("PORT", port("CAIRN_PORT_APP"))
            .env("CAIRN_API_URL", super::local(settings));
        return Ok(command);
    }
    let mut command = Command::new(programs.join(exe("cairn-server")));
    command
        .current_dir(&programs)
        .env("CAIRN_V2", "1")
        .env("CAIRN_BACKUPS", folder.file("backups"))
        .env("CAIRN_FILES", folder.file("files"))
        .env("CAIRN_EMBEDDING_MODEL_DIR", programs.join("model"));
    for (to, from) in [
        ("CAIRN_DATABASE_URL", "CAIRN_DATABASE_URL"),
        ("CAIRN_APP_DB_PASSWORD", "CAIRN_APP_DB_PASSWORD"),
        ("CAIRN_JOBS_DB_PASSWORD", "CAIRN_JOBS_DB_PASSWORD"),
        ("CAIRN_TIME_ZONE", "CAIRN_TIME_ZONE"),
        ("CAIRN_PUBLIC_URL", "CAIRN_PUBLIC_URL"),
        ("CAIRN_BACKUP_TO", "CAIRN_BACKUP_TO"),
        ("CAIRN_PG_TOOLS", "CAIRN_PG_FOLDER"),
    ] {
        match settings.get(from) {
            Some(value) => command.env(to, value),
            None => command.env_remove(to),
        };
    }
    match name {
        "server" => {
            command.args([
                "--bind",
                &format!("127.0.0.1:{}", port("CAIRN_PORT_SERVER")),
            ]);
        }
        "backup" => {
            command.args(["backup", "--nightly"]);
        }
        _ => {}
    }
    Ok(command)
}

/// `cairn launch`: what a service of the system starts. The settings say which version.
pub fn launch(words: &[String]) -> Result<(), Error> {
    let [_, folder, name] = words else {
        return Err(Error::Input(
            "only the services of Cairn use this".to_owned(),
        ));
    };
    let folder = Folder(folder.into());
    let settings = Settings::read(&folder)?
        .ok_or_else(|| fail(format!("no settings in {}", folder.0.display())))?;
    let mut command = program(&settings, &folder, name)?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // It takes the place of this program, so the system watches the right one.
        Err(fail(format!("cannot start {name}: {}", command.exec())))
    }
    // The Task Scheduler hears nothing of a program that ended, so this one stays and starts it again.
    #[cfg(not(unix))]
    {
        use std::io::Write;
        loop {
            let file = services::logs()?.join(format!("{name}.log"));
            // One older file is enough to see what happened.
            if fs::metadata(&file).is_ok_and(|meta| meta.len() > 10 << 20) {
                let _ = fs::rename(&file, file.with_extension("old.log"));
            }
            let open = || fs::OpenOptions::new().create(true).append(true).open(&file);
            let (Ok(mut log), Ok(out), Ok(err)) = (open(), open(), open()) else {
                return Err(fail(format!("cannot write {}", file.display())));
            };
            let ended = command
                .stdin(Stdio::null())
                .stdout(out)
                .stderr(err)
                .status();
            let said = match ended {
                Ok(status) => format!("{name} ended: {status}"),
                Err(error) => format!("cannot start {name}: {error}"),
            };
            let _ = writeln!(log, "{said}. It starts again");
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    }
}

/// Node.js as it is now. A later one on the path isn't taken by surprise.
fn node() -> Result<String, Error> {
    let path = crate::setup::which("node").map(|path| path.to_string_lossy().into_owned());
    let version = path
        .as_deref()
        .and_then(|path| system::output(path, &["--version"]));
    let major: Option<u32> = version
        .as_deref()
        .and_then(|said| said.trim_start_matches('v').split('.').next()?.parse().ok());
    match (path, major) {
        (Some(path), Some(major)) if major >= NODE => {
            println!("Node.js {major}: found");
            Ok(path)
        }
        (_, found) => {
            let is = found.map_or("is missing".to_owned(), |it| format!("{it} is too old"));
            Err(fail(format!(
                "Node.js {is}, the app needs {NODE} or newer. {} Nothing was changed",
                database::install_line("node")
            )))
        }
    }
}

/// Puts one file of the release where it belongs. `tar` is part of each of the three systems.
fn unpack(body: &[u8], name: &str, to: &Path) -> Result<(), Error> {
    let file = to.with_extension("tar.gz");
    create_private_dir(to)
        .and_then(|()| fs::write(&file, body))
        .map_err(|error| fail(format!("cannot write {}: {error}", file.display())))?;
    let done = Command::new("tar")
        .arg("-xzf")
        .arg(&file)
        .arg("-C")
        .arg(to)
        .stdin(Stdio::null())
        .output();
    let _ = fs::remove_file(&file);
    match done {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(fail(format!(
            "cannot unpack {name}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))),
        Err(error) => Err(fail(format!("cannot start tar: {error}"))),
    }
}

impl Direct {
    fn load_programs(&self, settings: &Settings) -> Result<(), Error> {
        let to = programs(settings)?;
        if to.join("complete").exists() {
            return Ok(());
        }
        let server = format!("cairn-server-{}", update::server_target()?);
        let names = [&*server, "cairn-web.tar.gz", "cairn-model.tar.gz"];
        println!("Loading the server, the app and the search model");
        let bodies = update::load_of_this_version(&names)?;
        println!("Checksum matches");
        // A folder of a version is there when it is whole.
        let part = to.with_extension("part");
        let _ = fs::remove_dir_all(&part);
        create_private_dir(&part)
            .map_err(|error| fail(format!("cannot make {}: {error}", part.display())))?;
        let program = part.join(exe("cairn-server"));
        fs::write(&program, &bodies[0])
            .map_err(|error| fail(format!("cannot write {}: {error}", program.display())))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&program, fs::Permissions::from_mode(0o700));
        }
        unpack(&bodies[1], names[1], &part.join("web"))?;
        unpack(&bodies[2], names[2], &part.join("model"))?;
        if system::output(&program.to_string_lossy(), &["--version"]).is_none() {
            let _ = fs::remove_dir_all(&part);
            return Err(fail(
                "the server of Cairn doesn't run on this system. On Linux it needs glibc 2.39 or newer. Docker works on older ones. Nothing was changed",
            ));
        }
        fs::write(part.join("complete"), "")
            .and_then(|()| fs::rename(&part, &to))
            .map_err(|error| fail(format!("cannot make {}: {error}", to.display())))
    }

    /// Two versions are enough: this one and the one before.
    fn forget_older(&self, keep: &[&str]) {
        let Ok(folder) = services::programs() else {
            return;
        };
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if update::parse_version(&name).is_some() && !keep.contains(&&*name) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

impl Way for Direct {
    fn files(&self) -> &'static [&'static str] {
        &[FILE]
    }

    fn check(&self, settings: &mut Settings, options: &Options, _new: bool) -> Result<(), Error> {
        // Where a database is known already, asking it says more.
        let here = options.database_url.is_none() && settings.get("CAIRN_DATABASE_URL").is_none();
        let programs = database::find_here(here)?;
        if here {
            database::runs(&programs)?;
        }
        println!("PostgreSQL {}: found", programs.major);
        settings.set("CAIRN_PG_FOLDER", programs.folder.display());
        settings.set("CAIRN_PROGRAMS", services::programs()?.display());
        settings.set("CAIRN_NODE", node()?);
        services::are_possible()?;
        for folder in ["backups", "files"] {
            let path = self.folder.file(folder);
            create_private_dir(&path)
                .map_err(|error| fail(format!("cannot make {}: {error}", path.display())))?;
        }
        Ok(())
    }

    fn ports(&self, settings: &Settings) -> Vec<(u16, &'static str)> {
        super::own_ports(settings)
    }

    fn is_ours(&self, _port: u16) -> bool {
        services::are_there()
    }

    fn load(&self, settings: &mut Settings, options: &Options, to: &Folder) -> Result<(), Error> {
        let tools = Tools::Here(settings.get("CAIRN_PG_FOLDER").unwrap_or_default().into());
        database::prepare(&tools, &self.folder, settings, options)?;
        self.load_programs(settings)?;
        settings.write(to)
    }

    fn start(&self, settings: &Settings) -> Result<(), Error> {
        services::start(&start_of(&self.folder)?)?;
        computer::wait_for(&super::local(settings))?;
        computer::wait_for_page(&format!(
            "http://127.0.0.1:{}/",
            super::own_ports(settings)[0].0
        ))
    }

    fn stop(&self, _settings: &Settings) -> Result<(), Error> {
        services::stop(&start_of(&self.folder)?)
    }

    fn take_down(&self, _settings: &Settings) -> Result<(), Error> {
        services::remove(&start_of(&self.folder)?)
    }

    fn leave(&self, _settings: &Settings) -> Result<(), Error> {
        Ok(())
    }

    fn settled(&self, settings: &Settings, was: Option<&str>) {
        let now = settings.get("CAIRN_VERSION").unwrap_or_default();
        self.forget_older(&[now, was.unwrap_or(now)]);
        if let Some(line) = services::stay_on() {
            println!(
                "Cairn runs while you are signed in. So that it also runs without you, an administrator runs this once:\n{line}"
            );
        }
    }

    fn command(&self, settings: &Settings, _from: &Folder, words: &[&str]) -> Result<Value, Error> {
        let output = program(settings, &self.folder, "")?
            .args(words)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| fail(format!("cannot start cairn-server: {error}")))?;
        if !output.status.success() {
            let said = String::from_utf8_lossy(&output.stderr);
            return Err(fail(
                said.trim().lines().last().unwrap_or("cairn-server failed"),
            ));
        }
        let said = String::from_utf8_lossy(&output.stdout);
        let line = said.trim().lines().last().unwrap_or_default();
        serde_json::from_str(line).map_err(|_| fail(format!("the server said {line:?}")))
    }

    fn backup_at(&self, name: &str) -> String {
        self.folder.file("backups").join(name).display().to_string()
    }

    fn log(&self, _settings: &Settings) -> String {
        start_of(&self.folder)
            .map(|start| services::log(&start))
            .unwrap_or_default()
    }

    fn logs_are(&self, _settings: &Settings) -> String {
        services::logs()
            .map(|logs| services::logs_are(&logs))
            .unwrap_or_default()
    }

    fn door_log(&self, _settings: &Settings) -> String {
        String::new()
    }

    fn names(&self, _settings: &Settings) -> String {
        services::NAMES.join(", ")
    }
}
