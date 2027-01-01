//! A PostgreSQL that is there already: for a server without Docker, or with `--database-url`.
//!
//! Everything goes through `psql`, so the file for an administrator holds exactly what Cairn runs itself.

use super::settings::{Folder, Settings};
use super::{Options, system};
use crate::{Error, terminal};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What backups and migrations were tested with. `pg_dump` must be of the same one.
const MAJOR: u32 = 17;
/// pgvector with the index that searches use.
const VECTOR: (u32, u32) = (0, 8);
const FILE: &str = "first-time.sql";

fn fail(text: impl Into<String>) -> Error {
    Error::Config(text.into())
}

/// How `psql` is started.
#[derive(Clone, Debug)]
pub enum Tools {
    /// The folder of PostgreSQL 17 on this computer.
    Here(PathBuf),
    /// The ones in the image of the server.
    Image(String),
}

impl Tools {
    /// Where the packages of each system put PostgreSQL 17. Some put only an older one on the path.
    pub fn find() -> Option<PathBuf> {
        let known = [
            "/usr/lib/postgresql/17/bin",
            "/usr/pgsql-17/bin",
            "/opt/homebrew/opt/postgresql@17/bin",
            "/usr/local/opt/postgresql@17/bin",
            "C:\\Program Files\\PostgreSQL\\17\\bin",
        ];
        let on_path = std::env::var_os("PATH").unwrap_or_default();
        let given = std::env::var_os("CAIRN_PG_TOOLS").map(PathBuf::from);
        given
            .into_iter()
            .chain(std::env::split_paths(&on_path))
            .chain(known.iter().map(PathBuf::from))
            .find(|folder| {
                ["psql", "pg_dump"].iter().all(|name| {
                    let program = folder.join(name);
                    system::output(&program.to_string_lossy(), &["--version"])
                        .is_some_and(|said| major(&said) == Some(MAJOR))
                })
            })
    }

    fn command(&self, program: &str) -> Command {
        match self {
            Self::Here(folder) => Command::new(folder.join(program)),
            Self::Image(image) => {
                let mut command = Command::new("docker");
                command.args([
                    "run",
                    "--rm",
                    "-i",
                    "-e",
                    "PGPASSWORD",
                    "-e",
                    "PGCONNECT_TIMEOUT",
                ]);
                command.args([
                    "--add-host",
                    "host.docker.internal:host-gateway",
                    image,
                    program,
                ]);
                command
            }
        }
    }

    fn psql(&self, to: &Login, sql: &str) -> Result<String, Error> {
        let mut command = self.command("psql");
        command
            .args([
                "-X",
                "-q",
                "-A",
                "-t",
                "-v",
                "ON_ERROR_STOP=1",
                "-d",
                &to.address,
            ])
            .env("PGCONNECT_TIMEOUT", "10")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(password) = &to.password {
            command.env("PGPASSWORD", password);
        }
        let mut child = command
            .spawn()
            .map_err(|error| fail(format!("cannot start psql: {error}")))?;
        if let Some(mut input) = child.stdin.take() {
            let _ = input.write_all(sql.as_bytes());
        }
        let output = child
            .wait_with_output()
            .map_err(|error| fail(format!("psql: {error}")))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            let said = String::from_utf8_lossy(&output.stderr);
            Err(fail(said.trim().lines().last().unwrap_or("psql failed")))
        }
    }
}

/// `psql (PostgreSQL) 17.6 (Ubuntu …)`.
fn major(said: &str) -> Option<u32> {
    let version = said
        .split_whitespace()
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()))?;
    version.split(['.', 'b', 'r']).next()?.parse().ok()
}

/// The password never stands in the address: that one is seen in the list of programs.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Login {
    address: String,
    password: Option<String>,
}

/// An address in its parts. Only what Cairn needs of it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Address {
    user: String,
    password: Option<String>,
    /// With its port.
    host: String,
    name: String,
    /// Everything from `?`.
    options: String,
}

