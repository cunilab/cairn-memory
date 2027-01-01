//! Cairn in containers, started by Docker Compose.

use super::compose::{self, Images, SERVER, WEB};
use super::database::{self, Tools};
use super::settings::{FILE, Folder, Settings};
use super::{Options, Way, computer, system};
use crate::{Error, create_private_dir};
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const COMPOSE: &str = "compose.yaml";
const CADDYFILE: &str = "Caddyfile";

pub struct Docker {
    pub folder: Folder,
}

/// A server of 0.1 that its owner started with a file of their own.
struct Older {
    project: String,
    folder: String,
    files: String,
}

fn fail(text: impl Into<String>) -> Error {
    Error::Config(text.into())
}

/// The last lines of what a program said, without the steps that Compose counts.
fn end(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let step = |line: &str| {
        ["Container ", "Network ", "Volume "]
            .iter()
            .any(|what| line.starts_with(what))
    };
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !step(line))
        .collect();
    lines[lines.len().saturating_sub(4)..].join("\n")
}

fn docker(words: &[&str]) -> Result<String, Error> {
    let output = Command::new("docker")
        .args(words)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| fail(format!("cannot start docker: {error}")))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        Err(fail(format!(
            "docker {}: {}",
            words.first().unwrap_or(&""),
            end(&output.stderr)
        )))
    }
}

/// Docker is here, runs, and this user may use it.
fn is_ready() -> Result<(), Error> {
    let found = Command::new("docker")
        .args(["version", "--format", "{{.Server.Version}}"])
        .stdin(Stdio::null())
        .output();
    let output = found.map_err(|_| {
        fail("Docker is missing. Install it from https://docs.docker.com/engine/install/ and paste the line again, or add --direct for a server without Docker")
    })?;
    if !output.status.success() {
        let said = end(&output.stderr);
        return Err(fail(if said.contains("permission denied") {
            "your user may not use Docker. Add yourself to the group `docker`, sign in again, and paste the line again".to_owned()
        } else {
            format!("Docker isn't running. Start it, then paste the line again. It said: {said}")
        }));
    }
    let version = docker(&["compose", "version", "--short"]).unwrap_or_default();
    let major: u32 = version
        .trim_start_matches('v')
        .split('.')
        .next()
        .and_then(|major| major.parse().ok())
        .unwrap_or_default();
    if major < 2 {
        return Err(fail(
            "Docker Compose 2 is missing. It comes with Docker Desktop, and on Linux as the package docker-compose-plugin",
        ));
    }
    Ok(())
}

