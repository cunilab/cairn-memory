//! Network client for agents: the `cairn` CLI and the stdio MCP server call the Cairn REST
//! API with a device token. Humans use the web console; this crate never holds an account
//! session and never touches a store file.

pub mod claude_memory;
mod dial;
pub mod doctor;
pub mod fixes;
pub mod hook;
pub mod mcp;
pub mod present;
pub mod project;
pub mod setup;
pub mod terminal;
pub mod tools;
pub mod update;
pub mod v2;

use cairn_core::account::{ClientKind, client_user_agent};
use serde_json::{Value, json};
use std::fmt;
use std::fs;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;
use ureq::http::Uri;

const CONFIG_ENV: &str = "CAIRN_CONFIG";
const LEGACY_ENVS: [&str; 2] = ["CAIRN_URL", "CAIRN_DEVICE_TOKEN"];
/// Generous for an export bundle, finite so a hostile server cannot fill memory.
const MAX_RESPONSE_BYTES: u64 = 256 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(3600);
const ACCOUNT_CLOSED: &str = "this account is closed";

#[derive(Debug)]
pub enum Error {
    /// Missing or invalid setup; fix with `cairn setup`.
    Config(String),
    /// Bad command or tool input, caught before or instead of a request.
    Input(String),
    /// The request did not complete: connection, TLS, timeout, or a refused redirect.
    Request(String),
    /// The server answered with an error status; `message` is the server's own text.
    Status { status: u16, message: String },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(message) | Self::Input(message) | Self::Request(message) => {
                f.write_str(message)
            }
            Self::Status { status, message } => write!(f, "HTTP {status}: {message}"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    pub fn account_closed(&self) -> bool {
        matches!(self, Self::Status { status: 401, message } if message == ACCOUNT_CLOSED)
    }
}

/// Server URL and device token from one selected config file. `Debug` hides the token.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    url: String,
    token: String,
    /// File this config was loaded from. `new` has none until `save` plus `load`.
    path: Option<PathBuf>,
    /// `"nudge": false` in the file turns the hook's reminders off.
    nudge: bool,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("url", &self.url)
            .field("token", &"<redacted>")
            .field("path", &self.path)
            .finish()
    }
}

