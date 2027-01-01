//! `cairn up`: starts the server of Cairn on this computer, goes on where it stopped, and updates it.
//!
//! An update never leaves a broken server behind. The files of the new version are made in `next` while the
//! old one runs, those of the old one wait in `before` until the new one was tried, and a backup was made and
//! tested in between.

mod compose;
mod computer;
mod database;
mod direct;
mod docker;
mod options;
mod services;
mod settings;
mod system;

pub use direct::launch;
pub use options::{HELP, Options};

use crate::Error;
use crate::update::{VERSION, parse_version};
use options::{Call, Runs};
use serde_json::{Value, json};
use settings::{Folder, Settings};

/// How Cairn runs here: in containers, or as services of the system.
trait Way {
    /// What an update changes, in the folder `server`.
    fn files(&self) -> &'static [&'static str];
    /// Everything that it needs is here. Changes nothing but `settings`, and makes empty folders.
    fn check(&self, settings: &mut Settings, options: &Options, new: bool) -> Result<(), Error>;
    /// Those that must be free, with the option that chooses another.
    fn ports(&self, settings: &Settings) -> Vec<(u16, &'static str)>;
    /// Cairn itself runs there already, also when its settings were lost.
    fn is_ours(&self, port: u16) -> bool;
    /// Loads the programs of this version and writes its files to a folder. The old version runs on.
    /// It may make a database, and says then in `settings` where it is.
    fn load(&self, settings: &mut Settings, options: &Options, to: &Folder) -> Result<(), Error>;
    /// Starts what the files say, and waits until it answers.
    fn start(&self, settings: &Settings) -> Result<(), Error>;
    fn stop(&self, settings: &Settings) -> Result<(), Error>;
    /// Takes the programs away, and leaves all data.
    fn take_down(&self, settings: &Settings) -> Result<(), Error>;
    /// Takes away what the old version doesn't know.
    fn leave(&self, settings: &Settings) -> Result<(), Error>;
    /// The new version runs and was tried. `was` is the one before.
    fn settled(&self, settings: &Settings, was: Option<&str>);
    /// Runs one command of `cairn-server` with the files of a folder.
    fn command(&self, settings: &Settings, from: &Folder, words: &[&str]) -> Result<Value, Error>;
    /// Where a command finds a backup.
    fn backup_at(&self, name: &str) -> String;
    /// The last 30 lines of the server.
    fn log(&self, settings: &Settings) -> String;
    /// Where a person finds all of them.
    fn logs_are(&self, settings: &Settings) -> String;
    /// Why there is no certificate.
    fn door_log(&self, settings: &Settings) -> String;
    /// What runs now.
    fn names(&self, settings: &Settings) -> String;
}

fn own_ports(settings: &Settings) -> Vec<(u16, &'static str)> {
    let port = |name: &str, or: u16| {
        settings
            .get(name)
            .and_then(|it| it.parse().ok())
            .unwrap_or(or)
    };
    vec![
        (port("CAIRN_PORT_APP", 3000), "--port-app"),
        (port("CAIRN_PORT_SERVER", 3111), "--port-server"),
    ]
}

pub fn run(words: &[String]) -> Result<(), Error> {
    let options = Options::parse(words)?;
    let folder = Folder::find()?;
    let kept = Settings::read(&folder)?;
    let version = kept.as_ref().and_then(|it| it.get("CAIRN_VERSION"));
    if let Some(version) = version.filter(|it| parse_version(it) > parse_version(VERSION)) {
        return Err(Error::Input(format!(
            "this server is {version} and this cairn is {VERSION}. Paste the install line, which brings both to \
             the newest version"
        )));
    }
    let runs = options.way.unwrap_or_else(|| runs(kept.as_ref()));
    let way = way(runs, &folder);
    let up = Up {
        way: &*way,
        runs,
        folder,
        kept,
    };
    match options.call {
        Call::Up => up.up(&options),
        Call::Update if up.kept.is_none() => Err(Error::Input(
            "no server of Cairn was started here with `cairn up`".to_owned(),
        )),
        Call::Update => up.up(&options),
        Call::NewPassword => up.new_password(),
        Call::BackTo01 => up.back_to_0_1(),
    }
}

/// For `cairn doctor`: how the server on this computer is. Nothing when none was started here.
pub fn look() -> Option<(bool, String)> {
    let folder = Folder::find().ok()?;
    let settings = Settings::read(&folder).ok()??;
    let version = settings.get("CAIRN_VERSION")?;
    let runs = runs(Some(&settings));
    let logs = way(runs, &folder).logs_are(&settings);
    let how = match runs {
        Runs::Docker => "in Docker",
        Runs::Direct => "without Docker",
    };
    Some(match computer::answers(&local(&settings)) {
        true => (true, format!("{version} runs here {how}. Logs: {logs}")),
        false => (
            false,
            format!(
                "{version} is installed here {how} and doesn't answer. `cairn up` starts it. Logs: {logs}"
            ),
        ),
    })
}