impl Address {
    fn parse(url: &str) -> Result<Self, Error> {
        let bad = || {
            Error::Input(
                "--database-url must look like postgres://admin@db.example.com:5432/cairn"
                    .to_owned(),
            )
        };
        let rest = url
            .strip_prefix("postgres://")
            .or_else(|| url.strip_prefix("postgresql://"))
            .ok_or_else(bad)?;
        let (rest, options) = match rest.find('?') {
            Some(at) => (&rest[..at], &rest[at..]),
            None => (rest, ""),
        };
        let (place, name) = rest.split_once('/').unwrap_or((rest, ""));
        let (who, host) = place.rsplit_once('@').ok_or_else(bad)?;
        let (user, password) = match who.split_once(':') {
            Some((user, password)) => (user, Some(password.to_owned())),
            None => (who, None),
        };
        if user.is_empty() || host.is_empty() {
            return Err(bad());
        }
        let name = if name.is_empty() { "cairn" } else { name };
        // It becomes a name in SQL.
        if !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(bad());
        }
        Ok(Self {
            user: user.to_owned(),
            password,
            host: host.to_owned(),
            name: name.to_owned(),
            options: options.to_owned(),
        })
    }

    fn of(&self, user: &str, password: Option<&str>, name: &str) -> String {
        let password = password.map(|it| format!(":{it}")).unwrap_or_default();
        format!(
            "postgres://{user}{password}@{}/{name}{}",
            self.host, self.options
        )
    }

    /// A container reaches a database on this computer under another name.
    fn inside_a_container(mut self) -> Self {
        for own in ["localhost", "127.0.0.1", "[::1]"] {
            if let Some(rest) = self.host.strip_prefix(own)
                && (rest.is_empty() || rest.starts_with(':'))
            {
                self.host = format!("host.docker.internal{rest}");
                break;
            }
        }
        self
    }
}

/// Makes the database, its three logins and pgvector, and writes its address into the settings. Does nothing
/// when they are there.
pub fn prepare(
    tools: &Tools,
    folder: &Folder,
    settings: &mut Settings,
    options: &Options,
) -> Result<(), Error> {
    let given = options
        .database_url
        .as_deref()
        .map(Address::parse)
        .transpose()?;
    let given = match tools {
        Tools::Image(_) => given.map(Address::inside_a_container),
        Tools::Here(_) => given,
    };
    if given.is_none()
        && let Some(url) = settings.get("CAIRN_DATABASE_URL")
    {
        return fits(tools, &login_of(url)?);
    }
    let port = std::env::var("PGPORT").unwrap_or_else(|_| "5432".to_owned());
    let local = given.is_none();
    let at = match given {
        Some(given) => given,
        None => Address::parse(&format!("postgres://cairn@127.0.0.1:{port}/cairn"))?,
    };
    super::passwords(settings)?;
    let password = settings.get("CAIRN_OWNER_PASSWORD").unwrap_or_default();
    let url = at.of("cairn", Some(password), &at.name);
    let own = login_of(&url)?;
    // Also when an administrator ran the file since then.
    if tools.psql(&own, "SELECT 1").is_err() {
        let admin = if local {
            Login {
                address: "postgres".to_owned(),
                password: None,
            }
        } else {
            Login {
                // The database of the address may not be there yet.
                address: at.of(&at.user, None, "postgres"),
                password: Some(password_of_admin(&at)?),
            }
        };
        // The file for an administrator and the next try must hold the same passwords, whatever happens now.
        let mut known = Settings::read(folder)?.unwrap_or_default();
        for name in [
            "CAIRN_RUNS",
            "CAIRN_OWNER_PASSWORD",
            "CAIRN_APP_DB_PASSWORD",
            "CAIRN_JOBS_DB_PASSWORD",
        ] {
            known.set(name, settings.get(name).unwrap_or_default());
        }
        known.write(folder)?;
        let text = first_time(settings, &at.name);
        if tools.psql(&admin, "SELECT 1").is_ok() {
            fits(tools, &admin)?;
        }
        if let Err(error) = tools.psql(&admin, &text) {
            return Err(by_hand(folder, &text, local, &at, &error));
        }
    }
    fits(tools, &own)?;
    println!("Database {} and its logins: made", at.name);
    settings.set("CAIRN_DATABASE_URL", url);
    folder.drop(FILE)
}

fn login_of(url: &str) -> Result<Login, Error> {
    let at = Address::parse(url)?;
    Ok(Login {
        address: at.of(&at.user, None, &at.name),
        password: at.password,
    })
}