/// What the containers of a project were started with.
fn environment_of(project: &str, service: Option<&str>) -> Vec<(String, String)> {
    let label = |name: &str, value: &str| format!("label=com.docker.compose.{name}={value}");
    let mut filters = vec!["--filter".to_owned(), label("project", project)];
    if let Some(service) = service {
        filters.extend(["--filter".to_owned(), label("service", service)]);
    }
    let filters: Vec<&str> = filters.iter().map(String::as_str).collect();
    let ids = docker(&[&["ps", "-a", "-q"], &filters[..]].concat()).unwrap_or_default();
    let ids: Vec<&str> = ids.lines().collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let format = [
        "inspect",
        "--format",
        "{{range .Config.Env}}{{println .}}{{end}}",
    ];
    docker(&[&format, &ids[..]].concat())
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// The names in `$NAME` and `${NAME:?…}`. `$$` is a dollar sign.
fn variables(text: &str) -> Vec<&str> {
    let text: Vec<&str> = text.split("$$").collect();
    text.iter()
        .flat_map(|part| part.split('$').skip(1))
        .filter_map(|after| {
            let after = after.strip_prefix('{').unwrap_or(after);
            let end = after
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(after.len());
            (end > 0).then(|| &after[..end])
        })
        .collect()
}

impl Docker {
    fn compose(&self, settings: &Settings, from: &Folder) -> Command {
        let mut command = Command::new("docker");
        command.arg("compose");
        match settings.get("CAIRN_BESIDE") {
            Some(project) => {
                let folder = settings.get("CAIRN_BESIDE_FOLDER").unwrap_or(".");
                command.args(["-p", project, "--project-directory", folder]);
                for file in settings
                    .get("CAIRN_BESIDE_FILES")
                    .unwrap_or_default()
                    .split(',')
                {
                    command.args(["-f", file]);
                }
            }
            None => {
                command
                    .args(["-p", "cairn", "--project-directory"])
                    .arg(&self.folder.0);
            }
        }
        // Without it, a server of 0.1 is as its owner wrote it.
        if from.file(COMPOSE).exists() || settings.get("CAIRN_BESIDE").is_none() {
            command.arg("-f").arg(from.file(COMPOSE));
        }
        // What stands in the environment wins over each `.env`, so this is right whichever files are read.
        command.envs(&settings.0).stdin(Stdio::null());
        command
    }

    fn run(&self, settings: &Settings, from: &Folder, words: &[&str]) -> Result<String, Error> {
        let output = self
            .compose(settings, from)
            .args(words)
            .output()
            .map_err(|error| fail(format!("cannot start docker: {error}")))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            Err(fail(end(&output.stderr)))
        }
    }

    fn service<'a>(settings: &'a Settings, name: &'a str) -> &'a str {
        let (key, or) = match name {
            "server" => ("CAIRN_BESIDE_SERVER", name),
            "web" => ("CAIRN_BESIDE_WEB", name),
            _ => return name,
        };
        settings.get(key).unwrap_or(or)
    }

    /// `healthy`, `starting`, `unhealthy`, or how the container ended.
    fn state(&self, settings: &Settings, service: &str) -> Option<String> {
        let words = ["ps", "-a", "-q", service];
        let id = self.run(settings, &self.folder, &words).ok()?;
        let id = id.lines().next()?;
        let format = "{{if .State.Health}}{{.State.Health.Status}}{{else}}{{.State.Status}}{{end}}";
        docker(&["inspect", "--format", format, id]).ok()
    }

    /// A server of 0.1 in Docker Compose, when one is here. Its file stays as it is.
    fn older() -> Result<Option<Older>, Error> {
        let filter = "label=com.docker.compose.project";
        let ids = docker(&["ps", "-a", "-q", "--filter", filter])?;
        let ids: Vec<&str> = ids.lines().collect();
        if ids.is_empty() {
            return Ok(None);
        }
        let all: Value = serde_json::from_str(&docker(&[&["inspect"], &ids[..]].concat())?)
            .map_err(|error| fail(format!("docker inspect: {error}")))?;
        for container in all.as_array().into_iter().flatten() {
            let config = &container["Config"];
            let label = |name: &str| {
                let name = format!("com.docker.compose.{name}");
                config["Labels"][&name].as_str().map(str::to_owned)
            };
            let image = config["Image"].as_str().unwrap_or_default();
            if !image.starts_with(SERVER) || label("project").as_deref() == Some("cairn") {
                continue;
            }
            let (Some(project), Some(folder), Some(files)) = (
                label("project"),
                label("project.working_dir"),
                label("project.config_files"),
            ) else {
                continue;
            };
            return Ok(Some(Older {
                project,
                folder,
                files,
            }));
        }
        Ok(None)
    }

    /// What the older file says, after all its variables: which of its programs are Cairn's, and the database.
    fn take_over(&self, older: &Older, settings: &mut Settings) -> Result<Vec<String>, Error> {
        settings.set("CAIRN_BESIDE", &older.project);
        settings.set("CAIRN_BESIDE_FOLDER", &older.folder);
        settings.set("CAIRN_BESIDE_FILES", &older.files);
        let missing = older
            .files
            .split(',')
            .find(|file| !Path::new(file).exists());
        if let Some(file) = missing {
            return Err(fail(format!(
                "Cairn 0.1 runs here, started from {file}, and that file is gone. Put it back, or name its \
                 database with --database-url"
            )));
        }
        self.fill_in(older, settings);
        let mut command = Command::new("docker");
        command
            .args(["compose", "-p", &older.project])
            .args(["--project-directory", &older.folder]);
        for file in older.files.split(',') {
            command.args(["-f", file]);
        }
        let output = command
            .args(["config", "--format", "json"])
            .envs(&settings.0)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| fail(format!("cannot start docker: {error}")))?;
        let model: Value = serde_json::from_slice(&output.stdout).map_err(|_| {
            fail(format!(
                "Docker Compose can't read {}: {}",
                older.files,
                end(&output.stderr)
            ))
        })?;
        let empty = Default::default();
        let services = model["services"].as_object().unwrap_or(&empty);
        let of = |image: &str| {
            services.iter().find(|(_, service)| {
                service["image"]
                    .as_str()
                    .is_some_and(|it| it.starts_with(image))
            })
        };
        let (name, server) = of(SERVER).ok_or_else(|| {
            fail(format!(
                "{} doesn't name the image {SERVER} any more",
                older.files
            ))
        })?;
        settings.set("CAIRN_BESIDE_SERVER", name);
        if let Some((name, _)) = of(WEB) {
            settings.set("CAIRN_BESIDE_WEB", name);
        }
        let given = &server["environment"];
        // A password that came from the shell when it was started isn't in any file.
        let running = || {
            let known = environment_of(&older.project, Some(name));
            let url =
                |(key, value): (String, String)| (key == "CAIRN_DATABASE_URL").then_some(value);
            known.into_iter().find_map(url)
        };
        let url = given["CAIRN_DATABASE_URL"]
            .as_str()
            .filter(|url| !url.contains(":@"))
            .map(str::to_owned)
            .or_else(running)
            .ok_or_else(|| {
                fail("the running server doesn't say where its database is: name it with --database-url")
            })?;
        settings.set("CAIRN_DATABASE_URL", url);
        if let Some(url) = given["CAIRN_PUBLIC_URL"].as_str() {
            settings.set("CAIRN_BESIDE_URL", url.trim_end_matches('/'));
        }
        let ports = server["ports"].as_array().into_iter().flatten();
        let port = ports
            .filter(|port| port["target"] == 3111)
            .find_map(|port| port["published"].as_str());
        settings.set("CAIRN_PORT_SERVER", port.unwrap_or_default());
        let networks = server["networks"].as_object().into_iter().flatten();
        Ok(networks.map(|(name, _)| name.clone()).collect())
    }

    /// Values that the older file takes from the shell: somebody typed them when they started it. The running
    /// containers still know them, and from now on `.env` does.
    fn fill_in(&self, older: &Older, settings: &mut Settings) {
        let of_folder = Folder(Path::new(&older.folder).to_owned());
        let written = Settings::read(&of_folder)
            .ok()
            .flatten()
            .unwrap_or_default();
        let running = environment_of(&older.project, None);
        for file in older.files.split(',') {
            let text = std::fs::read_to_string(file).unwrap_or_default();
            for name in variables(&text) {
                if std::env::var_os(name).is_some() || written.get(name).is_some() {
                    continue;
                }
                if let Some((_, value)) = running.iter().find(|(known, _)| known == name) {
                    settings.set(name, value);
                }
            }
        }
    }

    /// A database keeps the password of its first start. When the settings were lost since then, it gets the
    /// new one from inside, where no password is asked for.
    fn give_password(&self, settings: &Settings) -> Result<(), Error> {
        if docker(&["volume", "inspect", "cairn_db"]).is_err() {
            return Ok(());
        }
        let wait = ["up", "-d", "--no-build", "--wait", "db"];
        self.run(settings, &self.folder, &wait)?;
        let password = settings.get("POSTGRES_PASSWORD").unwrap_or_default();
        let set = format!("ALTER ROLE cairn PASSWORD '{password}'");
        let psql = [
            "exec", "-T", "db", "psql", "-U", "cairn", "-d", "cairn", "-q", "-c", &set,
        ];
        self.run(settings, &self.folder, &psql).map(drop)
    }

    fn write_files(
        &self,
        settings: &Settings,
        images: &Images,
        networks: &[String],
        to: &Folder,
    ) -> Result<(), Error> {
        let text = match settings.get("CAIRN_BESIDE") {
            Some(_) => {
                compose::beside(settings, images, &self.folder.0.to_string_lossy(), networks)
            }
            None => compose::own(settings, images),
        };
        to.write(COMPOSE, &text)?;
        match settings.get("CAIRN_DOMAIN") {
            Some(domain) => to.write(CADDYFILE, &compose::caddyfile(domain))?,
            None => to.drop(CADDYFILE)?,
        }
        settings.write(to)
    }
}

