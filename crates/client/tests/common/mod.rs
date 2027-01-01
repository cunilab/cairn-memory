//! Shared harness: the real `cairn` binary against an in-process Cairn server on a `TestDb`
//! schema. Web-side setup (accounts, devices) uses a session token, as the web console does;
//! the agent side only ever holds a device token.
#![allow(dead_code)]

pub mod desk;
pub mod home;

use cairn_client::{Client, Config};
use cairn_server::{AppState, router};
use cairn_store::Store;
use cairn_store::testing::TestDb;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, mpsc};
use std::thread;
use std::time::Duration;

/// Test servers' URLs: a hook that talks to one runs with a recall deadline a starved machine
/// cannot miss. A hook that talks to a fake server keeps the product's deadlines, which the
/// stalled-server tests measure.
static REAL_SERVERS: Mutex<Vec<String>> = Mutex::new(Vec::new());
const PATIENT_MS: &str = "30000";

pub const PASSWORD: &str = "correct horse battery staple";

/// A route suffix and how long the server holds its answer back once the handler has finished, so
/// the client sees a reply that the server has already committed arrive late.
pub type Stall = Arc<Mutex<Option<(String, Duration)>>>;

async fn stall_after(
    axum::extract::State(stall): axum::extract::State<Stall>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let path = request.uri().path().to_owned();
    let response = next.run(request).await;
    let hold = stall
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|(suffix, hold)| path.ends_with(suffix.as_str()).then_some(*hold));
    if let Some(hold) = hold {
        tokio::time::sleep(hold).await;
    }
    response
}

/// A fault the server injects on one route: it answers `status` instead of the handler's reply,
/// before the handler runs or, with `after_commit`, once its effects are committed (a lost
/// reply). It applies to requests whose `entries` list is at least `min_entries` long, `times`
/// times in all.
pub struct Rule {
    pub suffix: &'static str,
    pub status: u16,
    pub after_commit: bool,
    pub min_entries: usize,
    /// Only requests whose body contains this text.
    pub needle: Option<&'static str>,
    pub times: usize,
}

/// Every request the server saw, as `(path, status the client received)`, and the faults to
/// inject. Deterministic: a fault fires on the matching request, never on a timer.
#[derive(Default)]
pub struct Tap {
    pub log: Mutex<Vec<(String, u16, usize)>>,
    pub rules: Mutex<Vec<Rule>>,
    /// While set, `/health` answers as 0.1.21 does, the last release without the ordered routes:
    /// a test sets it while its rules play that release.
    pub old_release: AtomicBool,
}