impl Config {
    /// Validates the URL: `https`, or `http` for a loopback host only, with no credentials,
    /// query or fragment. A trailing slash is dropped.
    pub fn new(url: &str, token: &str) -> Result<Self, Error> {
        let token = token.trim();
        if token.is_empty() {
            return Err(Error::Config("device token is empty".to_owned()));
        }
        Ok(Self {
            url: normalize_url(url)?,
            token: token.to_owned(),
            path: None,
            nudge: true,
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Loads the selected file. `CAIRN_URL` and `CAIRN_DEVICE_TOKEN` are ignored; a set
    /// value produces one stderr warning and does not change the file that is read.
    pub fn load() -> Result<Self, Error> {
        warn_ignored_legacy_config();
        Self::load_from(&selected_config_path()?)
    }

    fn load_from(path: &Path) -> Result<Self, Error> {
        let moved = (v2::on() && !path.exists())
            .then(|| v2::settings::instead_of(path))
            .flatten();
        let path = moved.as_deref().unwrap_or(path);
        let stored = match fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str::<Value>(&raw)
                .map_err(|_| Error::Config(format!("{} is not valid JSON", path.display())))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Value::Null,
            Err(error) => {
                return Err(Error::Config(format!(
                    "cannot read {}: {error}",
                    path.display()
                )));
            }
        };
        let field = |name: &str| stored.get(name).and_then(Value::as_str);
        let (Some(url), Some(token)) = (field("url"), field("token")) else {
            return Err(Error::Config(format!(
                "not configured: run `cairn setup <server-url>` (selected {})",
                path.display()
            )));
        };
        let mut config = Self::new(url, token)?;
        config.path = Some(path.to_path_buf());
        config.nudge = stored.get("nudge").and_then(Value::as_bool) != Some(false);
        Ok(config)
    }

    /// Whether the hook may remind the agent to search and save: on unless the config file says
    /// `"nudge": false` or `CAIRN_NO_NUDGE=1` is set.
    pub fn nudge(&self) -> bool {
        self.nudge && std::env::var("CAIRN_NO_NUDGE").as_deref() != Ok("1")
    }

    /// Writes the file with this URL, token and reminder choice, see `write_config`.
    pub fn save(&self, path: &Path) -> Result<(), Error> {
        let mut body = json!({ "url": self.url, "token": self.token });
        if !self.nudge {
            body["nudge"] = json!(false);
        }
        write_config(path, &body)
    }
}

/// The one way the config file is written: mode 0600 from the start, replaced atomically. A
/// directory this call creates gets mode 0700.
pub(crate) fn write_config(path: &Path, body: &Value) -> Result<(), Error> {
    let io =
        |error: std::io::Error| Error::Config(format!("cannot write {}: {error}", path.display()));
    let dir = path
        .parent()
        .ok_or_else(|| Error::Config("config path has no directory".to_owned()))?;
    create_private_dir(dir).map_err(io)?;
    write_private(path, body.to_string().as_bytes()).map_err(io)
}

/// What to do about a 401: give the config file in use a working token. A rotated token keeps the
/// device, so nothing waiting has to move.
pub(crate) fn auth_hint(config_path: Option<&Path>) -> String {
    const ROTATE: &str = "choose Rotate token for this device under Settings > Devices in the web \
         console (add a new device only if this one was revoked), then run \
         `cairn setup <server-url>` with that token";
    match config_path {
        Some(path) => format!(
            "check {}; {ROTATE} (set CAIRN_CONFIG to that file)",
            path.display()
        ),
        None => ROTATE.to_owned(),
    }
}

/// Creates `dir` and any missing parents with mode 0700; an existing directory keeps its mode.
pub(crate) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Replaces `path` with `body`, mode 0600 from the first byte. The data goes to a fresh
/// `<path>.tmp` (any existing one, including a symlink, is removed first, and creation fails
/// rather than follow one), then a rename replaces `path` itself, never a symlink's target.
pub fn write_private(path: &Path, body: &[u8]) -> std::io::Result<()> {
    let mut name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("path has no file name"))?
        .to_os_string();
    name.push(".tmp");
    let temporary = path.with_file_name(name);
    match fs::remove_file(&temporary) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temporary)?;
    let written = file.write_all(body).and_then(|()| file.sync_all());
    drop(file);
    written
        .and_then(|()| fs::rename(&temporary, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&temporary);
        })
}

/// One stderr line when a legacy client variable is present, including an empty or
/// whitespace-only export. The value is never read or printed.
pub fn warn_ignored_legacy_config() {
    let names: Vec<&str> = LEGACY_ENVS
        .into_iter()
        .filter(|name| std::env::var_os(name).is_some())
        .collect();
    if names.is_empty() {
        return;
    }
    let listed = names.join(" and ");
    eprintln!(
        "cairn: ignoring {listed}; the selected config file supplies the server URL and device credential"
    );
}

/// `CAIRN_CONFIG` when it is non-empty after trimming, otherwise [`config_path`].
pub fn selected_config_path() -> Result<PathBuf, Error> {
    if let Ok(value) = std::env::var(CONFIG_ENV) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    config_path()
}

/// `$XDG_CONFIG_HOME/cairn/config.json`, else `~/.config/cairn/config.json`, else `%APPDATA%`.
pub fn config_path() -> Result<PathBuf, Error> {
    if v2::on() {
        return v2::settings::file()
            .ok_or_else(|| Error::Config("no user config directory (set HOME)".to_owned()));
    }
    let env = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let base = env("XDG_CONFIG_HOME")
        .or_else(|| env("HOME").map(|home| home.join(".config")))
        .or_else(|| env("APPDATA"))
        .ok_or_else(|| Error::Config("no user config directory (set HOME)".to_owned()))?;
    Ok(base.join("cairn").join("config.json"))
}