/// `cairn uninstall --server`. Nothing here can delete the database.
pub fn take_down() -> Result<(), Error> {
    let folder = Folder::find()?;
    let settings = Settings::read(&folder)?.ok_or_else(missing)?;
    let way = way(runs(Some(&settings)), &folder);
    // A backup needs the database, also when somebody had stopped it.
    way.start(&settings)?;
    let made = way.command(&settings, &folder, &["backup"])?;
    println!(
        "Backup made and tested: {}",
        folder
            .file("backups")
            .join(made["name"].as_str().unwrap_or_default())
            .display()
    );
    way.take_down(&settings)?;
    println!("Taken down: {}", way.names(&settings));
    println!(
        "The database, all files, all backups and the settings are still here: {}\nThe install line starts it again with everything",
        folder.0.display()
    );
    Ok(())
}

/// How it ran before. Docker is the usual way.
fn runs(kept: Option<&Settings>) -> Runs {
    match kept.and_then(|kept| kept.get("CAIRN_RUNS")) {
        Some("direct") => Runs::Direct,
        _ => Runs::Docker,
    }
}

fn way(runs: Runs, folder: &Folder) -> Box<dyn Way> {
    let folder = folder.clone();
    match runs {
        Runs::Docker => Box::new(docker::Docker { folder }),
        Runs::Direct => Box::new(direct::Direct { folder }),
    }
}

struct Up<'a> {
    way: &'a dyn Way,
    runs: Runs,
    folder: Folder,
    kept: Option<Settings>,
}