fn password_of_admin(at: &Address) -> Result<String, Error> {
    if let Some(password) = &at.password {
        return Ok(password.clone());
    }
    if let Ok(password) = std::env::var("PGPASSWORD") {
        return Ok(password);
    }
    terminal::hidden("Password: ")?.ok_or_else(|| {
        Error::Input("the database needs a password: give it in PGPASSWORD".to_owned())
    })
}

/// The version of the database, and of pgvector in it.
fn fits(tools: &Tools, login: &Login) -> Result<(), Error> {
    let said = tools.psql(
        login,
        "SELECT current_setting('server_version_num')::int / 10000, coalesce((SELECT default_version FROM pg_available_extensions WHERE name = 'vector'), '')",
    )?;
    let (version, vector) = said.split_once('|').unwrap_or((&said, ""));
    if version != MAJOR.to_string() {
        return Err(fail(format!(
            "this database is PostgreSQL {version}, and Cairn needs {MAJOR}. Nothing was changed"
        )));
    }
    if is_new_enough(vector) {
        return Ok(());
    }
    Err(fail(match vector {
        "" => format!(
            "pgvector is missing in this database. {} Nothing was changed",
            install_line("pgvector")
        ),
        old => {
            format!("pgvector {old} is too old, Cairn needs 0.8.0 or newer. Nothing was changed")
        }
    }))
}

fn is_new_enough(version: &str) -> bool {
    let mut parts = version.split('.').map(|part| part.parse().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0)) >= VECTOR
}

/// Everything that only an administrator of the database may do. Running it twice changes nothing.
fn first_time(settings: &Settings, name: &str) -> String {
    let roles: String = [
        ("cairn", "CAIRN_OWNER_PASSWORD"),
        ("cairn_app", "CAIRN_APP_DB_PASSWORD"),
        ("cairn_jobs", "CAIRN_JOBS_DB_PASSWORD"),
    ]
    .iter()
    .map(|(role, password)| {
        let password = settings.get(password).unwrap_or_default();
        format!(
            "SELECT 'CREATE ROLE {role} LOGIN' WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{role}') \\gexec
ALTER ROLE {role} LOGIN PASSWORD '{password}';
"
        )
    })
    .collect();
    let databases: String = [name, "cairn_drill"]
        .iter()
        .map(|name| {
            format!(
                "SELECT 'CREATE DATABASE \"{name}\" OWNER cairn' WHERE NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = '{name}') \\gexec
\\connect -reuse-previous=on \"dbname={name}\"
GRANT CREATE ON DATABASE \"{name}\" TO cairn;
CREATE EXTENSION IF NOT EXISTS vector SCHEMA public;
"
            )
        })
        .collect();
    format!(
        "-- The database of Cairn: one login that owns it, two that may do less, and pgvector.
-- cairn_drill is an empty one in which each backup is tested.
\\set ON_ERROR_STOP on
{roles}-- Only a superuser may make something for somebody else without this.
SELECT 'GRANT cairn TO ' || quote_ident(current_user) WHERE NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) \\gexec
{databases}-- An older Cairn in the same database belongs to the new login too.
\\connect -reuse-previous=on \"dbname={name}\"
{OWNER}"
    )
}

/// For a server of 0.1 that used the login of somebody else.
const OWNER: &str = "DO $$ DECLARE o record; BEGIN
  IF to_regnamespace('cairn') IS NULL THEN RETURN; END IF;
  ALTER SCHEMA cairn OWNER TO cairn;
  FOR o IN SELECT format('ALTER %s %s OWNER TO cairn', CASE relkind WHEN 'S' THEN 'SEQUENCE' WHEN 'v' THEN 'VIEW' WHEN 'm' THEN 'MATERIALIZED VIEW' ELSE 'TABLE' END, c.oid::regclass) AS sql
             FROM pg_class c WHERE relnamespace = 'cairn'::regnamespace AND relkind IN ('r','p','v','m','S')
              AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = c.oid AND d.deptype IN ('a','i') AND c.relkind = 'S')
           UNION ALL SELECT format('ALTER ROUTINE %s OWNER TO cairn', oid::regprocedure) FROM pg_proc WHERE pronamespace = 'cairn'::regnamespace
  LOOP EXECUTE o.sql; END LOOP;
END $$;
";