impl Way for Docker {
    fn files(&self) -> &'static [&'static str] {
        &[FILE, COMPOSE, CADDYFILE]
    }

    fn check(&self, settings: &mut Settings, options: &Options, new: bool) -> Result<(), Error> {
        is_ready()?;
        if new
            && options.database_url.is_none()
            && let Some(older) = Self::older()?
        {
            let networks = self.take_over(&older, settings)?;
            settings.set("CAIRN_BESIDE_NETWORKS", networks.join(","));
        }
        let rootless = docker(&["info", "--format", "{{.SecurityOptions}}"])
            .is_ok_and(|options| options.contains("rootless"));
        // In a rootless Docker, root in a container is the person who runs it.
        match if rootless {
            Some("0:0".to_owned())
        } else {
            system::user()
        } {
            Some(user) => settings.set("CAIRN_USER", user),
            None => settings.set("CAIRN_USER", ""),
        }
        if system::has_selinux() {
            settings.set("CAIRN_SELINUX", "1");
        }
        for folder in ["backups", "files"] {
            let path = self.folder.file(folder);
            create_private_dir(&path)
                .map_err(|error| fail(format!("cannot make {}: {error}", path.display())))?;
        }
        Ok(())
    }

    fn ports(&self, settings: &Settings) -> Vec<(u16, &'static str)> {
        if settings.get("CAIRN_BESIDE").is_some() {
            return Vec::new();
        }
        let mut ports = super::own_ports(settings);
        if settings.get("CAIRN_DOMAIN").is_some() {
            ports.extend([(80, ""), (443, "")]);
        }
        ports
    }

    /// Everything that the new version needs, while the old one still runs.
    fn is_ours(&self, port: u16) -> bool {
        let port = format!("publish={port}");
        let ours = "label=com.docker.compose.project=cairn";
        docker(&["ps", "-q", "--filter", ours, "--filter", &port]).is_ok_and(|ids| !ids.is_empty())
    }

    fn load(&self, settings: &mut Settings, options: &Options, to: &Folder) -> Result<(), Error> {
        let images = Images::of_this_version();
        for image in images.all(settings) {
            if docker(&["image", "inspect", "--format", "{{.Id}}", &image]).is_ok() {
                continue;
            }
            println!("Loading {image}");
            let loaded = Command::new("docker")
                .args(["pull", "--quiet", &image])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .output()
                .map_err(|error| fail(format!("cannot start docker: {error}")))?;
            if !loaded.status.success() {
                return Err(fail(format!(
                    "cannot load {image}. Nothing was changed. {}",
                    end(&loaded.stderr)
                )));
            }
        }
        super::passwords(settings)?;
        let other = options.database_url.is_some()
            || settings.get("CAIRN_DATABASE_URL").is_some()
                && settings.get("CAIRN_BESIDE").is_none();
        if other {
            let tools = Tools::Image(images.server.clone());
            database::prepare(&tools, &self.folder, settings, options)?;
        } else if settings.get("CAIRN_DATABASE_URL").is_none() {
            super::secret(settings, "POSTGRES_PASSWORD")?;
        }
        let networks = settings.get("CAIRN_BESIDE_NETWORKS").unwrap_or_default();
        let networks: Vec<String> = networks
            .split(',')
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect();
        self.write_files(settings, &images, &networks, to)
    }

    fn start(&self, settings: &Settings) -> Result<(), Error> {
        let mut words = vec!["up", "-d", "--no-build"];
        // In somebody's own file there may be more than it names.
        if settings.get("CAIRN_BESIDE").is_none() {
            words.push("--remove-orphans");
        }
        if settings.get("CAIRN_DATABASE_URL").is_none() {
            self.give_password(settings)?;
        }
        self.run(settings, &self.folder, &words)?;
        let begun = Instant::now();
        for name in ["server", "web"] {
            let service = Self::service(settings, name);
            if settings.get("CAIRN_BESIDE").is_some()
                && name == "web"
                && settings.get("CAIRN_BESIDE_WEB").is_none()
            {
                continue;
            }
            let since = Instant::now();
            loop {
                match self.state(settings, service).as_deref() {
                    Some("healthy") => break,
                    // A server of 0.1 has no test of its own. One that can't start ends within seconds.
                    Some("running") if since.elapsed() > Duration::from_secs(5) => break,
                    Some("running") => std::thread::sleep(Duration::from_millis(500)),
                    Some("exited" | "dead") if since.elapsed() > Duration::from_secs(5) => {
                        return Err(fail(format!("{service} ended right after its start")));
                    }
                    _ if begun.elapsed() > computer::patience() => {
                        return Err(fail(format!("{service} doesn't answer")));
                    }
                    _ => std::thread::sleep(Duration::from_millis(500)),
                }
            }
        }
        Ok(())
    }

    fn stop(&self, settings: &Settings) -> Result<(), Error> {
        let (server, web) = (
            Self::service(settings, "server"),
            Self::service(settings, "web"),
        );
        let backup = match settings.get("CAIRN_BESIDE") {
            Some(_) => "cairn-backup",
            None => "backup",
        };
        self.run(settings, &self.folder, &["stop", server, web, backup])
            .map(drop)
    }

    fn take_down(&self, settings: &Settings) -> Result<(), Error> {
        // Never with `-v`: the volume is the database.
        self.run(settings, &self.folder, &["down"]).map(drop)
    }

    fn settled(&self, _settings: &Settings, _was: Option<&str>) {}

    fn leave(&self, settings: &Settings) -> Result<(), Error> {
        if settings.get("CAIRN_BESIDE").is_none() {
            return Ok(());
        }
        self.run(settings, &self.folder, &["rm", "-sf", "cairn-backup"])
            .map(drop)
    }

    fn backup_at(&self, name: &str) -> String {
        format!("/backups/{name}")
    }

    fn command(&self, settings: &Settings, from: &Folder, words: &[&str]) -> Result<Value, Error> {
        let service = match settings.get("CAIRN_BESIDE") {
            Some(_) => "cairn-backup",
            None => "backup",
        };
        let run = [
            &["run", "--rm", "--no-deps", "-T", service, "cairn-server"],
            words,
        ]
        .concat();
        let said = self.run(settings, from, &run)?;
        let line = said.lines().last().unwrap_or_default();
        serde_json::from_str(line).map_err(|_| fail(format!("the server said {line:?}")))
    }

    fn log(&self, settings: &Settings) -> String {
        let server = Self::service(settings, "server");
        let words = [
            "logs",
            "--no-color",
            "--no-log-prefix",
            "--tail",
            "30",
            server,
        ];
        self.run(settings, &self.folder, &words).unwrap_or_default()
    }

    fn logs_are(&self, settings: &Settings) -> String {
        let project = settings.get("CAIRN_BESIDE").unwrap_or("cairn");
        format!(
            "docker logs {project}-{}-1",
            Self::service(settings, "server")
        )
    }

    fn door_log(&self, settings: &Settings) -> String {
        let words = [
            "logs",
            "--no-color",
            "--no-log-prefix",
            "--tail",
            "200",
            "caddy",
        ];
        let text = self.run(settings, &self.folder, &words).unwrap_or_default();
        text.lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|line| line["level"] == "error")
            .filter_map(|line| line["error"].as_str().map(str::to_owned))
            .next_back()
            .unwrap_or_default()
    }

    fn names(&self, settings: &Settings) -> String {
        let mut names = vec![];
        if settings.get("CAIRN_DATABASE_URL").is_none() {
            names.push("db");
        }
        names.extend(["server", "web", "backup"]);
        if settings.get("CAIRN_DOMAIN").is_some() {
            names.push("caddy");
        }
        names.join(", ")
    }
}
