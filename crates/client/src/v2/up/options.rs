//! What stands behind `cairn up`, and behind the install line.

use crate::Error;

/// Each of them is kept in `.env`, so an update needs none of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// The other way to run than before. Nothing keeps the one that is there.
    pub way: Option<Runs>,
    pub domain: Option<String>,
    pub public_url: Option<String>,
    pub database_url: Option<String>,
    pub port_app: Option<u16>,
    pub port_server: Option<u16>,
    pub backup_to: Option<String>,
    /// Not kept: what this one call is for.
    pub call: Call,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Runs {
    Docker,
    Direct,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Call {
    /// Starts Cairn, goes on after an error, and updates. It finds out which.
    #[default]
    Up,
    /// The same, for a server that must be there already.
    Update,
    /// A link for a new password of the administrator.
    NewPassword,
    BackTo01,
}

pub const HELP: &str = "cairn up [options]

Starts the server of Cairn on this computer with Docker, goes on after an error, and updates it. The
install line runs it. Once given, an option is kept for updates.

  --direct                Without Docker. Needs PostgreSQL 17 or 18 with pgvector, and Node.js 24.
                          A server that runs in Docker moves, with everything
  --docker                From --direct back to Docker, with everything
  --domain <name>         HTTPS for this domain, with Caddy. Not with --direct
  --public-url <url>      The address that people and agents use, behind your own proxy
  --database-url <url>    A PostgreSQL that is already there: 17, or also 18 with --direct. Its
                          password is asked for, or read from PGPASSWORD
  --port-app <port>       Another port than 3000 for the app
  --port-server <port>    Another port than 3111 for the server
  --backup-to <folder>    A second place for each backup

  --update                Only updates: an error when no server is here
  --new-password          Shows a link for a new password of the administrator
  --back-to-0.1           Goes back to 0.1, with everything that was saved since";

impl Options {
    pub fn parse(words: &[String]) -> Result<Self, Error> {
        let bad = |text: String| Error::Input(format!("{text}; run `cairn up --help`"));
        let mut options = Self::default();
        let mut words = words.iter();
        while let Some(word) = words.next() {
            let (name, mut given) = match word.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (word.as_str(), None),
            };
            let mut value = || {
                given
                    .take()
                    .or_else(|| words.next().cloned())
                    .filter(|value| !value.trim().is_empty() && !value.starts_with("--"))
                    .ok_or_else(|| bad(format!("{name} needs a value")))
            };
            let port = |value: String| match value.parse::<u16>() {
                Ok(port) if port > 0 => Ok(Some(port)),
                _ => Err(bad(format!("{name} needs a port number"))),
            };
            match name {
                "--domain" => options.domain = Some(domain(&value()?).map_err(bad)?),
                "--public-url" => options.public_url = Some(address(&value()?)?),
                "--database-url" => options.database_url = Some(value()?),
                "--port-app" => options.port_app = port(value()?)?,
                "--port-server" => options.port_server = port(value()?)?,
                "--backup-to" => options.backup_to = Some(value()?),
                _ if given.is_some() => return Err(bad(format!("unexpected option {name:?}"))),
                "--direct" => options.way = Some(Runs::Direct),
                "--docker" => options.way = Some(Runs::Docker),
                "--update" => options.call = Call::Update,
                "--new-password" => options.call = Call::NewPassword,
                "--back-to-0.1" => options.call = Call::BackTo01,
                _ => return Err(bad(format!("unexpected option {name:?}"))),
            }
        }
        if options.way == Some(Runs::Direct) && options.domain.is_some() {
            return Err(bad(
                "--domain works only with Docker. With --direct your own proxy does HTTPS: \
                 name its address with --public-url"
                    .to_owned(),
            ));
        }
        if options.domain.is_some() && options.public_url.is_some() {
            return Err(bad("give --domain or --public-url, not both".to_owned()));
        }
        Ok(options)
    }
}

/// A name for the certificate, and nothing else that could stand in a Caddyfile.
fn domain(text: &str) -> Result<String, String> {
    let name = text.trim().trim_end_matches('.').to_lowercase();
    let label = |label: &str| {
        !label.is_empty()
            && label.len() < 64
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if name.contains('.') && name.split('.').all(label) {
        Ok(name)
    } else {
        Err(format!(
            "{text:?} isn't a domain name such as cairn.example.com"
        ))
    }
}

/// The address of the app. Agents use the same one with `/agent`.
fn address(text: &str) -> Result<String, Error> {
    let url = crate::normalize_url(text)?;
    Ok(url.strip_suffix("/agent").unwrap_or(&url).to_owned())
}