async fn tap_requests(
    axum::extract::State(tap): axum::extract::State<Arc<Tap>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX)
        .await
        .unwrap_or_default();
    let entries = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|body| body["entries"].as_array().map(Vec::len))
        .unwrap_or(0);
    let path = parts.uri.path().to_owned();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if path.ends_with("/health") && tap.old_release.load(Ordering::SeqCst) {
        tap.log.lock().unwrap().push((path, 200, entries));
        return axum::response::Response::builder()
            .body(axum::body::Body::from(
                r#"{"service":"cairn-server","version":"0.1.21"}"#,
            ))
            .unwrap();
    }
    let fault = {
        let mut rules = tap.rules.lock().unwrap();
        rules
            .iter_mut()
            .find(|rule| {
                path.ends_with(rule.suffix)
                    && rule.times > 0
                    && entries >= rule.min_entries
                    && rule.needle.is_none_or(|needle| text.contains(needle))
            })
            .map(|rule| {
                rule.times -= 1;
                (rule.status, rule.after_commit)
            })
    };
    let request = axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes));
    let response = match fault {
        Some((status, false)) => {
            tap.log.lock().unwrap().push((path, status, entries));
            return axum::response::Response::builder()
                .status(status)
                .body(axum::body::Body::from(r#"{"error":"injected"}"#))
                .unwrap();
        }
        Some((status, true)) => {
            let _ = next.run(request).await;
            tap.log.lock().unwrap().push((path, status, entries));
            return axum::response::Response::builder()
                .status(status)
                .body(axum::body::Body::from(r#"{"error":"injected"}"#))
                .unwrap();
        }
        None => next.run(request).await,
    };
    tap.log
        .lock()
        .unwrap()
        .push((path, response.status().as_u16(), entries));
    response
}

/// A server on a random port over a fresh test schema. Dropping it stops the server and drops
/// the schema.
pub struct Server {
    pub url: String,
    pub store: Store,
    pub tap: Arc<Tap>,
    state: AppState,
    handle: tokio::runtime::Handle,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Server {
    /// `None` when no test database is configured (the test is skipped).
    pub fn start() -> Option<Self> {
        Self::start_with(Stall::default())
    }

    /// A server of 0.2.0.
    pub fn start_v2() -> Option<Self> {
        Self::start_on(Stall::default(), true)
    }

    /// Like `start`, with replies held back as `stall` says.
    pub fn start_with(stall: Stall) -> Option<Self> {
        Self::start_on(stall, false)
    }

    fn start_on(stall: Stall, v2: bool) -> Option<Self> {
        // Debug builds only: the server reads it per request. Set once, before any server runs.
        static PATIENT: Once = Once::new();
        PATIENT.call_once(|| unsafe {
            std::env::set_var("CAIRN_TEST_RECALL_TIMEOUT_MS", PATIENT_MS);
        });
        let (sender, receiver) = mpsc::channel();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let tap = Arc::new(Tap::default());
        let served = tap.clone();
        let thread = thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(async {
                let Some(db) = TestDb::new().await else {
                    sender.send(None).unwrap();
                    return;
                };
                let mut state = AppState::new(db.store.clone(), None);
                let shelf = std::env::temp_dir().join(format!("cairn-files-{}", db.store.schema()));
                if v2 {
                    db.store.migrate_v2().await.expect("the tables of 0.2.0");
                    let passwords = cairn_store::v2::Passwords::default();
                    let v2 = cairn_store::v2::V2::open(&db.store, db.url(), &passwords).await;
                    state = state.with_v2(Some(v2.expect("the logins of 0.2.0")));
                    state.anybody_first = true;
                    let files = cairn_store::files::Files::new(&db.store, shelf.clone(), None);
                    // How full the disk of a test is says nothing.
                    state.files = Some(files.with_room(|_| None));
                }
                let app = router(state.clone())
                    .layer(axum::middleware::from_fn_with_state(stall, stall_after))
                    .layer(axum::middleware::from_fn_with_state(served, tap_requests));
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let up = (
                    listener.local_addr().unwrap(),
                    db.store.clone(),
                    state,
                    tokio::runtime::Handle::current(),
                );
                sender.send(Some(up)).unwrap();
                axum::serve(listener, app)
                    .with_graceful_shutdown(async {
                        let _ = stopped.await;
                    })
                    .await
                    .unwrap();
                db.finish().await;
            });
        });
        match receiver.recv().unwrap() {
            Some((addr, store, state, handle)) => Some(Self {
                url: register_real(format!("http://{addr}")),
                store,
                tap,
                state,
                handle,
                stop: Some(stop),
                thread: Some(thread),
            }),
            None => {
                thread.join().unwrap();
                None
            }
        }
    }

    /// How many requests ended with `path`, and how many entries each carried.
    pub fn seen(&self, suffix: &str) -> Vec<(u16, usize)> {
        self.tap
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|(path, ..)| path.ends_with(suffix))
            .map(|(_, status, entries)| (*status, *entries))
            .collect()
    }

    /// Injects `rule` on the next matching requests.
    pub fn inject(&self, rule: Rule) {
        self.tap.rules.lock().unwrap().push(rule);
    }

    /// How many times agents fetched `memory_id`, read as its owner.
    pub fn fetched(&self, person_id: &str, memory_id: &str) -> u32 {
        self.handle
            .block_on(self.store.get(person_id, memory_id))
            .unwrap()
            .usage
            .fetched
    }

    pub fn distill(&self, person_id: &str, session: &str) -> usize {
        self.handle
            .block_on(self.store.distill_session(person_id, session))
            .unwrap()
            .notes
    }

    /// The jobs that a running server does every two seconds.
    pub fn jobs(&self) {
        self.handle
            .block_on(cairn_server::worker::tick(&self.state));
    }

    /// Runs `future` on the server runtime that owns the pool.
    pub fn block_on<T>(&self, future: impl std::future::Future<Output = T>) -> T {
        self.handle.block_on(future)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        forget_real(&self.url);
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The directories this test thread made, removed when the thread ends: a passing test, a
/// failing one and a panic all end their thread.
struct Cleanup(std::cell::RefCell<Vec<PathBuf>>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for dir in self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

thread_local! {
    static CLEANUP: Cleanup = const { Cleanup(std::cell::RefCell::new(Vec::new())) };
}

/// A fresh directory, removed when the calling test thread ends.
pub fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cairn-agent-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    CLEANUP.with(|cleanup| cleanup.0.borrow_mut().push(dir.clone()));
    dir
}

pub fn web(url: &str, token: &str) -> Client {
    Client::new(Config::new(url, token).unwrap())
}

/// The real binary with a clean environment, see [`isolate`].
pub fn command(config_home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cairn"));
    isolate(&mut command, config_home);
    command
}

/// A fixture backed by the real server: its hooks are followed by a drain pass.
pub fn register_real(url: String) -> String {
    REAL_SERVERS.lock().unwrap().push(url.clone());
    url
}

/// Takes a server off the list before it stops: its port is free from then on, and the system can
/// give it to the fake server of a later test.
pub fn forget_real(url: &str) {
    REAL_SERVERS.lock().unwrap().retain(|real| real != url);
}

pub fn is_real_fixture(home: &Path) -> bool {
    let config = std::fs::read_to_string(home.join("cairn/config.json")).unwrap_or_default();
    REAL_SERVERS
        .lock()
        .unwrap()
        .iter()
        .any(|url| config.contains(url))
}

/// Marks a fixture that talks to a fake server: its hooks are followed by a drain pass, too.
pub fn drain_after_hooks(home: &Path) {
    std::fs::write(home.join(".drain-after-hook"), "").unwrap();
}

pub fn drain_outbox(home: &Path) {
    let output = command(home).args(["outbox", "drain"]).output().unwrap();
    assert!(
        output.status.success(),
        "outbox drain: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// No inherited `CAIRN_*` variable of the developer (their URL, token, config or outbox), and
/// `HOME`, `XDG_CONFIG_HOME` and the other config roots inside `config_home`, which must be
/// under the temporary directory. A test that would reach a path outside it fails here, before
/// anything is spawned.
pub fn isolate(command: &mut Command, config_home: &Path) {
    let temporary = std::env::temp_dir().canonicalize().unwrap();
    // The folder may not exist yet: resolve its nearest existing ancestor.
    let existing = config_home
        .ancestors()
        .find(|dir| dir.exists())
        .and_then(|dir| dir.canonicalize().ok());
    let inside = existing.is_some_and(|home| home.starts_with(&temporary));
    assert!(
        inside,
        "{} is not inside the temporary directory {}",
        config_home.display(),
        temporary.display()
    );
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("CAIRN_") {
            command.env_remove(name);
        }
    }
    command
        .env("HOME", config_home)
        .env("USERPROFILE", config_home)
        .env("APPDATA", config_home)
        .env("XDG_CONFIG_HOME", config_home)
        .env("XDG_STATE_HOME", config_home.join("state"))
        .env("LOCALAPPDATA", config_home.join("state"))
        .env("CAIRN_TEST_OUTBOX_MANUAL", "1")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .env_remove("GROK_HOME")
        .env_remove("HERMES_HOME")
        .env_remove("HERMES_DATA_DIR_SUFFIX")
        .env("CAIRN_NO_UPDATE_CHECK", "1");
    if is_real_fixture(config_home) {
        command.env("CAIRN_TEST_RECALL_TIMEOUT_MS", PATIENT_MS);
    }
}

/// Runs `command` with `input` as its whole stdin. A hook of a real-server fixture is followed by
/// one drain pass, the way the detached drainer that every hook starts follows it in production;
/// a hook that injects a fault, or sets `CAIRN_TEST_NO_DRAIN`, is left alone.
pub fn with_stdin(command: &mut Command, input: &str) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A command that rejects its arguments exits without reading stdin: ignore the broken pipe.
    let _ = writeln!(child.stdin.take().unwrap(), "{input}");
    let output = child.wait_with_output().unwrap();
    let env = |name: &str| {
        command
            .get_envs()
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value)
    };
    if command.get_args().next().is_some_and(|arg| arg == "hook")
        && env("CAIRN_TEST_OUTBOX_FAULT").is_none()
        && env("CAIRN_TEST_NO_DRAIN").is_none()
        && let Some(home) = env("HOME").map(PathBuf::from)
        && (is_real_fixture(&home) || home.join(".drain-after-hook").exists())
    {
        drain_outbox(&home);
    }
    output
}

/// A git checkout named `repo` under a fresh directory (the repository name is `local:repo`,
/// so two checkouts of the same project agree on it).
pub fn checkout(name: &str) -> PathBuf {
    let dir = temp_dir(name).join("repo");
    std::fs::create_dir_all(&dir).unwrap();
    let git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.email", "t@example.test"]);
    git(&["config", "user.name", "t"]);
    git(&["commit", "-q", "--allow-empty", "-m", "init"]);
    dir
}

/// One agent: its own config home and device token.
pub struct Agent {
    pub home: PathBuf,
    pub token: String,
}

impl Agent {
    pub fn setup(name: &str, url: &str, token: &str) -> Self {
        let home = temp_dir(name);
        let output = with_stdin(command(&home).args(["setup", url]), token);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains(token));
        Self {
            home,
            token: token.to_owned(),
        }
    }

    pub fn run(&self, args: &[&str]) -> Output {
        command(&self.home).args(args).output().unwrap()
    }

    pub fn run_in(&self, dir: &Path, args: &[&str]) -> Output {
        command(&self.home)
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap()
    }

    /// The command's stdout as JSON; it must succeed.
    pub fn json_in(&self, dir: &Path, args: &[&str]) -> Value {
        let output = self.run_in(dir, args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {stderr}");
        assert!(!stderr.contains(&self.token));
        serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
    }

    pub fn mcp_in(&self, dir: &Path) -> Mcp {
        self.mcp_with_env(dir, &[])
    }

    pub fn mcp_with_env(&self, dir: &Path, envs: &[(&str, &str)]) -> Mcp {
        let mut command = command(&self.home);
        command.envs(envs.iter().copied());
        let mut child = command
            .current_dir(dir)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut mcp = Mcp {
            child,
            stdin,
            stdout,
            next_id: 1,
        };
        mcp.request("initialize", json!({"protocolVersion": "2025-06-18"}));
        writeln!(
            mcp.stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        mcp
    }
}

pub struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Mcp {
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.stdin, "{line}").unwrap();
        let mut response = String::new();
        self.stdout.read_line(&mut response).unwrap();
        serde_json::from_str(&response).unwrap()
    }

    /// The raw `tools/call` result.
    pub fn tool(&mut self, name: &str, arguments: Value) -> Value {
        self.request("tools/call", json!({"name": name, "arguments": arguments}))["result"].clone()
    }

    /// A successful call's `content[0].text`, parsed.
    pub fn ok(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.tool(name, arguments);
        assert!(result.get("isError").is_none(), "{name}: {result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn device_token(web: &Client, name: &str) -> String {
    let registered = web
        .post("/cairn-memory/devices/register", &json!({"name": name}))
        .unwrap();
    registered["token"].as_str().unwrap().to_owned()
}

/// An owner and a member, each with a web session, a person id, and a configured agent.
pub struct Team {
    pub owner_web: Client,
    pub owner_id: String,
    pub owner: Agent,
    pub member: Agent,
}

pub fn team(url: &str, label: &str) -> Team {
    let anonymous = web(url, "none");
    let boot = anonymous
        .post(
            "/cairn-memory/auth/bootstrap",
            &json!({"email": "owner@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let owner_web = web(url, boot["token"].as_str().unwrap());
    owner_web
        .post(
            "/cairn-memory/auth/register",
            &json!({"email": "member@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let login = anonymous
        .post(
            "/cairn-memory/auth/login",
            &json!({"email": "member@example.test", "password": PASSWORD}),
        )
        .unwrap();
    let member_web = web(url, login["token"].as_str().unwrap());
    let owner_id = owner_web.get("/cairn-memory/auth/me").unwrap()["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    Team {
        owner: Agent::setup(
            &format!("{label}-owner"),
            url,
            &device_token(&owner_web, "owner agent"),
        ),
        member: Agent::setup(
            &format!("{label}-member"),
            url,
            &device_token(&member_web, "member agent"),
        ),
        owner_web,
        owner_id,
    }
}

/// `cairn init` in a fresh checkout for the owner, then the same project file in a second
/// checkout that the member joins. Returns (owner dir, member dir, project id).
pub fn shared_project(team: &Team, label: &str) -> (PathBuf, PathBuf, String) {
    let owner_dir = checkout(&format!("{label}-a"));
    let member_dir = checkout(&format!("{label}-b"));
    let init = team.owner.run_in(&owner_dir, &["init", "Cairn Demo"]);
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let file = std::fs::read_to_string(owner_dir.join(".cairn/project.json")).unwrap();
    std::fs::create_dir_all(member_dir.join(".cairn")).unwrap();
    std::fs::write(member_dir.join(".cairn/project.json"), &file).unwrap();
    let joined = team.member.run_in(&member_dir, &["init"]);
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    let id = serde_json::from_str::<Value>(&file).unwrap()["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    (owner_dir, member_dir, id)
}

/// Lets the next drain retry `session` now: the checkpoint's backoff is a wall-clock time, and a
/// test does not sleep.
pub fn expire_backoff(home: &Path, session: &str) {
    edit_checkpoint(home, session, |state| {
        state["retry_at"] = json!(0);
        state["retry_count"] = json!(0);
    });
}

/// Rewrites the saved position of `session`, to move a stored time.
pub fn edit_checkpoint(home: &Path, session: &str, edit: impl Fn(&mut Value)) {
    let name = cairn_core::id::sha256_hex(&[session]);
    for origin in std::fs::read_dir(home.join("state/cairn/spool"))
        .unwrap()
        .flatten()
    {
        for journals in ["sessions", "imported"] {
            let path = origin.path().join(journals).join(&name).join("checkpoint");
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut state: Value = serde_json::from_str(&text).unwrap();
            edit(&mut state);
            std::fs::write(&path, state.to_string()).unwrap();
        }
    }
}