fn normalize_url(url: &str) -> Result<String, Error> {
    let bad = |reason: &str| Error::Config(format!("invalid server URL: {reason}"));
    let uri: Uri = url.trim().parse().map_err(|_| bad("not a URL"))?;
    let authority = uri.authority().ok_or_else(|| bad("no host"))?;
    if authority.as_str().contains('@') {
        return Err(bad("credentials in the URL are not allowed"));
    }
    if uri.query().is_some() || url.contains('#') {
        return Err(bad("query and fragment are not allowed"));
    }
    match uri.scheme_str() {
        Some("https") => {}
        Some("http") if is_loopback(authority.host()) => {}
        Some("http") => {
            return Err(bad(
                "plain http is allowed only for loopback hosts; use https",
            ));
        }
        _ => return Err(bad("scheme must be https (or http on loopback)")),
    }
    let scheme = uri.scheme_str().unwrap_or("https");
    // Every route already starts with `/cairn-memory`, so a URL pasted with that suffix
    // would request `/cairn-memory/cairn-memory/...`. Drop it once, here.
    let path = uri.path().trim_end_matches('/');
    let path = path.strip_suffix("/cairn-memory").unwrap_or(path);
    Ok(format!("{scheme}://{authority}{path}"))
}

fn is_loopback(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

/// TLS for every agent: the system trust store, so a server behind a private CA works, and ring.
/// ureq names no provider by itself in this build, so an agent without this panics on https.
// rustls marks ring deprecated because it has no post-quantum key exchange; aws-lc-rs, which
// has it, needs a C and assembly build on every release target. Same TLS as 0.1.22.
#[expect(deprecated)]
fn tls() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(std::sync::Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .build()
}

/// Blocking REST client. It sends only the bearer token it was built with and never
/// follows a redirect, so the token cannot leave the configured origin.
pub struct Client {
    agent: ureq::Agent,
    timeout: Duration,
    base: String,
    token: String,
    config_path: Option<PathBuf>,
}

impl Client {
    pub fn new(config: Config) -> Self {
        Self::with_timeout(config, REQUEST_TIMEOUT)
    }

    pub fn with_timeout(config: Config, timeout: Duration) -> Self {
        Self::identified(config, timeout, "", ClientKind::Cli)
    }

    /// A client that says who it is on every request, `User-Agent: cairn/<version> (<agent>;
    /// <kind>)`, so the console can show each device's client version and check-ins. `agent` is
    /// The host agent when the caller knows it, else empty.
    pub fn identified(config: Config, timeout: Duration, agent: &str, kind: ClientKind) -> Self {
        let mut builder = ureq::Agent::config_builder()
            .user_agent(client_user_agent(env!("CARGO_PKG_VERSION"), agent, kind))
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(timeout))
            .tls_config(tls());
        // A loopback URL is plain http; never hand its token to an HTTP(S)_PROXY from the
        // environment. https through a proxy keeps ureq's default (the environment).
        if config.url.starts_with("http://") {
            builder = builder.proxy(None);
        }
        Self {
            agent: dial::agent(builder.build()),
            timeout,
            base: config.url,
            token: config.token,
            config_path: config.path,
        }
    }

    pub fn get(&self, path: &str) -> Result<Value, Error> {
        self.get_from(path, None).0
    }

    /// The same with `at`, and the server's error code.
    pub(crate) fn get_from(
        &self,
        path: &str,
        at: Option<&str>,
    ) -> (Result<Value, Error>, Option<String>) {
        let request = self.agent.get(format!("{}{path}", self.base));
        let request = if hook::budget::active() {
            let timeout = match self.hook_timeout() {
                Ok(timeout) => timeout,
                Err(error) => return (Err(error), None),
            };
            request.config().timeout_global(Some(timeout)).build()
        } else {
            request
        };
        let request = match at {
            Some(at) => request.header(cairn_core::v2::at::HEADER, at),
            None => request,
        };
        let mut code = None;
        let response = request.header("authorization", self.bearer()).call();
        (self.read(response, &mut code), code)
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<Value, Error> {
        self.post_with_code(path, body).0
    }

    /// The reply, the server's error code, and whether the request never left this machine.
    pub(crate) fn post_with_code(
        &self,
        path: &str,
        body: &Value,
    ) -> (Result<Value, Error>, Option<String>, bool) {
        self.post_from(path, body, None)
    }

    /// The same, and `at` says where the request comes from (0.2.0).
    pub(crate) fn post_from(
        &self,
        path: &str,
        body: &Value,
        at: Option<&str>,
    ) -> (Result<Value, Error>, Option<String>, bool) {
        let body = match serde_json::to_vec(body) {
            Ok(body) => body,
            Err(_) => {
                return (
                    Err(Error::Input("cannot encode request body".to_owned())),
                    None,
                    true,
                );
            }
        };
        let request = self.agent.post(format!("{}{path}", self.base));
        let request = if hook::budget::active() {
            let timeout = match self.hook_timeout() {
                Ok(timeout) => timeout,
                Err(error) => return (Err(error), None, true),
            };
            request.config().timeout_global(Some(timeout)).build()
        } else {
            request
        };
        let mut code = None;
        dial::reset();
        let response = request
            .header("authorization", self.bearer())
            .header("content-type", "application/json");
        let response = match at {
            Some(at) => response.header(cairn_core::v2::at::HEADER, at),
            None => response,
        }
        .send(body.as_slice());
        let unsent = response.as_ref().err().is_some_and(dial::unsent);
        let result = self.read(response, &mut code);
        (result, code, unsent)
    }

    /// A part of a file, as it is. Gives the server's error code too.
    pub(crate) fn send_bytes(
        &self,
        path: &str,
        at: &str,
        body: &[u8],
    ) -> (Result<Value, Error>, Option<String>) {
        let mut code = None;
        let response = self
            .agent
            .post(format!("{}{path}", self.base))
            .header("authorization", self.bearer())
            .header("content-type", "application/octet-stream")
            .header(cairn_core::v2::at::HEADER, at)
            .send(body);
        (self.read(response, &mut code), code)
    }

    /// The bytes of a file from a place in it. It may take as long as it takes: whoever reads notices when nothing
    /// comes any more.
    pub(crate) fn fetch(
        &self,
        path: &str,
        at: &str,
        from: u64,
    ) -> Result<impl std::io::Read + use<>, Error> {
        let request = self
            .agent
            .get(format!("{}{path}", self.base))
            .config()
            .timeout_global(None)
            .timeout_recv_response(Some(REQUEST_TIMEOUT))
            .timeout_recv_body(Some(FETCH_TIMEOUT))
            .build()
            .header("authorization", self.bearer())
            .header(cairn_core::v2::at::HEADER, at);
        let request = match from {
            0 => request,
            from => request.header("range", format!("bytes={from}-")),
        };
        let response = request
            .call()
            .map_err(|error| Error::Request(format!("request failed: {error}")))?;
        match response.status().as_u16() {
            200 if from == 0 => {}
            206 => {}
            // It would begin again and be added behind what is there.
            200 => {
                return Err(Error::Request(
                    "the server doesn't go on with a file".to_owned(),
                ));
            }
            _ => {
                return Err(self
                    .read(Ok(response), &mut None)
                    .err()
                    .unwrap_or_else(|| Error::Request("the server sent no file".to_owned())));
            }
        }
        Ok(response
            .into_body()
            .into_with_config()
            .limit(u64::MAX)
            .reader())
    }

    fn hook_timeout(&self) -> Result<Duration, Error> {
        let remaining = hook::budget::network(self.timeout);
        if remaining.is_zero() {
            return Err(Error::Request("hook time budget exhausted".to_owned()));
        }
        Ok(remaining)
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }

    fn read(
        &self,
        response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
        code: &mut Option<String>,
    ) -> Result<Value, Error> {
        let mut response =
            response.map_err(|error| Error::Request(format!("request failed: {error}")))?;
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            return Err(Error::Request(format!(
                "server redirected (HTTP {status}); redirects are not followed"
            )));
        }
        let text = match response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_string()
        {
            Ok(text) => text,
            // The status already says no; a body that fails to arrive does not turn a denial
            // into a network failure that is retried and counted.
            Err(_) if matches!(status, 401 | 403) => {
                let message = "the reply to this denial could not be read".to_owned();
                return Err(Error::Status {
                    status,
                    message: if status == 401 {
                        format!("{message}; {}", auth_hint(self.config_path.as_deref()))
                    } else {
                        message
                    },
                });
            }
            Err(error) => return Err(Error::Request(format!("cannot read response: {error}"))),
        };
        if (200..300).contains(&status) {
            return if text.trim().is_empty() {
                Ok(Value::Null)
            } else {
                serde_json::from_str(&text)
                    .map_err(|_| Error::Request("server returned invalid JSON".to_owned()))
            };
        }
        // The server's `{"error": ...}` text, or axum's plain-text rejection.
        let parsed = serde_json::from_str::<Value>(&text).ok().and_then(|value| {
            *code = value["code"].as_str().map(str::to_owned);
            value
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        let message = if status == 401 && code.as_deref() == Some("account_closed") {
            ACCOUNT_CLOSED.to_owned()
        } else if status == 401 {
            // Redact the whole body before the clip. A token that starts inside the
            // 300-character window must not survive as a prefix.
            let source = parsed.unwrap_or(text);
            let redacted = source.replace(&self.token, "[REDACTED]");
            let clipped: String = redacted.trim().chars().take(300).collect();
            let hint = auth_hint(self.config_path.as_deref());
            if clipped.is_empty() {
                hint
            } else {
                format!("{clipped}; {hint}")
            }
        } else {
            parsed
                .unwrap_or_else(|| text.trim().chars().take(300).collect())
                .replace(&self.token, "[REDACTED]")
        };
        Err(Error::Status { status, message })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    const TOKEN: &str = "cdt_secret_value_123";

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cairn-client-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// Serves one canned response and reports the request head it received.
    fn serve_once(response: String) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let read = stream.read(&mut buffer).unwrap();
            // A test that ignores the request head drops the receiver.
            let _ = sender.send(String::from_utf8_lossy(&buffer[..read]).into_owned());
            stream.write_all(response.as_bytes()).unwrap();
        });
        (url, receiver)
    }

    #[test]
    fn only_a_request_that_never_left_the_machine_is_reported_unsent() {
        let unsent = |url: &str| {
            let client =
                Client::with_timeout(Config::new(url, TOKEN).unwrap(), Duration::from_secs(10));
            client.post_with_code("/x", &json!({})).2
        };
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let refused = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        assert!(unsent(&refused), "connection refused");
        // RFC 6761: .invalid never resolves.
        assert!(unsent("https://cairn.invalid"), "no such host");
        // The server read the request and hung up, or answered: it may have acted.
        assert!(!unsent(&serve_once(String::new()).0), "hung up");
        let failed = "HTTP/1.1 500 X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
        assert!(!unsent(&serve_once(failed.to_owned()).0), "server error");
        for (message, expected) in [
            ("invalid peer certificate: Expired", true),
            ("received fatal alert: BadRecordMac", false),
        ] {
            let error = std::io::Error::new(std::io::ErrorKind::InvalidData, message);
            dial::reset();
            assert_eq!(dial::unsent(&ureq::Error::Io(error)), expected, "{message}");
        }
    }

    #[test]
    fn both_agents_start_tls_on_an_https_url() {
        // ureq panics when no crypto provider is named, and only on https: the http tests
        // never get that far.
        let api = |url: &str| {
            let client =
                Client::with_timeout(Config::new(url, TOKEN).unwrap(), Duration::from_secs(10));
            client.post_with_code("/x", &json!({})).0.is_err()
        };
        let updater = |url: &str| {
            let agent = update::agent(url, Duration::from_secs(10));
            agent.get(url).call().is_err()
        };
        for request in [&api as &dyn Fn(&str) -> bool, &updater] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("https://{}", listener.local_addr().unwrap());
            let first = thread::spawn(move || {
                let mut byte = [0u8];
                listener.accept().unwrap().0.read_exact(&mut byte).unwrap();
                byte[0]
            });
            assert!(request(&url));
            // 22 opens a TLS handshake record.
            assert_eq!(first.join().unwrap(), 22);
        }
    }

    #[test]
    fn the_nudge_opt_out_is_read_from_the_file() {
        let path = temp_dir("nudge").join("cairn").join("config.json");
        let new = || Config::new("https://cairn.example.test", TOKEN).unwrap();
        new().save(&path).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("nudge"));
        fs::write(
            &path,
            format!(r#"{{"url":"https://cairn.example.test","token":"{TOKEN}","nudge":false}}"#),
        )
        .unwrap();
        assert!(!Config::load_from(&path).unwrap().nudge);
        assert!(new().nudge && Config::load_from(&temp_dir("nudge-none").join("x")).is_err());
    }

    #[test]
    fn setup_writes_a_private_config_that_loads_back() {
        let path = temp_dir("perms").join("cairn").join("config.json");
        Config::new("https://cairn.example.test/", TOKEN)
            .unwrap()
            .save(&path)
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        // Overwriting keeps the mode and leaves no temporary file.
        Config::new("https://cairn.example.test/", TOKEN)
            .unwrap()
            .save(&path)
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert!(!path.with_extension("json.tmp").exists());
        let loaded = Config::load_from(&path).unwrap();
        assert_eq!(loaded.url(), "https://cairn.example.test");
        assert_eq!(loaded.token, TOKEN);
        assert_eq!(loaded.path(), Some(path.as_path()));
        let _ = fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn a_missing_config_file_names_setup_and_the_selected_path() {
        let missing = temp_dir("env-none").join("config.json");
        let error = Config::load_from(&missing).unwrap_err();
        let text = error.to_string();
        assert!(text.contains("cairn setup"), "{text}");
        assert!(text.contains(&missing.display().to_string()), "{text}");
    }

    #[test]
    fn http_401_names_the_selected_config_and_hides_the_token() {
        let path = temp_dir("unauthorized").join("config.json");
        Config::new("https://cairn.example.test", TOKEN)
            .unwrap()
            .save(&path)
            .unwrap();
        let body = format!(r#"{{"error":"rejected {TOKEN}"}}"#);
        let (url, _) = serve_once(format!(
            "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        ));
        let mut config = Config::load_from(&path).unwrap();
        config.url = url;
        let error = Client::new(config)
            .get("/cairn-memory/auth/me")
            .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("HTTP 401"), "{text}");
        assert!(text.contains(&path.display().to_string()), "{text}");
        assert!(text.contains("cairn setup <server-url>"), "{text}");
        assert!(!text.contains(TOKEN), "{text}");
        assert!(text.contains("[REDACTED]"), "{text}");
        assert!(text.contains("CAIRN_CONFIG"), "{text}");
    }

    #[test]
    fn plain_text_401_redacts_a_token_that_crosses_the_clip() {
        let path = temp_dir("unauthorized-plain").join("config.json");
        Config::new("https://cairn.example.test", TOKEN)
            .unwrap()
            .save(&path)
            .unwrap();
        // The raw token crosses the 300-character clip, and the replacement still fits.
        let filler = "x".repeat(285);
        let body = format!("{filler}{TOKEN}TAIL");
        let start = body.find(TOKEN).unwrap();
        assert!(start < 300 && start + TOKEN.len() > 300, "{body}");
        let (url, _) = serve_once(format!(
            "HTTP/1.1 401 Unauthorized\r\ncontent-type: text/plain\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        ));
        let mut config = Config::load_from(&path).unwrap();
        config.url = url;
        let error = Client::new(config)
            .get("/cairn-memory/auth/me")
            .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("HTTP 401"), "{text}");
        assert!(text.contains(&path.display().to_string()), "{text}");
        assert!(text.contains("set CAIRN_CONFIG to that file"), "{text}");
        assert!(text.contains("[REDACTED]"), "{text}");
        assert!(!text.contains(TOKEN), "{text}");
        assert!(!text.contains(&TOKEN[..8]), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn private_writes_ignore_planted_temp_files_and_never_follow_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let dir = temp_dir("planted");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let temporary = dir.join("config.json.tmp");

        // A stale temporary with loose permissions must not keep them.
        fs::write(&temporary, "stale").unwrap();
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o666)).unwrap();
        write_private(&path, b"one").unwrap();
        assert_eq!(
            (mode(&path), fs::read(&path).unwrap()),
            (0o600, b"one".to_vec())
        );
        assert!(!temporary.exists());

        // A symlink planted at the temporary name is replaced, not written through.
        let victim = dir.join("victim");
        fs::write(&victim, "keep").unwrap();
        symlink(&victim, &temporary).unwrap();
        write_private(&path, b"two").unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"keep");

        // A symlink at the destination is replaced, and its target is left alone.
        fs::remove_file(&path).unwrap();
        symlink(&victim, &path).unwrap();
        write_private(&path, b"three").unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert!(
            !fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            (mode(&path), fs::read(&path).unwrap()),
            (0o600, b"three".to_vec())
        );

        // Created config directories are private; existing ones are untouched.
        let nested = dir.join("a").join("b").join("config.json");
        Config::new("https://cairn.example.test", TOKEN)
            .unwrap()
            .save(&nested)
            .unwrap();
        assert_eq!(mode(&dir.join("a")), 0o700);
        assert_eq!(mode(&dir.join("a").join("b")), 0o700);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plain_http_is_loopback_only() {
        for ok in [
            "https://cairn.example.test",
            "https://cairn.example.test:8443/base/",
            "http://127.0.0.1:3111",
            "http://localhost:3111",
            "http://[::1]:3111",
        ] {
            assert!(Config::new(ok, TOKEN).is_ok(), "{ok}");
        }
        for bad in [
            "http://cairn.example.test",
            "http://192.168.1.10:3111",
            "http://127.0.0.1.evil.test",
            "http://localhost.evil.test",
            "ftp://127.0.0.1",
            "https://user:pass@cairn.example.test",
            "https://cairn.example.test/?token=1",
            "cairn.example.test",
            "",
        ] {
            assert!(Config::new(bad, TOKEN).is_err(), "{bad}");
        }
        assert!(Config::new("https://cairn.example.test", "  ").is_err());
    }

    #[test]
    fn requests_say_which_client_and_agent_they_come_from() {
        for (agent, kind, expected) in [
            ("", ClientKind::Cli, "cairn/VERSION (cli)"),
            ("claude", ClientKind::Hook, "cairn/VERSION (claude; hook)"),
            ("", ClientKind::Mcp, "cairn/VERSION (mcp)"),
            ("not-an-agent", ClientKind::Hook, "cairn/VERSION (hook)"),
        ] {
            let (url, request) =
                serve_once("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}".to_owned());
            let client = Client::identified(
                Config::new(&url, TOKEN).unwrap(),
                Duration::from_secs(5),
                agent,
                kind,
            );
            client.get("/cairn-memory/auth/me").unwrap();
            let sent = request.recv().unwrap().to_ascii_lowercase();
            let expected = expected.replace("VERSION", env!("CARGO_PKG_VERSION"));
            assert!(
                sent.contains(&format!("user-agent: {expected}")),
                "{expected}: {sent}"
            );
        }
    }

    #[test]
    fn a_base_path_is_kept_and_prefixes_every_request() {
        for (given, kept) in [
            (
                "https://cairn.example.test/agent",
                "https://cairn.example.test/agent",
            ),
            (
                "https://cairn.example.test/agent/",
                "https://cairn.example.test/agent",
            ),
            (
                " https://cairn.example.test/ ",
                "https://cairn.example.test",
            ),
        ] {
            assert_eq!(Config::new(given, TOKEN).unwrap().url(), kept, "{given}");
        }
        assert!(Config::new("https://cairn.example.test/agent#x", TOKEN).is_err());
        assert!(Config::new("https://cairn.example.test/agent?x=1", TOKEN).is_err());
        let (url, request) =
            serve_once("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}".to_owned());
        let client = Client::new(Config::new(&format!("{url}/agent/"), TOKEN).unwrap());
        client.get("/cairn-memory/auth/me").unwrap();
        assert!(
            request
                .recv()
                .unwrap()
                .starts_with("GET /agent/cairn-memory/auth/me ")
        );
    }

    #[test]
    fn a_url_ending_in_the_api_prefix_is_not_prefixed_twice() {
        for (given, kept) in [
            (
                "http://127.0.0.1:58080/cairn-memory",
                "http://127.0.0.1:58080",
            ),
            (
                "http://127.0.0.1:58080/cairn-memory/",
                "http://127.0.0.1:58080",
            ),
            (
                "https://cairn.example.test/agent/cairn-memory",
                "https://cairn.example.test/agent",
            ),
            ("http://127.0.0.1:58080", "http://127.0.0.1:58080"),
            (
                "https://cairn.example.test/agent",
                "https://cairn.example.test/agent",
            ),
            (
                "https://cairn.example.test/not-cairn-memory",
                "https://cairn.example.test/not-cairn-memory",
            ),
        ] {
            assert_eq!(Config::new(given, TOKEN).unwrap().url(), kept, "{given}");
        }
        let (url, request) =
            serve_once("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}".to_owned());
        let client = Client::new(Config::new(&format!("{url}/cairn-memory"), TOKEN).unwrap());
        client.get("/cairn-memory/health").unwrap();
        assert!(
            request
                .recv()
                .unwrap()
                .starts_with("GET /cairn-memory/health ")
        );
    }

    #[test]
    fn debug_and_errors_never_show_the_token() {
        let config = Config::new("http://127.0.0.1:1", TOKEN).unwrap();
        assert!(!format!("{config:?}").contains(TOKEN));
        // Nothing listens on port 1, so the request fails; the error must not echo the token.
        let error = Client::new(config)
            .get("/cairn-memory/auth/me")
            .unwrap_err();
        assert!(!error.to_string().contains(TOKEN), "{error}");
    }

    #[test]
    fn a_redirect_is_refused_and_the_other_origin_is_never_contacted() {
        let (other_url, other_request) =
            serve_once("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}".to_owned());
        let redirect = format!(
            "HTTP/1.1 302 Found\r\nlocation: {other_url}/stolen\r\ncontent-length: 0\r\n\r\n"
        );
        let (url, first_request) = serve_once(redirect);
        let client = Client::new(Config::new(&url, TOKEN).unwrap());
        let error = client
            .post("/cairn-memory/search", &json!({"query": "q"}))
            .unwrap_err();
        assert!(
            error.to_string().contains("redirects are not followed"),
            "{error}"
        );
        assert!(!error.to_string().contains(TOKEN));
        assert!(
            first_request
                .recv()
                .unwrap()
                .contains(&format!("Bearer {TOKEN}"))
        );
        assert!(
            other_request
                .recv_timeout(Duration::from_millis(300))
                .is_err()
        );
    }

    #[test]
    fn a_denial_with_an_unreadable_body_stays_a_denial() {
        for status in [401, 403] {
            let (url, _) = serve_once(format!(
                "HTTP/1.1 {status} X\r\ncontent-length: 100\r\n\r\nabc"
            ));
            let client = Client::new(Config::new(&url, TOKEN).unwrap());
            let error = client.get("/cairn-memory/auth/audit").unwrap_err();
            assert!(
                matches!(error, Error::Status { status: s, .. } if s == status),
                "{status}: {error:?}"
            );
            assert!(!error.to_string().contains(TOKEN), "{error}");
        }
        // Another status keeps reporting the failed read.
        let (url, _) = serve_once("HTTP/1.1 500 X\r\ncontent-length: 100\r\n\r\nabc".to_owned());
        let error = Client::new(Config::new(&url, TOKEN).unwrap())
            .get("/cairn-memory/auth/audit")
            .unwrap_err();
        assert!(matches!(error, Error::Request(_)), "{error:?}");
    }

    #[test]
    fn server_error_text_is_surfaced_and_no_content_is_null() {
        let body = r#"{"error":"web console session required; device tokens cannot do this"}"#;
        let (url, request) = serve_once(format!(
            "HTTP/1.1 403 Forbidden\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        ));
        let client = Client::new(Config::new(&url, TOKEN).unwrap());
        let error = client.get("/cairn-memory/auth/audit").unwrap_err();
        assert!(matches!(error, Error::Status { status: 403, .. }));
        assert!(error.to_string().contains("device tokens cannot do this"));
        assert!(
            request
                .recv()
                .unwrap()
                .starts_with("GET /cairn-memory/auth/audit ")
        );

        let (url, _) = serve_once("HTTP/1.1 204 No Content\r\n\r\n".to_owned());
        let client = Client::new(Config::new(&url, TOKEN).unwrap());
        assert_eq!(
            client
                .post("/cairn-memory/forget", &json!({"id": "x"}))
                .unwrap(),
            Value::Null
        );
    }
}