impl Up<'_> {
    fn up(&self, options: &Options) -> Result<(), Error> {
        let ran = self
            .kept
            .as_ref()
            .filter(|kept| kept.get("CAIRN_VERSION").is_some());
        if let Some(kept) = ran
            && runs(Some(kept)) != self.runs
        {
            return self.change(kept, options);
        }
        self.install(options)
    }

    /// From Docker to a direct server or back, with everything. The old way runs again when the new one fails.
    fn change(&self, kept: &Settings, options: &Options) -> Result<(), Error> {
        if kept.get("CAIRN_BESIDE").is_some() {
            return Err(Error::Input(
                "this server runs from a file of your own. Take it down and start a new one with a backup of it"
                    .to_owned(),
            ));
        }
        let old = way(runs(Some(kept)), &self.folder);
        let mut settings = kept.clone();
        // The address of a database of the other way means nothing here.
        for name in ["CAIRN_DATABASE_URL", "CAIRN_VERSION"] {
            settings.0.remove(name);
        }
        if self.runs == Runs::Direct && settings.get("CAIRN_DOMAIN").is_some() {
            return Err(Error::Input(
                "--domain works only with Docker. Name the address of your own proxy with --public-url".to_owned(),
            ));
        }
        // First everything that can be missing, while the old one runs.
        self.way.check(&mut settings.clone(), options, true)?;
        old.start(kept)?;
        let made = old.command(kept, &self.folder, &["backup"])?;
        let backup = made["name"].as_str().unwrap_or_default().to_owned();
        println!("Backup made and tested");
        old.take_down(kept)?;
        let before = self.folder.before();
        before.take(&self.folder, old.files())?;
        let went = (|| {
            settings.write(&self.folder)?;
            let new = Up {
                way: self.way,
                runs: self.runs,
                folder: self.folder.clone(),
                kept: Some(settings),
            };
            let settings = new.begin(options)?;
            self.way.stop(&settings)?;
            let load = ["load-backup", &self.way.backup_at(&backup)];
            self.way.command(&settings, &self.folder, &load)?;
            self.way.start(&settings)?;
            new.try_it(&settings)?;
            Ok(settings)
        })();
        match went {
            Ok(settings) => {
                before.clear(old.files())?;
                println!(
                    "Moved, with {} memories and {} accounts",
                    made["memories"], made["accounts"]
                );
                self.way.settled(&settings, None);
                self.open_door(&settings)?;
                self.people(&settings).map(drop)
            }
            Err(problem) => {
                let problem: Error = problem;
                let _ = self
                    .way
                    .take_down(&Settings::read(&self.folder)?.unwrap_or_default());
                self.folder.take(&before, old.files())?;
                before.clear(old.files())?;
                old.start(kept)?;
                Err(Error::Config(format!(
                    "{problem}\nIt runs as before, with everything it had"
                )))
            }
        }
    }

    /// The first start of a way that wasn't used here, without anybody in it.
    fn begin(&self, options: &Options) -> Result<Settings, Error> {
        let mut settings = self.kept.clone().unwrap_or_default();
        keep(&mut settings, options)?;
        settings.set("CAIRN_RUNS", self.name());
        self.way.check(&mut settings, options, true)?;
        settings.set("CAIRN_VERSION", VERSION);
        let next = self.folder.next();
        self.way.load(&mut settings, options, &next)?;
        self.folder.take(&next, self.way.files())?;
        self.clear(&next)?;
        self.way.start(&settings)?;
        Ok(settings)
    }

    fn name(&self) -> &'static str {
        match self.runs {
            Runs::Docker => "docker",
            Runs::Direct => "direct",
        }
    }

    fn install(&self, options: &Options) -> Result<(), Error> {
        let mut settings = self.kept.clone().unwrap_or_default();
        // An administrator may have to do something before the first start. Then there are only passwords here.
        let new = settings.get("CAIRN_VERSION").is_none();
        keep(&mut settings, options)?;
        settings.set("CAIRN_RUNS", self.name());
        self.way.check(&mut settings, options, new)?;
        self.free_ports(&settings)?;
        // The server of 0.1 that somebody started with an own file.
        let older = new && settings.get("CAIRN_BESIDE").is_some();
        let begun = Begun::read(&self.folder.before());
        let unfinished = begun.is_some();
        let was = match &begun {
            Some(begun) => Some(begun.was.clone()),
            None => settings.get("CAIRN_VERSION").map(str::to_owned),
        };
        let update = older || was.as_deref().is_some_and(|was| was != VERSION) || unfinished;
        settings.set("CAIRN_VERSION", VERSION);
        let (next, before) = (self.folder.next(), self.folder.before());
        self.way.load(&mut settings, options, &next)?;
        if update && !unfinished {
            let old = self.kept.as_ref().unwrap_or(&settings);
            // The database has to run for a backup, also when somebody had stopped it.
            let _ = self.way.start(old);
            let made = self.way.command(&settings, &next, &["backup"]);
            let made = made.map_err(|error| {
                Error::Config(format!(
                    "the backup failed, so nothing was changed: {error}"
                ))
            })?;
            println!("Backup made and tested");
            before.take(&self.folder, self.way.files())?;
            // From now on an update goes on, whatever stops it.
            Begun {
                was: was.clone().unwrap_or_else(|| "0.1".to_owned()),
                backup: made["name"].as_str().unwrap_or_default().to_owned(),
            }
            .write(&before)?;
        }
        self.folder.take(&next, self.way.files())?;
        let started = self.way.start(&settings).and_then(|()| match update {
            true => self.try_it(&settings),
            false => Ok(()),
        });
        if let Err(problem) = started {
            let log = self.way.log(&settings);
            if !log.is_empty() {
                eprintln!("The last lines of the server:\n{log}\n");
            }
            return Err(match update {
                true => self.go_back(&settings, &problem),
                false => problem,
            });
        }
        self.clear(&next)?;
        self.clear(&before)?;
        match (update, &was) {
            (true, Some(was)) => println!("Server and app: {was} to {VERSION}"),
            (true, None) => println!("Server and app: 0.1 to {VERSION}"),
            _ => println!("Started: {}", self.way.names(&settings)),
        }
        self.way.settled(&settings, was.as_deref());
        self.open_door(&settings)?;
        if !self.people(&settings)? && update {
            println!("Works: saved a memory, found it again");
        }
        Ok(())
    }

    fn clear(&self, folder: &Folder) -> Result<(), Error> {
        folder.clear(&[self.way.files(), &[Begun::FILE]].concat())
    }

    /// Saves and finds a memory, when somebody has an account already.
    fn try_it(&self, settings: &Settings) -> Result<(), Error> {
        let link = ["start-link"];
        if self.way.command(settings, &self.folder, &link)?["secret"].is_string() {
            return Ok(());
        }
        match self.way.command(settings, &self.folder, &["try"])?["works"] {
            Value::Bool(true) => Ok(()),
            _ => Err(Error::Config(
                "a memory that was saved can't be found again".to_owned(),
            )),
        }
    }

    /// The old version, with its files. Only when it doesn't start on what the new one left, its backup too.
    fn go_back(&self, settings: &Settings, problem: &Error) -> Error {
        let (next, before) = (self.folder.next(), self.folder.before());
        let went = (|| {
            self.way.leave(settings)?;
            self.folder.take(&before, self.way.files())?;
            let old = Settings::read(&self.folder)?.unwrap_or_else(|| settings.clone());
            if let Err(error) = self.way.start(&old) {
                let Some(begun) = Begun::read(&before) else {
                    return Err(error);
                };
                self.way.stop(&old)?;
                let load = ["load-backup", &self.way.backup_at(&begun.backup)];
                self.way.command(settings, &next, &load)?;
                self.way.start(&old)?;
            }
            self.clear(&next)?;
            self.clear(&before)
        })();
        Error::Config(match went {
            Ok(()) => format!("{problem}\nThe old version runs again, with everything it had"),
            Err(error) => format!(
                "{problem}\nThe old version doesn't start either: {error}\nThe backup from before the update is in {}",
                self.folder.file("backups").display()
            ),
        })
    }

    fn free_ports(&self, settings: &Settings) -> Result<(), Error> {
        let of = |settings: &Settings| self.way.ports(settings);
        let had: Vec<u16> = self
            .kept
            .iter()
            .flat_map(of)
            .map(|(port, _)| port)
            .collect();
        for (port, option) in of(settings) {
            if had.contains(&port) || system::is_free(port) || self.way.is_ours(port) {
                continue;
            }
            let who = system::who_listens(port).unwrap_or_else(|| "another program".to_owned());
            let other = match option {
                "" => String::new(),
                option => format!(", or add {option} with a free one"),
            };
            return Err(Error::Input(format!(
                "port {port} is taken by {who}. Stop that{other}. Nothing was changed"
            )));
        }
        Ok(())
    }

    fn open_door(&self, settings: &Settings) -> Result<(), Error> {
        let Some(domain) = settings.get("CAIRN_DOMAIN") else {
            if settings.get("CAIRN_BESIDE").is_none() && settings.get("CAIRN_APP").is_none() {
                println!("Cairn is running, only for this computer");
            }
            return Ok(());
        };
        computer::wait_for(&format!("https://{domain}/agent")).map_err(|error| {
            let said = self.way.door_log(settings);
            let why = if said.is_empty() { error.to_string() } else { said };
            Error::Request(format!(
                "no certificate for {domain} yet: {why}\nThe domain must point at this computer, and the \
                 ports 80 and 443 must be open. Correct it, wait some minutes, and paste the line again. \
                 Until then Cairn answers only on this computer"
            ))
        })?;
        println!("HTTPS: certificate ready");
        Ok(())
    }

    /// The first account, in the app. Then this computer. True when a memory was saved and found on it.
    fn people(&self, settings: &Settings) -> Result<bool, Error> {
        let made = self.way.command(settings, &self.folder, &["start-link"])?;
        let secret = made["secret"].as_str();
        if let Some(secret) = secret {
            let page = format!("{}/start#{secret}", app(settings));
            println!("Go on in the app:\n{page}");
            if !computer::wait_for_account(&local(settings), secret, &page)? {
                println!(
                    "Make your account there. It works for 24 hours, and the same line goes on"
                );
                return Ok(false);
            }
        }
        let key = |name: &str| {
            let key = self.way.command(settings, &self.folder, &["key", name])?;
            Ok(key["key"].as_str().map(str::to_owned))
        };
        // Who kept a server of 0.1 knows which computers it has. Only one that it has already is tried.
        let known = settings.get("CAIRN_BESIDE").is_some();
        computer::connect(&agents(settings), &local(settings), secret, known, &key)
    }

    fn new_password(&self) -> Result<(), Error> {
        let settings = self.kept.as_ref().ok_or_else(missing)?;
        let words = ["start-link", "--new-password"];
        let made = self.way.command(settings, &self.folder, &words)?;
        let secret = made["secret"].as_str().ok_or_else(|| {
            Error::Input(
                "there is no account yet. Run `cairn up` for the link that makes it".to_owned(),
            )
        })?;
        let page = format!("{}/start#{secret}", app(settings));
        println!("Choose a new password there. The link works once, for 24 hours:\n{page}");
        system::open(&page);
        Ok(())
    }

    fn back_to_0_1(&self) -> Result<(), Error> {
        let settings = self.kept.as_ref().ok_or_else(missing)?;
        if settings.get("CAIRN_BESIDE").is_none() {
            return Err(Error::Input(
                "this server never ran 0.1, so there is nothing to go back to".to_owned(),
            ));
        }
        let old = settings.clone();
        self.way.command(settings, &self.folder, &["backup"])?;
        println!("Backup made and tested");
        self.way.stop(settings)?;
        let done = self.way.command(settings, &self.folder, &["back-to-0.1"]);
        let done = match done {
            Ok(done) => done,
            Err(error) => {
                self.way.start(settings)?;
                return Err(Error::Config(format!("nothing was changed: {error}")));
            }
        };
        self.way.leave(settings)?;
        self.folder.before().take(&self.folder, self.way.files())?;
        self.folder.clear(self.way.files())?;
        if let Err(error) = self.way.start(&old) {
            self.folder.take(&self.folder.before(), self.way.files())?;
            self.folder.before().clear(self.way.files())?;
            self.way.start(settings)?;
            return Err(Error::Config(format!(
                "0.1 doesn't start: {error}. 0.2.0 runs again"
            )));
        }
        self.folder.before().clear(self.way.files())?;
        let count = |name: &str| done[name].as_i64().unwrap_or_default();
        println!(
            "0.1 runs again. It has {} memories from 0.2.0, {} that were corrected, and {} are forgotten there too",
            count("new"),
            count("corrected"),
            count("forgotten")
        );
        Ok(())
    }
}