/// The one step that Cairn can't do: it writes it down, and the same install line goes on afterwards.
fn by_hand(folder: &Folder, text: &str, local: bool, at: &Address, error: &Error) -> Error {
    if let Err(error) = folder.write(FILE, text) {
        return error;
    }
    let path = folder.file(FILE);
    let path = path.display();
    let line = if !local {
        format!(
            "psql {} < '{path}'",
            at.of("<administrator>", None, "postgres")
        )
    } else if cfg!(windows) {
        format!("psql -U postgres -f \"{path}\"")
    } else {
        // Given through stdin: the user postgres can't read a file in somebody's home.
        format!("sudo -u postgres psql < '{path}'")
    };
    fail(format!(
        "PostgreSQL doesn't let you make a database ({error}). Read this file, run it once, then paste the \
         install line again:\n{line}"
    ))
}

/// PostgreSQL 17 with pgvector on this computer, before anything is loaded.
pub fn find_here() -> Result<PathBuf, Error> {
    let Some(folder) = Tools::find() else {
        return Err(fail(format!(
            "PostgreSQL 17 is missing. {} Nothing was changed",
            install_line("postgresql")
        )));
    };
    Ok(folder)
}

/// Only for a database on this computer.
pub fn runs(folder: &Path) -> Result<(), Error> {
    let program = folder.join("pg_isready");
    let ready = Command::new(program)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if ready {
        return Ok(());
    }
    let start = if cfg!(target_os = "macos") {
        "brew services start postgresql@17"
    } else if cfg!(windows) {
        "Start-Service postgresql-x64-17"
    } else {
        "sudo systemctl start postgresql"
    };
    Err(fail(format!(
        "PostgreSQL 17 is here and doesn't run. Start it: {start}. Nothing was changed"
    )))
}

/// The usual line of this system for what is missing.
pub fn install_line(what: &str) -> String {
    let has = |program: &str| system::output(program, &["--version"]).is_some();
    let line = if cfg!(target_os = "macos") {
        match what {
            "node" => "brew install node",
            _ => "brew install postgresql@17 pgvector && brew services start postgresql@17",
        }
    } else if cfg!(windows) {
        match what {
            "node" => "winget install OpenJS.NodeJS.LTS",
            "pgvector" => return "For Windows it has to be built: https://github.com/pgvector/pgvector#windows. Docker or --database-url is easier.".to_owned(),
            _ => "winget install PostgreSQL.PostgreSQL.17",
        }
    } else {
        match (what, has("apt-get"), has("dnf")) {
            ("node", ..) => {
                return "Get version 24 or newer from https://nodejs.org/en/download.".to_owned();
            }
            (_, true, _) => "sudo apt install postgresql-17 postgresql-17-pgvector",
            (_, _, true) => "sudo dnf install postgresql17-server pgvector_17",
            _ => return "Get it from https://www.postgresql.org/download/.".to_owned(),
        }
    };
    format!("This installs it: {line}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_in_its_parts() {
        let url = "postgres://admin:p%40ss@db.example.com:6000/cairn?sslmode=require";
        let at = Address::parse(url).unwrap();
        assert_eq!(at.of(&at.user, at.password.as_deref(), &at.name), url);
        let login = login_of(url).unwrap();
        assert!(!login.address.contains("p%40ss") && login.password.is_some());
        let short = Address::parse("postgresql://admin@localhost")
            .unwrap()
            .inside_a_container();
        assert_eq!(
            (&*short.host, &*short.name),
            ("host.docker.internal", "cairn")
        );
        let other = Address::parse("postgres://a@localhost.example.com/x")
            .unwrap()
            .inside_a_container();
        assert_eq!(other.host, "localhost.example.com");
        for bad in [
            "http://db/cairn",
            "postgres://db/cairn",
            "postgres://a@db/x\"; drop",
            "postgres://@db/x",
        ] {
            assert!(Address::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn versions_as_the_programs_say_them() {
        assert_eq!(
            major("psql (PostgreSQL) 17.6 (Ubuntu 17.6-1.pgdg24.04+1)"),
            Some(17)
        );
        assert_eq!(major("pg_dump (PostgreSQL) 18beta1"), Some(18));
        assert!(is_new_enough("0.8.0") && is_new_enough("1.0.0") && is_new_enough("0.10.1"));
        assert!(!is_new_enough("0.7.4") && !is_new_enough(""));
    }
}