/// An update that began and didn't end: the version before, and the backup of then.
struct Begun {
    was: String,
    backup: String,
}

impl Begun {
    const FILE: &str = "begun";

    fn read(before: &Folder) -> Option<Self> {
        let text = std::fs::read_to_string(before.file(Self::FILE)).ok()?;
        let (was, backup) = text.split_once(' ')?;
        Some(Self {
            was: was.to_owned(),
            backup: backup.trim().to_owned(),
        })
    }

    fn write(&self, before: &Folder) -> Result<(), Error> {
        before.write(Self::FILE, &format!("{} {}", self.was, self.backup))
    }
}

fn missing() -> Error {
    Error::Input("no server of Cairn was started here with `cairn up`".to_owned())
}

/// What an option says goes into the settings, and stays there.
fn keep(settings: &mut Settings, options: &Options) -> Result<(), Error> {
    if let Some(port) = options.port_app {
        settings.set("CAIRN_PORT_APP", port);
    }
    if let Some(port) = options.port_server {
        settings.set("CAIRN_PORT_SERVER", port);
    }
    if let Some(folder) = &options.backup_to {
        let path = std::path::absolute(folder)
            .ok()
            .filter(|path| path.is_dir())
            .ok_or_else(|| Error::Input(format!("the folder {folder} isn't there")))?;
        settings.set("CAIRN_BACKUP_TO", path.display());
    }
    if let Some(domain) = &options.domain {
        settings.set("CAIRN_DOMAIN", domain);
        settings.set("CAIRN_APP", format!("https://{domain}"));
    }
    if let Some(url) = &options.public_url {
        settings.set("CAIRN_DOMAIN", "");
        settings.set("CAIRN_APP", url);
    }
    settings.first("CAIRN_PORT_APP", || "3000".to_owned());
    settings.first("CAIRN_PORT_SERVER", || "3111".to_owned());
    settings.first("CAIRN_TIME_ZONE", system::time_zone);
    if settings.get("CAIRN_BESIDE").is_none() {
        let url = agents(settings);
        settings.set("CAIRN_PUBLIC_URL", url);
    }
    Ok(())
}

/// The three logins of the database: one that owns it, and the two that may do less.
fn passwords(settings: &mut Settings) -> Result<(), Error> {
    for name in [
        "CAIRN_APP_DB_PASSWORD",
        "CAIRN_JOBS_DB_PASSWORD",
        "CAIRN_OWNER_PASSWORD",
    ] {
        secret(settings, name)?;
    }
    Ok(())
}

fn secret(settings: &mut Settings, name: &str) -> Result<(), Error> {
    if settings.get(name).is_none() {
        settings.set(name, system::password()?);
    }
    Ok(())
}

/// The address of the app.
fn app(settings: &Settings) -> String {
    match settings.get("CAIRN_APP") {
        Some(url) => url.to_owned(),
        None => format!("http://localhost:{}", own_ports(settings)[0].0),
    }
}

/// The address that agents use, also on other computers when there is one for them.
fn agents(settings: &Settings) -> String {
    match (settings.get("CAIRN_APP"), settings.get("CAIRN_BESIDE_URL")) {
        (Some(url), _) => format!("{url}/agent"),
        (None, Some(url)) => url.to_owned(),
        (None, None) => local(settings),
    }
}

/// The server as this computer reaches it, without a proxy.
fn local(settings: &Settings) -> String {
    format!("http://127.0.0.1:{}", own_ports(settings)[1].0)
}

/// For messages to the page of the start link.
fn body(secret: &str) -> Value {
    json!({ "secret": secret })
}

#[cfg(test)]
mod tests;
