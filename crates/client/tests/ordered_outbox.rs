mod common;

use common::{Agent, Rule, Server, command, temp_dir, with_stdin};
use serde_json::json;
use std::sync::atomic::Ordering;

fn hook(
    agent: &Agent,
    event: &str,
    session: &str,
    prompt: &str,
    fault: Option<&str>,
) -> std::process::Output {
    let mut run = command(&agent.home);
    run.env("XDG_STATE_HOME", agent.home.join("state"))
        .env("LOCALAPPDATA", agent.home.join("state"))
        .env("CAIRN_TEST_NO_DRAIN", "1")
        .args(["hook", event, "--agent", "claude"]);
    if let Some(fault) = fault {
        run.env("CAIRN_TEST_OUTBOX_FAULT", fault);
    }
    with_stdin(
        &mut run,
        &json!({
            "session_id": session, "cwd": agent.home, "prompt": prompt,
            "source": if event == "SessionStart" { "compact" } else { "" }
        })
        .to_string(),
    )
}

fn drain_with_fault(agent: &Agent, fault: &str) -> std::process::Output {
    command(&agent.home)
        .env("XDG_STATE_HOME", agent.home.join("state"))
        .env("LOCALAPPDATA", agent.home.join("state"))
        .env("CAIRN_TEST_OUTBOX_FAULT", fault)
        .args(["outbox", "drain"])
        .output()
        .unwrap()
}

/// Every file of the agent's spool, with its path below the spool root.
fn spool_files(agent: &Agent) -> Vec<String> {
    fn walk(root: &std::path::Path, dir: &std::path::Path, found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, found);
            } else {
                found.push(path.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    let root = agent.home.join("state/cairn/spool");
    let mut found = Vec::new();
    walk(&root, &root, &mut found);
    found
}

/// The files of every session directory, keyed by the directory's name.
fn session_files(agent: &Agent) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut found: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for path in spool_files(agent) {
        let parts: Vec<&str> = path.split(['/', '\\']).collect();
        if let Some(at) = parts.iter().position(|part| *part == "sessions")
            && parts.len() > at + 2
        {
            found
                .entry(parts[at + 1].to_owned())
                .or_default()
                .push(parts[at + 2..].join("/"));
        }
    }
    found
}

/// Lets the next drain retry now: see [`common::expire_backoff`].
fn expire_backoff(agent: &Agent, session: &str) {
    common::expire_backoff(&agent.home, session);
}

/// Starts `args` blocked at fixture `point` until the returned gate is dropped, and waits for it
/// to report that it got there.
fn paused(
    owner: &Agent,
    args: &[&str],
    stdin: Option<String>,
    point: &str,
) -> (std::process::Child, std::fs::File) {
    paused_in(command(&owner.home), owner, args, stdin, point)
}

/// Like [`paused`], with `run` as the program.
fn paused_in(
    mut run: std::process::Command,
    owner: &Agent,
    args: &[&str],
    stdin: Option<String>,
    point: &str,
) -> (std::process::Child, std::fs::File) {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let path = owner.home.join(format!("{point}.lock"));
    let gate = std::fs::File::create(&path).unwrap();
    gate.lock().unwrap();
    run.args(args)
        .env("XDG_STATE_HOME", owner.home.join("state"))
        .env("LOCALAPPDATA", owner.home.join("state"))
        .env("CAIRN_TEST_OUTBOX_FAULT", point)
        .env("CAIRN_TEST_OUTBOX_BARRIER", &path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = run.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    if let Some(body) = stdin {
        writeln!(input, "{body}").unwrap();
    }
    drop(input);
    let mut line = String::new();
    // The pipe stays open on the child: a later write to a closed stderr would kill it.
    BufReader::new(child.stderr.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line.trim(), format!("outbox fixture reached {point}"));
    (child, gate)
}

fn prompt_payload(owner: &Agent, session: &str, text: &str) -> String {
    json!({"session_id": session, "cwd": owner.home, "prompt": text}).to_string()
}

fn session_dir(agent: &Agent, session: &str) -> std::path::PathBuf {
    let name = cairn_core::id::sha256_hex(&[session]);
    let spool = agent.home.join("state/cairn/spool");
    std::fs::read_dir(spool)
        .unwrap()
        .flatten()
        .map(|origin| origin.path().join("sessions").join(&name))
        .find(|dir| dir.join("checkpoint").exists())
        .unwrap()
}

fn checkpoint(agent: &Agent, session: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(session_dir(agent, session).join("checkpoint")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn capture(agent: &Agent, session: &str, text: &str) {
    assert!(
        hook(agent, "UserPromptSubmit", session, text, None)
            .status
            .success()
    );
}

fn receipts(server: &Server, session: &str) -> Vec<String> {
    server
        .block_on(
            sqlx::query_scalar(
                "SELECT outcome->>'result' FROM hook_receipts WHERE session_id = $1 ORDER BY sequence",
            )
            .bind(session)
            .fetch_all(server.store.pool()),
        )
        .unwrap()
}

fn drain(agent: &Agent) {
    let output = command(&agent.home)
        .env("XDG_STATE_HOME", agent.home.join("state"))
        .env("LOCALAPPDATA", agent.home.join("state"))
        .args(["outbox", "drain"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn recovers_capture_before_close_without_its_callback_save() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-recovery");
    for (fault, observed) in ["append", "stage", "ticket"]
        .into_iter()
        .flat_map(|fault| [(fault, false), (fault, true)])
    {
        let session = format!("{fault}-{observed}");
        if observed {
            drain(&team.owner);
            assert!(
                hook(&team.owner, "SessionStart", &session, "", None)
                    .status
                    .success()
            );
            drain(&team.owner);
        }
        let killed = hook(
            &team.owner,
            "UserPromptSubmit",
            &session,
            "capture-before-close",
            Some(fault),
        );
        assert_eq!(killed.status.code(), Some(86), "{fault}: {killed:?}");
        assert!(
            hook(&team.owner, "SessionEnd", &session, "", None)
                .status
                .success()
        );
        assert!(
            hook(
                &team.owner,
                "UserPromptSubmit",
                &session,
                "capture-after-close",
                None
            )
            .status
            .success()
        );
        drain(&team.owner);
        drain(&team.owner);
        let results: Vec<String> = server.block_on(
            sqlx::query_scalar("SELECT outcome->>'result' FROM hook_receipts WHERE session_id = $1 ORDER BY sequence")
                .bind(&session).fetch_all(server.store.pool())
        ).unwrap();
        if results != ["captured", "closed", "captured"] {
            let doctor = team.owner.run(&["doctor"]);
            let rows: Vec<(String, String, Option<String>)> = server.block_on(sqlx::query_as(
                "SELECT transport_id,digest,callback_chain FROM hook_receipts WHERE session_id = $1"
            ).bind(&session).fetch_all(server.store.pool())).unwrap();
            panic!(
                "{fault}: {results:?} {rows:?} {}",
                String::from_utf8_lossy(&doctor.stdout)
            );
        }
        let state: (i64, bool) = server
            .block_on(
                sqlx::query_as(
                    "SELECT run_generation, ended_at IS NULL FROM sessions WHERE session_id = $1",
                )
                .bind(&session)
                .fetch_one(server.store.pool()),
            )
            .unwrap();
        assert_eq!(state, (2, true));
    }
}

#[test]
fn offline_admission_uses_one_private_spool_across_legacy_path_changes() {
    let home = temp_dir("ordered-offline");
    cairn_client::Config::new("http://127.0.0.1:1", "isolated-outbox-token")
        .unwrap()
        .save(&home.join("cairn").join("config.json"))
        .unwrap();
    let work = |path: &str, prompt: &str| {
        let mut run = command(&home);
        run.env("XDG_STATE_HOME", home.join("state"))
            .env("LOCALAPPDATA", home.join("state"))
            .env("CAIRN_OUTBOX", home.join(path))
            .args(["hook", "UserPromptSubmit", "--agent", "claude"]);
        let output = with_stdin(
            &mut run,
            &json!({
                "session_id": "ordered-offline", "cwd": home, "prompt": prompt
            })
            .to_string(),
        );
        assert!(output.status.success(), "{output:?}");
    };
    work("one.json", "first admission");
    work("two.json", "second admission");
    assert!(!home.join("one.json").exists());
    assert!(!home.join("two.json").exists());
    let output = command(&home)
        .env("XDG_STATE_HOME", home.join("state"))
        .env("LOCALAPPDATA", home.join("state"))
        .args(["doctor"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&output.stdout).contains("2 retained captures"));
}

#[test]
fn cached_legacy_launcher_blocks_activation_until_its_path_is_current() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-launchers");
    let owner = &team.owner;
    let current = std::path::Path::new(env!("CARGO_BIN_EXE_cairn"));
    let previous = owner.home.join("previous-cairn");
    std::fs::write(&previous, b"older executable fixture").unwrap();
    let plugin = owner.home.join("opencode/plugins/cairn/index.js");
    std::fs::create_dir_all(plugin.parent().unwrap()).unwrap();
    let set_launcher = |path: &std::path::Path| {
        std::fs::write(&plugin, format!("const EXE = {}\n", json!(path))).unwrap();
    };
    set_launcher(&previous);
    assert!(
        hook(
            owner,
            "UserPromptSubmit",
            "legacy-launch",
            "stored once",
            None
        )
        .status
        .success()
    );
    drain(owner);
    set_launcher(current);
    drain(owner);
    let devices: Vec<Option<i64>> = server
        .block_on(
            sqlx::query_scalar("SELECT hook_installation_epoch FROM devices WHERE person_id = $1")
                .bind(&team.owner_id)
                .fetch_all(server.store.pool()),
        )
        .unwrap();
    assert_eq!(devices, [None]);
    assert_eq!(
        server
            .block_on(
                sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM observations WHERE session_id = 'legacy-launch'"
                )
                .fetch_one(server.store.pool())
            )
            .unwrap(),
        1
    );
    let doctor = owner.run(&["doctor"]);
    assert!(String::from_utf8_lossy(&doctor.stdout).contains("previous-cairn"));
    std::fs::copy(current, &previous).unwrap();
    drain(owner);
    assert!(
        server
            .block_on(
                sqlx::query_scalar::<_, bool>(
                    "SELECT hook_installation_epoch IS NOT NULL FROM devices WHERE person_id = $1"
                )
                .bind(&team.owner_id)
                .fetch_one(server.store.pool())
            )
            .unwrap()
    );
}

#[test]
fn short_append_stays_private_and_does_not_bind_a_close() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-short");
    let owner = &team.owner;
    drain(owner);
    assert!(
        hook(owner, "SessionStart", "short-run", "", None)
            .status
            .success()
    );
    let torn = hook(
        owner,
        "UserPromptSubmit",
        "short-run",
        "short fragment body",
        Some("short"),
    );
    assert_eq!(torn.status.code(), Some(86));
    assert!(
        hook(owner, "SessionEnd", "short-run", "", None)
            .status
            .success()
    );
    assert!(
        hook(
            owner,
            "UserPromptSubmit",
            "short-run",
            "valid later frame",
            None
        )
        .status
        .success()
    );
    drain(owner);
    let outcomes: Vec<String> = server.block_on(sqlx::query_scalar(
        "SELECT outcome->>'result' FROM hook_receipts WHERE session_id = 'short-run' ORDER BY sequence"
    ).fetch_all(server.store.pool())).unwrap();
    assert_eq!(outcomes, ["no_op", "captured"]);
    let doctor = owner.run(&["doctor"]);
    assert!(String::from_utf8_lossy(&doctor.stdout).contains("non-admitted short write"));
}

#[test]
fn a_paused_short_writer_retries_at_the_tail_after_close_and_suffix() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-short-live");
    let owner = &team.owner;
    let session = "short-live";
    drain(owner);
    assert!(
        hook(owner, "SessionStart", session, "", None)
            .status
            .success()
    );
    let gate_path = owner.home.join("short.lock");
    let gate = std::fs::File::create(&gate_path).unwrap();
    gate.lock().unwrap();
    let mut producer = command(&owner.home)
        .args(["hook", "UserPromptSubmit", "--agent", "claude"])
        .env("CAIRN_TEST_OUTBOX_FAULT", "short-pause")
        .env("CAIRN_TEST_OUTBOX_BARRIER", gate_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        producer.stdin.take().unwrap(),
        "{}",
        json!({
            "session_id":session, "cwd":owner.home, "prompt":"complete retry at the tail"
        })
    )
    .unwrap();
    let mut line = String::new();
    let mut stderr = BufReader::new(producer.stderr.take().unwrap());
    stderr.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "outbox fixture reached short-pause");
    assert!(
        hook(owner, "SessionEnd", session, "", None)
            .status
            .success()
    );
    drain(owner);
    assert!(
        hook(
            owner,
            "UserPromptSubmit",
            session,
            "suffix before retry",
            None
        )
        .status
        .success()
    );
    drop(gate);
    assert!(producer.wait().unwrap().success());
    drain(owner);
    let outcomes: Vec<String> = server.block_on(sqlx::query_scalar(
        "SELECT outcome->>'result' FROM hook_receipts WHERE session_id = $1 ORDER BY sequence"
    ).bind(session).fetch_all(server.store.pool())).unwrap();
    assert_eq!(outcomes, ["no_op", "captured", "captured"]);
}

#[test]
fn legacy_import_sends_what_never_arrived_and_holds_what_may_have() {
    use sha2::{Digest, Sha256};

    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-legacy-import");
    let owner = &team.owner;
    let device = common::web(&server.url, &owner.token);
    let accepted = json!({
        "session_id":"legacy-known", "event_id":"retained-legacy-capture",
        "kind":"prompt", "content":"legacy capture retained on the server"
    });
    assert_eq!(
        device.post("/cairn-memory/observe", &accepted).unwrap()["accepted"],
        true
    );
    assert_eq!(
        device
            .post(
                "/cairn-memory/session/end",
                &json!({"session_id":"legacy-known"})
            )
            .unwrap()["status"],
        "queued"
    );
    let unknown = json!({
        "session_id":"legacy-unknown", "event_id":"never-arrived",
        "kind":"prompt", "content":"legacy capture the server never saw"
    });
    // The server has this session, so its missing capture may be one that was cleaned up.
    device
        .post(
            "/cairn-memory/observe",
            &json!({"session_id":"legacy-uncertain", "event_id":"other", "kind":"prompt",
                    "content":"the capture the server does have"}),
        )
        .unwrap();
    let uncertain = json!({
        "session_id":"legacy-uncertain", "event_id":"possibly-dispatched",
        "kind":"prompt", "content":"unproved legacy capture"
    });
    let pending = |body: &serde_json::Value| {
        json!({
            "event_id":body["event_id"], "body":body, "attempts":0
        })
    };
    let fingerprint =
        cairn_core::id::hex(&Sha256::digest(format!("cairn-outbox-v3\0{}", owner.token)));
    let source = owner.home.join("cairn/outbox.json");
    std::fs::write(
        &source,
        json!({
            "version":3, "origin":server.url, "device":&fingerprint[..32],
            "events":[pending(&accepted), pending(&unknown), pending(&uncertain)]
        })
        .to_string(),
    )
    .unwrap();
    assert!(
        hook(
            owner,
            "UserPromptSubmit",
            "unrelated",
            "independent delivery",
            None
        )
        .status
        .success()
    );
    drain(owner);
    drain(owner);
    assert!(!source.exists());
    assert!(
        std::fs::read_dir(source.parent().unwrap())
            .unwrap()
            .flatten()
            .any(|file| file
                .file_name()
                .to_string_lossy()
                .starts_with("outbox.json.cairn-retired-"))
    );
    assert!(
        server
            .block_on(
                sqlx::query_scalar::<_, bool>(
                    "SELECT ended_at IS NOT NULL FROM sessions WHERE session_id = 'legacy-known'"
                )
                .fetch_one(server.store.pool())
            )
            .unwrap()
    );
    assert_eq!(server.block_on(sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM observations WHERE session_id IN ('legacy-known','unrelated')"
    ).fetch_one(server.store.pool())).unwrap(), 2);
    assert_eq!(count(&server, "legacy-unknown"), 1);
    assert_eq!(count(&server, "legacy-uncertain"), 1);
    let held = doctor(owner);
    assert!(
        held.contains("legacy capture outcome is uncertain") && held.contains("stay unsent"),
        "{held}"
    );
}
#[test]
fn a_known_token_rotation_preserves_the_capture_before_the_close() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-rotate");
    let owner = &team.owner;
    drain(owner);
    let observed = hook(
        owner,
        "UserPromptSubmit",
        "rotating",
        "unticketed before rotation",
        Some("append"),
    );
    assert_eq!(observed.status.code(), Some(86));
    let device: String = server
        .block_on(
            sqlx::query_scalar("SELECT device_id FROM devices WHERE person_id = $1")
                .bind(&team.owner_id)
                .fetch_one(server.store.pool()),
        )
        .unwrap();
    let registration = team
        .owner_web
        .post("/cairn-memory/devices/rotate", &json!({"device_id":device}))
        .unwrap();
    cairn_client::Config::new(&server.url, registration["token"].as_str().unwrap())
        .unwrap()
        .save(&owner.home.join("cairn/config.json"))
        .unwrap();
    assert!(
        hook(owner, "SessionEnd", "rotating", "", None)
            .status
            .success()
    );
    drain(owner);
    let outcomes: Vec<String> = server.block_on(sqlx::query_scalar(
        "SELECT outcome->>'result' FROM hook_receipts WHERE session_id = 'rotating' ORDER BY sequence"
    ).fetch_all(server.store.pool())).unwrap();
    assert_eq!(outcomes, ["captured", "closed"]);
}

fn session_journal(owner: &Agent, origin: &str, session: &str) -> std::path::PathBuf {
    use cairn_core::id::sha256_hex;
    owner
        .home
        .join("state/cairn/spool")
        .join(sha256_hex(&[origin]))
        .join("sessions")
        .join(sha256_hex(&[session]))
}

#[test]
fn a_held_session_does_not_block_an_independent_prefix() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-held-replay");
    let owner = &team.owner;
    drain(owner);
    assert_eq!(
        hook(
            owner,
            "UserPromptSubmit",
            "held",
            "earlier capture",
            Some("append")
        )
        .status
        .code(),
        Some(86)
    );
    let locked =
        std::fs::File::create(session_journal(owner, &server.url, "held").join("replay.lock"))
            .unwrap();
    locked.lock().unwrap();
    assert!(hook(owner, "SessionEnd", "held", "", None).status.success());
    assert!(
        hook(
            owner,
            "UserPromptSubmit",
            "independent",
            "independent capture",
            None
        )
        .status
        .success()
    );
    drain(owner);
    let sessions: Vec<String> = server
        .block_on(
            sqlx::query_scalar("SELECT session_id FROM observations ORDER BY session_id")
                .fetch_all(server.store.pool()),
        )
        .unwrap();
    assert_eq!(sessions, ["independent"]);
    drop(locked);
    drain(owner);
    let results: Vec<String> = server.block_on(sqlx::query_scalar(
        "SELECT outcome->>'result' FROM hook_receipts WHERE session_id = 'held' ORDER BY sequence"
    ).fetch_all(server.store.pool())).unwrap();
    assert_eq!(results, ["captured", "closed"]);
}

#[test]
fn a_business_duplicate_does_not_replace_the_later_run_evidence() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-duplicate-run");
    let owner = &team.owner;
    let session = "duplicate-run";
    drain(owner);
    assert_eq!(
        hook(
            owner,
            "UserPromptSubmit",
            session,
            "first run",
            Some("append")
        )
        .status
        .code(),
        Some(86)
    );
    drain(owner);
    assert!(
        hook(owner, "SessionEnd", session, "", None)
            .status
            .success()
    );
    drain(owner);
    assert!(
        hook(owner, "UserPromptSubmit", session, "second run", None)
            .status
            .success()
    );
    assert!(
        hook(owner, "UserPromptSubmit", session, "first run", None)
            .status
            .success()
    );
    assert!(
        hook(owner, "SessionEnd", session, "", None)
            .status
            .success()
    );
    drain(owner);
    let results: Vec<(String, Option<i64>)> = server
        .block_on(
            sqlx::query_as(
                "SELECT outcome->>'result', (outcome->>'generation')::bigint
           FROM hook_receipts WHERE session_id = $1 ORDER BY sequence",
            )
            .bind(session)
            .fetch_all(server.store.pool()),
        )
        .unwrap();
    assert_eq!(
        results,
        [
            ("captured".to_owned(), Some(1)),
            ("closed".to_owned(), Some(1)),
            ("captured".to_owned(), Some(2)),
            ("duplicate".to_owned(), None),
            ("closed".to_owned(), Some(2))
        ]
    );
}

/// A drain killed while it retires a settled journal leaves one journal and no routing record,
/// whether the next capture arrives before the cleanup or long after it, and never resends.
/// A hook killed between writing its ticket and saving the checkpoint leaves a ticket with no
/// entry. The drainer finishes it: no later hook of the session may be coming.
#[test]
fn a_ticket_left_by_a_killed_hook_does_not_hold_the_session() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-ticket");
    let owner = &team.owner;
    assert!(
        hook(owner, "UserPromptSubmit", "s", "first", None)
            .status
            .success()
    );
    drain(owner);
    let killed = hook(
        owner,
        "UserPromptSubmit",
        "s",
        "killed while publishing",
        Some("ticket"),
    );
    assert_eq!(killed.status.code(), Some(86), "{killed:?}");
    drain(owner);
    assert_eq!(
        receipts(&server, "s"),
        ["captured", "captured"],
        "{}",
        doctor(owner)
    );
}

#[test]
fn an_interrupted_idle_retirement_converges_without_resending() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-retire");
    let owner = &team.owner;
    for fault in [
        "retire-before-gate",
        "retire-gate",
        "retire-checkpoint",
        "retire-unlink",
    ] {
        for content_first in [false, true] {
            let session = format!("{fault}-{content_first}");
            let known: Vec<String> = session_files(owner).into_keys().collect();
            assert!(
                hook(
                    owner,
                    "UserPromptSubmit",
                    &session,
                    "settled before retirement",
                    None
                )
                .status
                .success()
            );
            let killed = drain_with_fault(owner, fault);
            assert_eq!(killed.status.code(), Some(86), "{session}: {killed:?}");
            assert_eq!(receipts(&server, &session), ["captured"], "{session}");
            if content_first {
                assert!(
                    hook(
                        owner,
                        "UserPromptSubmit",
                        &session,
                        "arrived before the cleanup",
                        None
                    )
                    .status
                    .success()
                );
            }
            drain(owner);
            drain(owner);
            let all = session_files(owner);
            let mine: Vec<_> = all.iter().filter(|(dir, _)| !known.contains(dir)).collect();
            assert_eq!(mine.len(), 1, "{session}: one session directory");
            let files = mine[0].1;
            assert_eq!(
                files
                    .iter()
                    .filter(|path| path.ends_with(".journal"))
                    .count(),
                1,
                "{session}: the settled journal was removed: {files:?}"
            );
            assert!(
                !files.iter().any(|path| path == "redirect"),
                "{session}: routing record left behind {files:?}"
            );
            if content_first {
                assert_eq!(receipts(&server, &session), ["captured", "captured"]);
            } else {
                assert!(
                    hook(
                        owner,
                        "UserPromptSubmit",
                        &session,
                        "arrived after the cleanup",
                        None
                    )
                    .status
                    .success()
                );
                drain(owner);
            }
            assert_eq!(
                receipts(&server, &session),
                ["captured", "captured"],
                "{session}: each capture lands once, in order"
            );
        }
    }
}

/// Kills the drainer after the server committed an entry and its outcome is durable locally but
/// before the checkpoint moved, and loses a committed reply: neither resends a settled entry
/// to a second effect, and later captures keep their order.
#[test]
fn a_crash_after_the_outcome_and_a_lost_reply_never_duplicate_an_entry() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-ack");
    let owner = &team.owner;
    drain(owner);

    capture(owner, "ack-crash", "first");
    let killed = drain_with_fault(owner, "ack");
    assert_eq!(
        killed.status.code(),
        Some(86),
        "{killed:?} {} {:?}",
        String::from_utf8_lossy(&owner.run(&["doctor"]).stdout),
        spool_files(owner)
    );
    assert_eq!(receipts(&server, "ack-crash"), ["captured"]);
    let sent = server.seen("/hook-events").len();
    assert_eq!(sent, 1);
    drain(owner);
    assert_eq!(
        server.seen("/hook-events").len(),
        sent,
        "the settled entry was sent again after the crash"
    );
    capture(owner, "ack-crash", "second");
    drain(owner);
    assert_eq!(receipts(&server, "ack-crash"), ["captured", "captured"]);

    server.inject(Rule {
        suffix: "/hook-events",
        status: 502,
        after_commit: true,
        min_entries: 1,
        needle: Some("lost-reply"),
        times: 1,
    });
    capture(owner, "ack-lost", "lost-reply capture");
    drain(owner);
    assert_eq!(
        receipts(&server, "ack-lost"),
        ["captured"],
        "committed once"
    );
    expire_backoff(owner, "ack-lost");
    drain(owner);
    assert_eq!(receipts(&server, "ack-lost"), ["captured"]);
    let observations: i64 = server
        .block_on(
            sqlx::query_scalar("SELECT count(*) FROM observations WHERE session_id = 'ack-lost'")
                .fetch_one(server.store.pool()),
        )
        .unwrap();
    assert_eq!(
        observations, 1,
        "the retry of a lost reply stored a second observation"
    );
    capture(owner, "ack-lost", "after the lost reply");
    drain(owner);
    assert_eq!(receipts(&server, "ack-lost"), ["captured", "captured"]);
}

/// A 413 halves the batch and the halved size is remembered; a single entry the server will not
/// take holds only its session, which the doctor names, while another session keeps sending.
#[test]
fn a_413_halves_the_batch_and_a_singleton_holds_only_its_session() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-413");
    let owner = &team.owner;
    drain(owner);

    server.inject(Rule {
        suffix: "/hook-events",
        status: 413,
        after_commit: false,
        min_entries: 2,
        needle: None,
        times: 10,
    });
    for text in ["one", "two", "three", "four"] {
        capture(owner, "batch-413", &format!("batch {text}"));
    }
    drain(owner);
    assert_eq!(receipts(&server, "batch-413"), ["captured"; 4]);
    // The first entry goes alone, then the rest as one batch that the server refuses at 3 and 2.
    let first = server.seen("/hook-events");
    assert_eq!(
        first[..4],
        [(200, 1), (413, 3), (413, 2), (200, 1)],
        "the batch halves until the server takes it: {first:?}"
    );
    assert!(
        first[4..]
            .iter()
            .all(|(status, entries)| (*status, *entries) == (200, 1))
    );
    let before = first.len();
    for text in ["five", "six", "seven"] {
        capture(owner, "batch-413", &format!("batch {text}"));
    }
    drain(owner);
    assert_eq!(receipts(&server, "batch-413").len(), 7);
    let later = server.seen("/hook-events");
    assert!(
        later[before..]
            .iter()
            .all(|(status, entries)| (*status, *entries) == (200, 1)),
        "the halved size was forgotten: {later:?}"
    );

    server.inject(Rule {
        suffix: "/hook-events",
        status: 413,
        after_commit: false,
        min_entries: 1,
        needle: Some("too large for the server"),
        times: 1000,
    });
    capture(owner, "huge-413", "too large for the server");
    capture(owner, "small-413", "a small neighbour");
    drain(owner);
    assert_eq!(receipts(&server, "small-413"), ["captured"]);
    assert!(receipts(&server, "huge-413").is_empty());
    let doctor = String::from_utf8_lossy(&team.owner.run(&["doctor"]).stdout).into_owned();
    assert!(doctor.contains("request exceeds server limit"), "{doctor}");
    capture(owner, "small-413", "a second small capture");
    drain(owner);
    assert_eq!(receipts(&server, "small-413"), ["captured", "captured"]);
    assert!(
        receipts(&server, "huge-413").is_empty(),
        "the held entry stays held"
    );
}

/// A publisher paused with its pin and open descriptor keeps the settled journal live: the drain
/// that settles the rest cannot retire it, the paused append lands there afterwards, and the
/// frame is delivered in order.
#[test]
fn a_paused_stale_publisher_keeps_its_journal_live_until_it_appends() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-stale");
    let owner = &team.owner;
    drain(owner);
    let session = "stale";
    capture(owner, session, "settled before the pause");
    let (mut producer, gate) = paused(
        owner,
        &["hook", "UserPromptSubmit", "--agent", "claude"],
        Some(prompt_payload(
            owner,
            session,
            "appended after the reclaim attempt",
        )),
        "pin-pause",
    );
    drain(owner);
    assert_eq!(receipts(&server, session), ["captured"]);
    let held = session_files(owner);
    let files = held.values().next().unwrap();
    assert!(
        files.iter().any(|path| path == "redirect"),
        "the reclaim is prepared but unfinished: {files:?}"
    );
    drop(gate);
    assert!(producer.wait().unwrap().success());
    drain(owner);
    drain(owner);
    assert_eq!(receipts(&server, session), ["captured", "captured"]);
    let settled = session_files(owner);
    let files = settled.values().next().unwrap();
    assert_eq!(
        files
            .iter()
            .filter(|path| path.ends_with(".journal"))
            .count(),
        1,
        "{files:?}"
    );
    assert!(!files.iter().any(|path| path == "redirect"), "{files:?}");
}

/// A reclaimer paused after it removed the pin gate leaves new work on the successor, which is
/// adopted afterwards and delivered after the settled frames.
#[test]
fn a_paused_reclaimer_after_the_gate_leaves_new_work_on_the_successor() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-successor");
    let owner = &team.owner;
    drain(owner);
    let session = "successor";
    capture(owner, session, "settled before the reclaim");
    let (mut reclaimer, gate) = paused(owner, &["outbox", "drain"], None, "retire-gate-pause");
    assert_eq!(receipts(&server, session), ["captured"]);
    capture(owner, session, "admitted while the reclaimer waits");
    // The gate is gone, so the hook found the redirect: the new frame is in the successor only.
    let dir = session_dir(owner, session);
    let redirect: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("redirect")).unwrap()).unwrap();
    let journal_text = |name: &serde_json::Value| {
        let path = dir.join(format!("{}.journal", name.as_str().unwrap()));
        String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned()
    };
    assert!(!journal_text(&redirect["old"]).contains("admitted while the reclaimer waits"));
    assert!(journal_text(&redirect["new"]).contains("admitted while the reclaimer waits"));
    drop(gate);
    assert!(reclaimer.wait().unwrap().success());
    drain(owner);
    drain(owner);
    assert_eq!(receipts(&server, session), ["captured", "captured"]);
    let settled = session_files(owner);
    let files = settled.values().next().unwrap();
    assert_eq!(
        files
            .iter()
            .filter(|path| path.ends_with(".journal"))
            .count(),
        1,
        "{files:?}"
    );
    assert!(!files.iter().any(|path| path == "redirect"), "{files:?}");
}

fn rotate_token(server: &Server, team: &common::Team) {
    let device: String = server
        .block_on(
            sqlx::query_scalar("SELECT device_id FROM devices WHERE person_id = $1")
                .bind(&team.owner_id)
                .fetch_one(server.store.pool()),
        )
        .unwrap();
    let rotated = team
        .owner_web
        .post(
            "/cairn-memory/devices/rotate",
            &json!({"device_id": device}),
        )
        .unwrap();
    cairn_client::Config::new(&server.url, rotated["token"].as_str().unwrap())
        .unwrap()
        .save(&team.owner.home.join("cairn/config.json"))
        .unwrap();
}

/// A rebind interrupted after the transfer boundary is appended finishes on the next drain: the
/// capture before the rotation and the close after it each land once, and nothing is held.
#[test]
fn an_interrupted_rebind_finishes_once_between_a_capture_and_its_close() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-rebind");
    let owner = &team.owner;
    drain(owner);
    capture(owner, "rebind", "settled under the old token");
    drain(owner);
    // The reply to the next entry is lost, so its ticket is pending when the token rotates.
    server.inject(Rule {
        suffix: "/hook-events",
        status: 502,
        after_commit: true,
        min_entries: 1,
        needle: Some("rebind-pending"),
        times: 1,
    });
    capture(owner, "rebind", "rebind-pending before the rotation");
    drain(owner);
    assert_eq!(receipts(&server, "rebind"), ["captured", "captured"]);
    rotate_token(&server, &team);
    expire_backoff(owner, "rebind");
    for _ in 0..2 {
        let killed = drain_with_fault(owner, "rebind");
        assert_eq!(killed.status.code(), Some(86), "{killed:?}");
    }
    // Two interrupted passes wrote one transfer boundary, not one per attempt.
    let dir = session_dir(owner, "rebind");
    let transfers: usize = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|file| file.file_name().to_string_lossy().ends_with(".journal"))
        .map(|file| {
            String::from_utf8_lossy(&std::fs::read(file.path()).unwrap())
                .matches("\"record\":\"transfer\"")
                .count()
        })
        .sum();
    assert_eq!(transfers, 1);
    assert_eq!(receipts(&server, "rebind"), ["captured", "captured"]);
    assert!(
        hook(owner, "SessionEnd", "rebind", "", None)
            .status
            .success()
    );
    drain(owner);
    drain(owner);
    assert_eq!(
        receipts(&server, "rebind"),
        ["captured", "captured", "closed"]
    );
    let doctor = String::from_utf8_lossy(&owner.run(&["doctor"]).stdout).into_owned();
    assert!(!doctor.contains("unresolved"), "{doctor}");
}

/// Bytes of a committed frame (one a ticket already names) that rot or vanish are never skipped:
/// the session is held and diagnosed, its checkpoint stays where it was, a neighbour still
/// sends, and nothing reaches the server twice.
#[test]
fn corrupt_or_missing_committed_bytes_hold_the_session_without_advancing() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-corrupt");
    let owner = &team.owner;
    drain(owner);
    for (session, damage) in [("rotted", "flip"), ("truncated", "cut")] {
        server.inject(Rule {
            suffix: "/hook-events",
            status: 502,
            after_commit: true,
            min_entries: 1,
            needle: Some(session),
            times: 1,
        });
        capture(
            owner,
            session,
            &format!("{session} capture whose reply is lost"),
        );
        drain(owner);
        assert_eq!(receipts(&server, session), ["captured"]);
        let before = checkpoint(owner, session);
        let ticket = &before["pending"][0];
        assert!(ticket["sequence"].is_i64(), "{before}");
        let (start, end) = (
            ticket["position"]["start"].as_u64().unwrap(),
            ticket["position"]["end"].as_u64().unwrap(),
        );
        let journal = session_dir(owner, session).join(format!(
            "{}.journal",
            before["incarnation"].as_str().unwrap()
        ));
        let mut bytes = std::fs::read(&journal).unwrap();
        match damage {
            "flip" => bytes[(start + (end - start) / 2) as usize] ^= 0x55,
            _ => bytes.truncate((start + (end - start) / 2) as usize),
        }
        std::fs::write(&journal, bytes).unwrap();
        capture(owner, "neighbour", &format!("{session} neighbour"));
        expire_backoff(owner, session);
        drain(owner);
        let after = checkpoint(owner, session);
        assert_eq!(
            after["offset"], before["offset"],
            "{session}: advanced over the gap"
        );
        assert_eq!(
            after["pending"][0]["sequence"], ticket["sequence"],
            "{session}"
        );
        assert_eq!(
            receipts(&server, session),
            ["captured"],
            "{session}: sent again"
        );
        let doctor = String::from_utf8_lossy(&owner.run(&["doctor"]).stdout).into_owned();
        assert!(
            doctor.contains("requires recovery") || doctor.contains("evidence"),
            "{session}: {doctor}"
        );
    }
    assert_eq!(
        receipts(&server, "neighbour").len(),
        2,
        "a neighbour is not held by them"
    );
}

/// The durable map from a retired legacy file to its imported journal survives a kill after the
/// manifest, after the source retirement and after the imported append (before its published
/// marker): the retained capture is imported once and never sent again, even when the same
/// source file shows up again later.
#[test]
fn a_legacy_import_survives_a_crash_at_each_step_and_a_late_duplicate_source() {
    use sha2::{Digest, Sha256};

    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-import-crash");
    let owner = &team.owner;
    let device = common::web(&server.url, &owner.token);
    let fingerprint =
        cairn_core::id::hex(&Sha256::digest(format!("cairn-outbox-v3\0{}", owner.token)));
    let source = owner.home.join("cairn/outbox.json");
    let observations = |session: &str| -> i64 {
        server
            .block_on(
                sqlx::query_scalar("SELECT count(*) FROM observations WHERE session_id = $1")
                    .bind(session)
                    .fetch_one(server.store.pool()),
            )
            .unwrap()
    };
    let points = ["import-manifest", "import-retire", "import-append"];
    // The legacy routes stop serving this device once its drainer enrols as an ordered writer.
    for point in points {
        let session = format!("legacy-{point}");
        let body = json!({
            "session_id": session, "event_id": format!("retained-{point}"),
            "kind": "prompt", "content": "legacy capture the server already holds"
        });
        device.post("/cairn-memory/observe", &body).unwrap();
        device
            .post("/cairn-memory/session/end", &json!({"session_id": session}))
            .unwrap();
    }
    for (index, point) in points.into_iter().enumerate() {
        let session = format!("legacy-{point}");
        let body = json!({
            "session_id": session, "event_id": format!("retained-{point}"),
            "kind": "prompt", "content": "legacy capture the server already holds"
        });
        let write_source = || {
            std::fs::write(
                &source,
                json!({
                    "version":3, "origin":server.url, "device":&fingerprint[..32],
                    "events":[{"event_id": body["event_id"], "body": body, "attempts": 0}]
                })
                .to_string(),
            )
            .unwrap();
        };
        write_source();
        capture(
            owner,
            &format!("independent-{point}"),
            "an independent capture",
        );
        let mut killed = false;
        for _ in 0..3 {
            killed = drain_with_fault(owner, point).status.code() == Some(86);
            if killed {
                break;
            }
        }
        assert!(killed, "{point}: the import never reached it");
        for _ in 0..3 {
            drain(owner);
        }
        assert!(!source.exists(), "{point}: the source stayed live");
        let retired = std::fs::read_dir(source.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|file| {
                file.file_name()
                    .to_string_lossy()
                    .starts_with("outbox.json.cairn-retired-")
            })
            .count();
        assert!(retired > index, "{point}: {retired} retired sources");
        assert_eq!(
            observations(&session),
            1,
            "{point}: the capture was stored again"
        );
        let manifests = |published: bool| {
            spool_files(owner)
                .iter()
                .filter(|path| {
                    path.contains("/legacy-imports/") && path.ends_with(".published") == published
                })
                .count()
        };
        assert_eq!(
            manifests(false),
            index + 1,
            "{point}: one manifest for each source"
        );
        assert_eq!(
            manifests(true),
            index + 1,
            "{point}: each import was published"
        );
        let doctor = String::from_utf8_lossy(&owner.run(&["doctor"]).stdout).into_owned();
        assert!(!doctor.contains("uncertain"), "{point}: {doctor}");

        // The same source link shows up again: it adds nothing to the server.
        let sent = server.seen("/hook-events").len();
        write_source();
        for _ in 0..3 {
            drain(owner);
        }
        assert_eq!(
            observations(&session),
            1,
            "{point}: a late duplicate source was sent"
        );
        assert!(server.seen("/hook-events").len() <= sent + 1, "{point}");
    }
    // One send per retained capture: a replayed import step never admits it twice.
    let sent = server.seen("/apply-legacy");
    assert_eq!(sent.len(), points.len(), "{sent:?}");
}

/// A drain paused between the server's ack reply and its write of the acknowledged floor does not
/// overwrite what a hook publishes meanwhile: the ticket the hook linked stays in the checkpoint,
/// the floor still advances, and every capture lands once and in order.
#[test]
fn the_ack_floor_is_written_over_the_checkpoint_as_it_is_then() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-floor");
    let owner = &team.owner;
    drain(owner);
    let session = "floor";
    capture(owner, session, "delivered before the ack");
    drain(owner);
    // The next pass first acknowledges what was delivered, then waits before writing the floor.
    let (mut drainer, gate) = paused(owner, &["outbox", "drain"], None, "ack-floor-pause");
    // A hook admits and links a ticket for its capture while the drain waits.
    capture(owner, session, "published while the floor write waits");
    let linked = checkpoint(owner, session);
    assert_eq!(linked["pending"].as_array().unwrap().len(), 1, "{linked}");
    drop(gate);
    assert!(drainer.wait().unwrap().success());
    let state = checkpoint(owner, session);
    assert!(state["acknowledged_through"].as_u64() >= Some(1), "{state}");
    drain(owner);
    drain(owner);
    assert_eq!(receipts(&server, session), ["captured"; 2]);
    assert_eq!(checkpoint(owner, session)["acknowledged_through"], 2);
}

/// Metadata contention never blocks admission: a hook appends while another process holds the
/// session's metadata lock, a drain meanwhile skips the session without an error, and the
/// capture is delivered once the lock is free.
#[test]
fn metadata_contention_delays_publication_but_never_admission() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-metadata");
    let owner = &team.owner;
    drain(owner);
    let session = "contended";
    capture(owner, session, "settled before the contention");
    drain(owner);
    let locked = std::fs::File::create(session_dir(owner, session).join("metadata.lock")).unwrap();
    locked.lock().unwrap();
    capture(owner, session, "admitted under contention");
    drain(owner);
    assert_eq!(
        receipts(&server, session),
        ["captured"],
        "nothing is sent while it is held"
    );
    drop(locked);
    drain(owner);
    assert_eq!(receipts(&server, session), ["captured", "captured"]);
}

/// Ported from the retired batch tests: a close never goes ahead of the captures it follows, at
/// and around the 20-entry batch boundary, and no request carries more than 20 entries.
#[test]
fn a_close_stays_behind_its_captures_across_the_batch_boundary() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-batch");
    let owner = &team.owner;
    drain(owner);
    for (session, captures) in [("batch-19", 19), ("batch-20", 20), ("batch-21", 21)] {
        for index in 0..captures {
            capture(owner, session, &format!("{session} capture number {index}"));
        }
        assert!(
            hook(owner, "SessionEnd", session, "", None)
                .status
                .success()
        );
        let mut expected = vec!["captured".to_owned(); captures];
        expected.push("closed".to_owned());
        let mut progress = Vec::new();
        for _ in 0..8 {
            drain(owner);
            progress.push(receipts(&server, session).len());
            if progress.last() == Some(&expected.len()) {
                break;
            }
        }
        assert_eq!(
            receipts(&server, session),
            expected,
            "{session}: {progress:?}"
        );
    }
    assert!(
        server
            .seen("/hook-events")
            .iter()
            .all(|(_, entries)| *entries <= 20),
        "{:?}",
        server.seen("/hook-events")
    );
}

/// Ported from the retired permission checks: every file and directory of the spool is private to
/// the user.
#[cfg(unix)]
#[test]
fn the_spool_is_private_to_the_user() {
    use std::os::unix::fs::PermissionsExt;
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-private");
    let owner = &team.owner;
    drain(owner);
    capture(owner, "private", "a capture that must stay private");
    drain(owner);
    let root = owner.home.join("state/cairn");
    let mut stack = vec![root];
    let mut checked = 0;
    while let Some(path) = stack.pop() {
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        if path.is_dir() {
            assert_eq!(
                mode & 0o077,
                0,
                "{} is open to others: {mode:o}",
                path.display()
            );
            stack.extend(
                std::fs::read_dir(&path)
                    .unwrap()
                    .flatten()
                    .map(|entry| entry.path()),
            );
        } else {
            assert_eq!(
                mode & 0o077,
                0,
                "{} is open to others: {mode:o}",
                path.display()
            );
        }
        checked += 1;
    }
    assert!(checked > 5);
}

fn doctor(agent: &Agent) -> String {
    String::from_utf8_lossy(&agent.run(&["doctor"]).stdout).into_owned()
}

/// The captured prompts of a session in the order the server stored them (one transaction applies
/// a batch, so the row position breaks the tie of its identical timestamp).
fn stored_in_order(server: &Server, session: &str) -> Vec<String> {
    server
        .block_on(
            sqlx::query_scalar(
                "SELECT content FROM observations WHERE session_id = $1 ORDER BY captured_at, ctid",
            )
            .bind(session)
            .fetch_all(server.store.pool()),
        )
        .unwrap()
}

/// Ported from `permanent_responses_not_queued` and the retired replay tests: the new spool never
/// drops a capture for a status. Each class keeps it, `cairn doctor` names the class without the
/// content, and the capture is sent once, as the same event, when the cause is gone.
#[test]
fn every_failure_class_keeps_the_capture_names_its_cause_and_sends_it_once() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-statuses");
    let owner = &team.owner;
    drain(owner);
    for (status, reason) in [
        (400, "request frame rejected"),
        (401, "writer authentication needs refresh"),
        (403, "session scope denied"),
        (404, "requested route unavailable"),
        (409, "ordered session writer conflict"),
        (422, "request frame rejected"),
        (429, "server rate limited"),
        (500, "requested route unavailable"),
        (502, "requested route unavailable"),
    ] {
        let session = format!("status-{status}");
        server.inject(Rule {
            suffix: "/hook-events",
            status,
            after_commit: false,
            min_entries: 1,
            needle: Some(Box::leak(session.clone().into_boxed_str())),
            times: 1,
        });
        capture(
            owner,
            &session,
            &format!("{status} capture whose route fails"),
        );
        drain(owner);
        assert!(
            receipts(&server, &session).is_empty(),
            "{status}: nothing was stored"
        );
        let report = doctor(owner);
        assert!(report.contains(reason), "{status}: {report}");
        assert!(report.contains("1 retained captures"), "{status}: {report}");
        assert!(
            !report.contains(&format!("{status} capture whose route fails")),
            "{status}: doctor quoted the capture"
        );
        expire_backoff(owner, &session);
        drain(owner);
        assert_eq!(receipts(&server, &session), ["captured"], "{status}");
        assert!(!doctor(owner).contains("retained captures"), "{status}");
    }
}

/// A closed account is a refusal that can be undone: ordered delivery keeps the capture, says why,
/// and sends it once after the account is open again.
#[test]
fn a_closed_account_keeps_the_capture_and_sends_it_once_after_reopening() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-closed");
    let member = &team.member;
    let accounts = team.owner_web.get("/cairn-memory/auth/accounts").unwrap();
    let person = accounts
        .as_array()
        .unwrap()
        .iter()
        .find(|account| account["email"] == "member@example.test")
        .unwrap()["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let change = |action: &str| {
        team.owner_web
            .post(
                &format!("/cairn-memory/auth/accounts/{person}/{action}"),
                &json!({}),
            )
            .unwrap();
    };
    let session = "closed-account";
    drain(member);
    capture(member, session, "capture before the close");
    drain(member);
    assert_eq!(receipts(&server, session), ["captured"]);

    change("close");
    capture(member, session, "capture while closed");
    drain(member);
    assert_eq!(receipts(&server, session), ["captured"], "nothing stored");
    assert!(
        server
            .seen("/hook-events")
            .iter()
            .any(|(status, _)| *status == 401),
        "the ordered route was not refused"
    );
    let report = doctor(member);
    assert!(report.contains("1 retained captures"), "{report}");
    assert!(
        report
            .lines()
            .any(|line| line.contains("session ") && line.contains("this account is closed")),
        "{report}"
    );
    for advice in ["writer authentication", "token rejected", "with a new one"] {
        assert!(!report.contains(advice), "{report}");
    }

    change("open");
    expire_backoff(member, session);
    drain(member);
    drain(member);
    assert_eq!(receipts(&server, session), ["captured", "captured"]);
    assert_eq!(
        stored_in_order(&server, session),
        ["capture before the close", "capture while closed"]
    );
    assert!(!doctor(member).contains("retained captures"));
}

/// Ported from `a_resumed_session_is_delivered_capture_close_capture`.
#[test]
fn a_resumed_session_is_delivered_capture_close_capture() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-resumed");
    let owner = &team.owner;
    drain(owner);
    let session = "resumed";
    capture(owner, session, "resumed capture one");
    assert!(
        hook(owner, "SessionEnd", session, "", None)
            .status
            .success()
    );
    capture(owner, session, "resumed capture two");
    for _ in 0..3 {
        drain(owner);
    }
    assert_eq!(
        receipts(&server, session),
        ["captured", "closed", "captured"]
    );
}

/// Ported from `replay_order_budget_and_401` and the batch test: a backlog larger than one request
/// reaches the server in the order it was admitted, whatever the pass limits are.
#[test]
fn a_backlog_reaches_the_server_in_admission_order() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-backlog");
    let owner = &team.owner;
    drain(owner);
    server.inject(Rule {
        suffix: "/hook-events",
        status: 503,
        after_commit: false,
        min_entries: 1,
        needle: None,
        times: 1,
    });
    let session = "backlog";
    for index in 0..25 {
        capture(owner, session, &format!("backlog capture {index:02}"));
    }
    for _ in 0..8 {
        expire_backoff(owner, session);
        drain(owner);
        if receipts(&server, session).len() == 25 {
            break;
        }
    }
    let stored = stored_in_order(&server, session);
    assert_eq!(stored.len(), 25, "{stored:?}");
    for (index, content) in stored.iter().enumerate() {
        assert!(
            content.contains(&format!("backlog capture {index:02}")),
            "{index}: {content}"
        );
    }
    assert!(
        server
            .seen("/hook-events")
            .iter()
            .all(|(_, entries)| *entries <= 20)
    );
}

/// Ported from `a_flapping_server_loses_no_capture_across_many_processes`: eight hooks racing one
/// session while the server fails its first requests lose nothing and store nothing twice.
#[test]
fn a_flapping_server_loses_no_capture_across_many_processes() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-flap");
    let owner = &team.owner;
    drain(owner);
    server.inject(Rule {
        suffix: "/hook-events",
        status: 503,
        after_commit: false,
        min_entries: 1,
        needle: None,
        times: 2,
    });
    let session = "flap";
    std::thread::scope(|scope| {
        for index in 0..8 {
            scope.spawn(move || capture(owner, session, &format!("flap capture {index}")));
        }
    });
    for _ in 0..8 {
        expire_backoff(owner, session);
        drain(owner);
        if receipts(&server, session).len() == 8 {
            break;
        }
    }
    let mut stored = stored_in_order(&server, session);
    assert_eq!(receipts(&server, session), ["captured"; 8]);
    stored.sort();
    stored.dedup();
    assert_eq!(
        stored.len(),
        8,
        "every capture is stored exactly once: {stored:?}"
    );
}

/// As [`hook`], with the session's working folder and `SessionStart` source chosen by the test.
fn hook_from(
    agent: &Agent,
    event: &str,
    session: &str,
    cwd: &std::path::Path,
    extra: serde_json::Value,
) {
    let mut payload = json!({"session_id": session, "cwd": cwd});
    payload
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let output = with_stdin(
        command(&agent.home)
            .env("XDG_STATE_HOME", agent.home.join("state"))
            .env("LOCALAPPDATA", agent.home.join("state"))
            .env("CAIRN_TEST_NO_DRAIN", "1")
            .args(["hook", event, "--agent", "claude"]),
        &payload.to_string(),
    );
    assert!(output.status.success(), "{output:?}");
}

fn count(server: &Server, session: &str) -> i64 {
    server
        .block_on(
            sqlx::query_scalar("SELECT count(*) FROM observations WHERE session_id = $1")
                .bind(session)
                .fetch_one(server.store.pool()),
        )
        .unwrap()
}

/// The idle sweep's own rule, with the session's captures moved past the idle time.
fn sweep_idle(server: &Server, session: &str) {
    server
        .block_on(
            sqlx::query(
                "UPDATE observations SET captured_at = captured_at - interval '31 minutes'
                  WHERE session_id = $1",
            )
            .bind(session)
            .execute(server.store.pool()),
        )
        .unwrap();
    assert_eq!(
        server
            .block_on(server.store.sweep())
            .unwrap()
            .sessions_closed,
        1
    );
}

/// The session worked under 0.1.21, so nothing here names the run its end belongs to. Only the
/// server's proof that the run ended may settle it, never the open session.
#[test]
fn an_end_left_by_the_upgrade_settles_once_the_sweep_ends_the_run() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-upgrade-end");
    let owner = &team.owner;
    let session = "upgraded";
    // What 0.1.21 left: the session state says it was prompted, the server holds the capture,
    // and there is no spool.
    capture(owner, session, "work from before the upgrade");
    std::fs::remove_dir_all(owner.home.join("state/cairn/spool")).unwrap();
    common::web(&server.url, &owner.token)
        .post(
            "/cairn-memory/observe",
            &json!({"session_id": session, "event_id": "before-upgrade", "kind": "prompt",
                    "content": "work from before the upgrade"}),
        )
        .unwrap();
    hook_from(owner, "SessionEnd", session, &owner.home, json!({}));
    capture(owner, session, "typed after that end");
    drain(owner);
    drain(owner);
    assert_eq!(count(&server, session), 1, "the open run settles nothing");
    assert!(
        doctor(owner).contains("close has no proven run or no-session observation"),
        "{}",
        doctor(owner)
    );
    sweep_idle(&server, session);
    expire_backoff(owner, session);
    drain(owner);
    drain(owner);
    assert_eq!(count(&server, session), 2, "{}", doctor(owner));
    let run: (i64, bool) = server
        .block_on(
            sqlx::query_as(
                "SELECT run_generation, ended_at IS NULL FROM sessions WHERE session_id = $1",
            )
            .bind(session)
            .fetch_one(server.store.pool()),
        )
        .unwrap();
    assert_eq!(run, (2, true), "the held end closed no later run");
}

#[test]
fn an_imported_end_settles_once_the_sweep_ends_its_run() {
    use sha2::{Digest, Sha256};

    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-imported-end");
    let owner = &team.owner;
    let session = "imported";
    let body = json!({"session_id": session, "event_id": "imported-capture", "kind": "prompt",
                      "content": "queued by 0.1.21, though the server already has it"});
    common::web(&server.url, &owner.token)
        .post("/cairn-memory/observe", &body)
        .unwrap();
    let device = cairn_core::id::hex(&Sha256::digest(format!("cairn-outbox-v3\0{}", owner.token)))
        [..32]
        .to_owned();
    let queue = |version: u8, event: serde_json::Value| {
        json!({"version": version, "origin": server.url, "device": device, "events": [event]})
            .to_string()
    };
    std::fs::write(
        owner.home.join("cairn/outbox.json"),
        queue(
            3,
            json!({"event_id": body["event_id"], "body": body, "attempts": 0, "queued_at": 10}),
        ),
    )
    .unwrap();
    std::fs::write(
        owner.home.join("cairn/outbox.json.closes.json"),
        queue(
            4,
            json!({"event_id": "imported-end", "body": {"session_id": session}, "attempts": 0,
                   "queued_at": 20, "path": "/cairn-memory/session/end"}),
        ),
    )
    .unwrap();
    capture(owner, session, "typed after the upgrade");
    drain(owner);
    drain(owner);
    assert_eq!(count(&server, session), 1, "the open run settles nothing");
    let held = doctor(owner);
    assert!(
        held.contains("legacy attempt outcome is uncertain"),
        "{held}"
    );
    assert!(
        held.contains("earlier legacy prefix is unresolved"),
        "{held}"
    );
    sweep_idle(&server, session);
    expire_backoff(owner, session);
    drain(owner);
    drain(owner);
    drain(owner);
    assert_eq!(count(&server, session), 2, "{}", doctor(owner));
}

/// A drainer killed after it recorded a reconciled outcome picks the ticket up again. The ticket
/// was made on the old wire, so it had no frozen entry until the reconcile.
#[test]
fn a_reconciled_capture_interrupted_before_its_checkpoint_does_not_hold_the_session() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-reconcile-kill");
    let owner = &team.owner;
    let rule = |suffix, status, after_commit| common::Rule {
        suffix,
        status,
        after_commit,
        min_entries: 0,
        needle: None,
        times: 1,
    };
    // One pass sees an older server, whose stored reply to the capture is lost.
    server.tap.old_release.store(true, Ordering::SeqCst);
    server.tap.rules.lock().unwrap().extend([
        rule("/hook-writer/discover", 404, false),
        rule("/observe", 500, true),
    ]);
    let prompt = |text| hook(owner, "UserPromptSubmit", "s", text, None);
    assert!(prompt("sent before the upgrade").status.success());
    drain(owner);
    assert!(
        server.seen("/observe").contains(&(500, 0)),
        "{}",
        doctor(owner)
    );
    server.tap.old_release.store(false, Ordering::SeqCst);
    expire_backoff(owner, "s");
    let killed = drain_with_fault(owner, "ack");
    assert_eq!(killed.status.code(), Some(86), "{killed:?}");
    assert!(prompt("typed after the upgrade").status.success());
    drain(owner);
    drain(owner);
    assert_eq!(count(&server, "s"), 2, "{}", doctor(owner));
}

/// 0.1.19 to 0.1.21 refuse a field they don't know on prompt and command recall, so a device that
/// sends in order leaves `ordered` out while its server is rolled back, and sends it again after.
#[test]
fn recall_keeps_working_while_the_server_is_rolled_back() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-recall-rollback");
    let owner = &team.owner;
    drain(owner);
    let refuse = |suffix, status, needle| common::Rule {
        suffix,
        status,
        after_commit: false,
        min_entries: 0,
        needle,
        times: usize::MAX,
    };
    let ordered = Some("\"ordered\"");
    server.tap.rules.lock().unwrap().extend([
        refuse("/hook-writer/discover", 404, None),
        refuse("/session/prompt-recall", 422, ordered),
        refuse("/session/command-recall", 422, ordered),
    ]);
    let recall = |prompt: &str, shell: &str| {
        let ask = json!({"prompt": prompt});
        hook_from(owner, "UserPromptSubmit", "s", &owner.home, ask);
        let call = json!({"tool_name": "Bash", "tool_input": {"command": shell}});
        hook_from(owner, "PreToolUse", "s", &owner.home, call);
    };
    let answers = |route| -> Vec<u16> {
        server
            .seen(route)
            .iter()
            .map(|(status, _)| *status)
            .collect()
    };
    // The sender meets the old server and notes it.
    drain(owner);
    recall("how do we deploy the web console", "cargo test");
    assert_eq!(answers("/session/prompt-recall"), [200]);
    assert_eq!(answers("/session/command-recall"), [200]);
    // Upgraded again. The recall rules stay, so that a 422 shows the field is back.
    server
        .tap
        .rules
        .lock()
        .unwrap()
        .retain(|rule| rule.suffix != "/hook-writer/discover");
    drain(owner);
    recall("where is the release checklist kept", "cargo build");
    assert_eq!(answers("/session/prompt-recall"), [200, 422]);
    assert_eq!(answers("/session/command-recall"), [200, 422]);
}

#[test]
fn a_session_that_ends_outside_its_project_still_closes() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-end-elsewhere");
    let owner = &team.owner;
    let (project, _, _) = common::shared_project(&team, "end-elsewhere");
    let session = "moved";
    drain(owner);
    hook_from(
        owner,
        "UserPromptSubmit",
        session,
        &project,
        json!({"prompt": "work in the project"}),
    );
    drain(owner);
    hook_from(owner, "SessionEnd", session, &owner.home, json!({}));
    hook_from(
        owner,
        "UserPromptSubmit",
        session,
        &owner.home,
        json!({"prompt": "work after it"}),
    );
    drain(owner);
    drain(owner);
    assert_eq!(
        receipts(&server, session),
        ["captured", "closed", "captured"],
        "{}",
        doctor(owner)
    );
}

/// The device row is what `cairn doctor` and the fixes page read: it must not stop at the values
/// of the last capture sent over the old route.
#[test]
fn an_ordered_send_reports_hook_health() {
    use sha2::{Digest, Sha256};

    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-health");
    let owner = &team.owner;
    drain(owner);
    let fingerprint =
        cairn_core::id::hex(&Sha256::digest(format!("cairn-outbox-v3\0{}", owner.token)));
    let spool = std::fs::read_dir(owner.home.join("state/cairn/spool"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let at = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    std::fs::create_dir_all(spool.join("health")).unwrap();
    std::fs::write(
        spool.join("health").join(&fingerprint[..32]),
        json!({"class": "auth", "at": at, "id": "failure"}).to_string(),
    )
    .unwrap();
    capture(owner, "health", "sent over the ordered route");
    drain(owner);
    assert_eq!(receipts(&server, "health"), ["captured"]);
    let classes: Vec<String> = server
        .block_on(
            sqlx::query_scalar(
                "SELECT hook_error_class FROM devices WHERE hook_error_class IS NOT NULL",
            )
            .fetch_all(server.store.pool()),
        )
        .unwrap();
    assert_eq!(classes, ["auth"]);
    assert!(!spool.join("health").join(&fingerprint[..32]).exists());
}

/// What 0.1.21 left queued: captures `(session, text, at)` in one file, session ends
/// `(session, at)` in another. A queued capture carries the delivery report it was sent with.
fn queued_by_an_older_release(
    server: &Server,
    owner: &Agent,
    captures: &[(&str, &str, u64)],
    ends: &[(&str, u64)],
) {
    use sha2::{Digest, Sha256};

    let device = cairn_core::id::hex(&Sha256::digest(format!("cairn-outbox-v3\0{}", owner.token)))
        [..32]
        .to_owned();
    let write = |name: &str, version: u8, events: Vec<serde_json::Value>| {
        if !events.is_empty() {
            std::fs::write(
                owner.home.join(name),
                json!({"version": version, "origin": server.url, "device": device,
                       "events": events})
                .to_string(),
            )
            .unwrap();
        }
    };
    write(
        "cairn/outbox.json",
        3,
        captures
            .iter()
            .map(|(session, text, at)| {
                json!({"event_id": text, "attempts": 0, "queued_at": at,
                       "body": {"session_id": session, "event_id": text, "kind": "prompt",
                                "content": text, "outbox_depth": 1,
                                "hook_error_class": "network", "hook_error_at": at}})
            })
            .collect(),
    );
    write(
        "cairn/outbox.json.closes.json",
        4,
        ends.iter()
            .map(|(session, at)| {
                json!({"event_id": format!("end-{at}"), "attempts": 0, "queued_at": at,
                       "body": {"session_id": session}, "path": "/cairn-memory/session/end"})
            })
            .collect(),
    );
}

fn contents(server: &Server, session: &str) -> Vec<String> {
    server
        .block_on(
            sqlx::query_scalar(
                "SELECT content FROM observations WHERE session_id = $1 ORDER BY observation_order",
            )
            .bind(session)
            .fetch_all(server.store.pool()),
        )
        .unwrap()
}

#[test]
fn queued_captures_that_never_arrived_are_sent_in_order_then_the_end_and_new_work() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-never-arrived");
    let owner = &team.owner;
    let session = "offline";
    queued_by_an_older_release(
        &server,
        owner,
        &[
            (session, "first offline", 10),
            (session, "second offline", 20),
        ],
        &[(session, 30)],
    );
    // `cairn update` starts a drainer, which switches over before the session is used again.
    drain(owner);
    capture(owner, session, "typed after the upgrade");
    drain(owner);
    drain(owner);
    assert_eq!(
        contents(&server, session),
        ["first offline", "second offline"],
        "{}",
        doctor(owner)
    );
    // The end still waits for proof that its run is over, and new work waits behind it.
    sweep_idle(&server, session);
    expire_backoff(owner, session);
    drain(owner);
    drain(owner);
    drain(owner);
    assert_eq!(
        contents(&server, session),
        ["first offline", "second offline", "typed after the upgrade"],
        "{}",
        doctor(owner)
    );
    assert!(!doctor(owner).contains("uncertain"), "{}", doctor(owner));
}

/// The server has each of these sessions, so their records cannot show that a queued capture never
/// arrived. One queued less than a day ago did not arrive if the server has no copy of it.
#[test]
fn a_capture_queued_within_a_day_is_sent_to_a_session_the_server_has() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-queued-day");
    let owner = &team.owner;
    let device = common::web(&server.url, &owner.token);
    let observe = |session: &str, text: String| {
        let body =
            json!({"session_id": session, "event_id": text, "kind": "prompt", "content": text});
        device.post("/cairn-memory/observe", &body).unwrap();
    };
    let sessions = [
        "missing",
        "arrived",
        "older",
        "unknown",
        "ahead",
        "old-first",
        "young-first",
    ];
    for session in sessions {
        observe(session, format!("{session}: delivered"));
    }
    observe("arrived", "arrived: queued".to_owned());
    let now = cairn_core::id::now_seconds() as u64;
    let nanos = |seconds: u64| seconds * 1_000_000_000;
    let (young, old) = (nanos(now - 86_000), nanos(now - 86_460));
    queued_by_an_older_release(
        &server,
        owner,
        &[
            ("missing", "missing: queued", young),
            ("arrived", "arrived: queued", young),
            ("older", "older: queued", old),
            ("unknown", "unknown: queued", 0),
            ("ahead", "ahead: queued", nanos(now + 3_600)),
            ("old-first", "old-first: old", old),
            ("old-first", "old-first: young", young),
            ("young-first", "young-first: young", young),
            ("young-first", "young-first: old", old),
        ],
        &[],
    );
    // One answer is lost after the server applied the capture.
    server.inject(common::Rule {
        suffix: "hook-events/apply-legacy",
        status: 500,
        after_commit: true,
        min_entries: 0,
        needle: Some("missing: queued"),
        times: 1,
    });
    drain(owner);
    let lost = server.seen("/apply-legacy");
    assert!(lost.iter().any(|(status, _)| *status == 500), "{lost:?}");
    for session in sessions {
        capture(owner, session, &format!("{session}: after"));
        expire_backoff(owner, session);
    }
    drain(owner);
    drain(owner);
    for (session, then) in [
        ("missing", &["queued", "after"][..]),
        ("arrived", &["queued", "after"]),
        ("older", &[]),
        ("unknown", &[]),
        ("ahead", &[]),
        ("old-first", &[]),
        ("young-first", &["young"]),
    ] {
        let expected: Vec<String> = std::iter::once(&"delivered")
            .chain(then)
            .map(|text| format!("{session}: {text}"))
            .collect();
        assert_eq!(
            contents(&server, session),
            expected,
            "{session}: {}",
            doctor(owner)
        );
    }
}

/// This release's own unconfirmed send to an old server, which is then upgraded.
#[test]
fn an_unconfirmed_capture_is_settled_when_the_server_is_upgraded_within_the_day() {
    for (case, arrived, sent_again) in [
        ("missing", false, true),
        ("arrived", true, true),
        ("older", false, false),
    ] {
        let Some(server) = Server::start() else {
            return;
        };
        let team = common::team(&server.url, &format!("ordered-upgrade-{case}"));
        let owner = &team.owner;
        let rule = |suffix, status, after_commit, times| common::Rule {
            suffix,
            status,
            after_commit,
            min_entries: 0,
            needle: None,
            times,
        };
        // An old server has no ordered route.
        server.tap.old_release.store(true, Ordering::SeqCst);
        server.inject(rule("/hook-writer/discover", 404, false, usize::MAX));
        capture(owner, "s", "delivered to the old server");
        drain(owner);
        server.inject(rule("/observe", 500, arrived, 1));
        capture(owner, "s", "its answer was lost");
        drain(owner);
        assert_eq!(
            server.seen("/observe").len(),
            2,
            "{case}: {}",
            doctor(owner)
        );
        // The server is updated.
        server.tap.rules.lock().unwrap().clear();
        server.tap.old_release.store(false, Ordering::SeqCst);
        if case == "older" {
            common::edit_checkpoint(&owner.home, "s", |state| {
                state["pending"][0]["attempted_at"] = json!(cairn_core::id::now_seconds() - 86_460);
            });
        }
        expire_backoff(owner, "s");
        drain(owner);
        capture(owner, "s", "typed after the upgrade");
        drain(owner);
        let mut expected = vec!["delivered to the old server"];
        if sent_again {
            expected.extend(["its answer was lost", "typed after the upgrade"]);
        }
        assert_eq!(
            contents(&server, "s"),
            expected,
            "{case}: {}",
            doctor(owner)
        );
    }
}

#[test]
fn a_lost_reply_or_a_crash_does_not_send_a_queued_capture_twice() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-resend-lost");
    let owner = &team.owner;
    let session = "lost";
    server.inject(common::Rule {
        suffix: "hook-events/apply-legacy",
        status: 500,
        after_commit: true,
        min_entries: 0,
        needle: None,
        times: 1,
    });
    queued_by_an_older_release(&server, owner, &[(session, "only once", 10)], &[]);
    drain(owner);
    assert_eq!(
        contents(&server, session),
        ["only once"],
        "{}",
        doctor(owner)
    );
    expire_backoff(owner, session);
    // The receipt answers the second send, and the drainer dies before it records that.
    let killed = drain_with_fault(owner, "ack");
    assert_eq!(killed.status.code(), Some(86), "{killed:?}");
    drain(owner);
    capture(owner, session, "after it");
    drain(owner);
    assert_eq!(
        contents(&server, session),
        ["only once", "after it"],
        "{}",
        doctor(owner)
    );
}

#[test]
fn a_server_without_the_operation_keeps_a_queued_capture_held() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-resend-unsupported");
    let owner = &team.owner;
    let session = "older-server";
    server.inject(common::Rule {
        suffix: "hook-events/apply-legacy",
        status: 404,
        after_commit: false,
        min_entries: 0,
        needle: None,
        times: 1,
    });
    queued_by_an_older_release(&server, owner, &[(session, "waiting", 10)], &[]);
    drain(owner);
    assert_eq!(count(&server, session), 0);
    let held = doctor(owner);
    assert!(
        held.contains("legacy capture outcome is uncertain") && held.contains("stay unsent"),
        "{held}"
    );
    // The server is updated.
    expire_backoff(owner, session);
    drain(owner);
    assert_eq!(count(&server, session), 1, "{}", doctor(owner));
}

#[test]
fn a_capture_that_failed_on_an_older_server_is_sent_after_the_upgrade() {
    // With no brief the server has no record of the session; with one, a record that shows no
    // capture ever arrived.
    for brief_fails in [true, false] {
        let Some(server) = Server::start() else {
            return;
        };
        let team = common::team(
            &server.url,
            &format!("ordered-resend-old-wire-{brief_fails}"),
        );
        let owner = &team.owner;
        let rule = |suffix, status| common::Rule {
            suffix,
            status,
            after_commit: false,
            min_entries: 0,
            needle: None,
            times: 1,
        };
        // One pass sees an older server, which fails the capture without storing it. The client
        // cannot know that: a 500 after the bytes were sent proves nothing.
        server.tap.old_release.store(true, Ordering::SeqCst);
        server
            .tap
            .rules
            .lock()
            .unwrap()
            .extend([rule("/hook-writer/discover", 404), rule("/observe", 500)]);
        if brief_fails {
            server.inject(rule("/session/brief", 500));
        }
        capture(owner, "s", "sent before the upgrade");
        drain(owner);
        assert!(
            server.seen("/observe").contains(&(500, 0)),
            "{}",
            doctor(owner)
        );
        server.tap.old_release.store(false, Ordering::SeqCst);
        expire_backoff(owner, "s");
        drain(owner);
        capture(owner, "s", "typed after the upgrade");
        drain(owner);
        drain(owner);
        assert_eq!(
            contents(&server, "s"),
            ["sent before the upgrade", "typed after the upgrade"],
            "{}",
            doctor(owner)
        );
    }
}

/// A capture by a launcher whose `XDG_STATE_HOME` is `state` below the agent's home. Nothing is
/// sent until that folder is drained.
fn capture_in(agent: &Agent, state: &str, session: &str, text: &str) {
    let mut run = command(&agent.home);
    run.env("XDG_STATE_HOME", agent.home.join(state))
        .env("LOCALAPPDATA", agent.home.join(state))
        .env("CAIRN_TEST_NO_DRAIN", "1")
        .args(["hook", "UserPromptSubmit", "--agent", "claude"]);
    let output = with_stdin(&mut run, &prompt_payload(agent, session, text));
    assert!(output.status.success());
}

fn doctor_in(agent: &Agent, state: &str) -> String {
    let output = command(&agent.home)
        .env("XDG_STATE_HOME", agent.home.join(state))
        .env("LOCALAPPDATA", agent.home.join(state))
        .arg("doctor")
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Every file below `root` with its bytes.
fn tree(root: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(tree(&path));
        } else {
            found.insert(path.clone(), std::fs::read(path).unwrap_or_default());
        }
    }
    found
}

#[cfg(unix)]
#[test]
fn doctor_names_another_state_folder_with_unsent_work() {
    use std::os::unix::fs::PermissionsExt;

    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-other-folder");
    let owner = &team.owner;
    capture(owner, "here", "sent from the usual folder");
    drain(owner);
    capture_in(owner, "elsewhere", "there", "waiting in another folder");
    let other = owner.home.join("elsewhere");
    let folder = other.join("cairn");
    let before = tree(&other);
    let report = doctor(owner);
    assert!(
        report.contains(&format!(
            "state folder {}: 1 unsent capture",
            folder.display()
        )),
        "{report}"
    );
    assert!(
        report.contains(&format!("XDG_STATE_HOME={}", other.display())),
        "{report}"
    );
    assert!(!report.contains("waiting in another folder"), "{report}");
    assert_eq!(tree(&other), before, "doctor changed the other folder");

    // A record of a folder is private and holds its path only.
    let records = tree(&owner.home.join("cairn/state-folders"));
    assert_eq!(records.len(), 2, "{records:?}");
    for path in records.keys() {
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{}", path.display());
    }

    let spool = folder.join("spool");
    std::fs::set_permissions(&spool, std::fs::Permissions::from_mode(0o000)).unwrap();
    let report = doctor(owner);
    std::fs::set_permissions(&spool, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        report.contains(&format!(
            "state folder {}: cannot be read",
            folder.display()
        )),
        "{report}"
    );

    // From that folder, the usual one has nothing waiting and it is not "another" folder itself.
    let report = doctor_in(owner, "elsewhere");
    assert!(!report.contains("state folder"), "{report}");

    // A folder that is gone, or has nothing waiting, says nothing.
    std::fs::remove_dir_all(&other).unwrap();
    assert!(!doctor(owner).contains("state folder"));
}

fn drain_in(agent: &Agent, state: &str) {
    let output = command(&agent.home)
        .env("XDG_STATE_HOME", agent.home.join(state))
        .env("LOCALAPPDATA", agent.home.join(state))
        .args(["outbox", "drain"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Pointing `XDG_STATE_HOME` at another folder sends its work: it takes over the installation
/// proof the server accepted, and an accepted proof is never replaced.
#[test]
fn another_state_folder_sends_with_the_proof_the_server_accepted() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-second-folder");
    let owner = &team.owner;
    capture(owner, "first", "enrolls the usual folder");
    drain(owner);
    let usual = owner.home.join("state/cairn/hook-installation");
    let accepted = std::fs::read(&usual).unwrap();

    // A folder with no proof of its own.
    capture_in(owner, "fresh", "fresh", "from a folder with no proof");
    drain_in(owner, "fresh");
    assert_eq!(
        contents(&server, "fresh"),
        ["from a folder with no proof"],
        "{}",
        doctor_in(owner, "fresh")
    );
    let copy = owner.home.join("fresh/cairn/hook-installation");
    assert_eq!(std::fs::read(&copy).unwrap(), accepted);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // A folder that made its own proof, which the server never accepted.
    std::fs::create_dir_all(owner.home.join("own/cairn")).unwrap();
    std::fs::write(
        owner.home.join("own/cairn/hook-installation"),
        "\"a-proof-that-the-server-has-never-seen\"",
    )
    .unwrap();
    capture_in(owner, "own", "own", "from a folder with its own proof");
    drain_in(owner, "own");
    assert_eq!(
        contents(&server, "own"),
        ["from a folder with its own proof"],
        "{}",
        doctor_in(owner, "own")
    );
    assert_eq!(std::fs::read(&usual).unwrap(), accepted);

    // The web console's recovery gives the device another key. The folders the server accepted
    // before keep theirs.
    std::fs::create_dir_all(owner.home.join("recovered/cairn")).unwrap();
    std::fs::write(
        owner.home.join("recovered/cairn/hook-installation"),
        "\"the-recovered-installation-proof\"",
    )
    .unwrap();
    let device: String = server
        .block_on(
            sqlx::query_scalar("SELECT device_id FROM devices WHERE name = 'owner agent'")
                .fetch_one(server.store.pool()),
        )
        .unwrap();
    team.owner_web
        .post(
            "/cairn-memory/hook-writer/recover-installation",
            &json!({"device_id": device, "installation_proof": "the-recovered-installation-proof"}),
        )
        .unwrap();
    capture_in(owner, "recovered", "recovered", "after the recovery");
    drain_in(owner, "recovered");
    assert_eq!(contents(&server, "recovered"), ["after the recovery"]);
    capture(owner, "fenced", "from the folder the recovery fenced");
    drain(owner);
    assert!(contents(&server, "fenced").is_empty());
    assert_eq!(
        std::fs::read(&usual).unwrap(),
        accepted,
        "an accepted proof was replaced"
    );
}

/// The server accepted the usual folder's proof and the reply was lost. A drainer of that folder
/// for another server, which knows another folder's proof, leaves the proof in place.
#[test]
fn a_proof_the_server_may_have_accepted_is_not_replaced() {
    let (Some(first), Some(second)) = (Server::start(), Server::start()) else {
        return;
    };
    let here = common::team(&first.url, "ordered-offered-first");
    let there = common::team(&second.url, "ordered-offered-second");
    let owner = &here.owner;
    let config = main_config(owner);
    let use_second = || set_token(owner, &config, &second.url, &there.owner.token);
    let use_first = || set_token(owner, &config, &first.url, &here.owner.token);
    use_second();
    capture_in(owner, "other", "theirs", "from the other folder");
    drain_in(owner, "other");
    use_first();
    first.inject(Rule {
        suffix: "/hook-writer/enroll",
        status: 500,
        after_commit: true,
        min_entries: 0,
        needle: None,
        times: 1,
    });
    capture(owner, "talk", "before");
    drain(owner);
    use_second();
    capture(owner, "moved", "for the second server");
    drain(owner);
    use_first();
    expire_backoff(owner, "talk");
    drain(owner);
    drain(owner);
    assert_eq!(contents(&first, "talk"), ["before"], "{}", doctor(owner));
}

/// Two folders, one session: the server keeps each sequence's sender, so neither folder's capture
/// is dropped or counted as received because of the other's.
#[test]
fn one_session_in_two_state_folders_loses_no_capture() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-shared-session");
    let owner = &team.owner;
    capture(owner, "shared", "a1");
    drain(owner);
    capture_in(owner, "b", "shared", "b1");
    drain_in(owner, "b");
    assert_eq!(contents(&server, "shared"), ["a1", "b1"]);
    // The usual folder still numbers from what it knew.
    capture(owner, "shared", "a2");
    drain(owner);
    expire_backoff(owner, "shared");
    drain(owner);
    let stored = contents(&server, "shared");
    let report = doctor(owner);
    assert!(
        stored.contains(&"a2".to_owned()) || report.contains("1 retained captures"),
        "a2 is neither stored nor kept: {stored:?} {report}"
    );
}

/// The key never travels with the spool and the token: a copy on another computer is refused,
/// and doctor names the fix, which a new device token then proves.
#[test]
fn a_copied_spool_and_token_are_refused_and_a_new_token_sends_again() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-copied");
    let owner = &team.owner;
    capture(owner, "first", "enrolls this computer");
    drain(owner);
    capture(owner, "waiting", "not sent before the copy");

    let other = temp_dir("ordered-copied-other-computer");
    for (path, bytes) in tree(&owner.home.join("cairn"))
        .into_iter()
        .chain(tree(&owner.home.join("state/cairn/spool")))
    {
        let target = other.join(path.strip_prefix(&owner.home).unwrap());
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, bytes).unwrap();
    }
    // The other computer has no folder at the paths the copied record names.
    std::fs::rename(owner.home.join("state"), owner.home.join("state-away")).unwrap();
    let copy = Agent {
        home: other,
        token: owner.token.clone(),
    };
    drain(&copy);
    drain(&copy);
    assert!(contents(&server, "waiting").is_empty(), "the copy was sent");
    let report = doctor(&copy);
    assert!(
        report.contains("add a new device in the web console")
            && report.contains("cairn setup <server-url>"),
        "{report}"
    );

    let token = common::device_token(&team.owner_web, "owner agent again");
    let output = with_stdin(command(&copy.home).args(["setup", &server.url]), &token);
    assert!(output.status.success());
    capture(&copy, "renewed", "sent with the new token");
    drain(&copy);
    assert_eq!(
        contents(&server, "renewed"),
        ["sent with the new token"],
        "{}",
        doctor(&copy)
    );
    // What already waited belongs to the old device and stays.
    assert!(contents(&server, "waiting").is_empty());
    assert!(doctor(&copy).contains("retained captures"));
}

/// Hooks deliver by themselves on the ordered route, with no manual drain. The first hook's drainer
/// has nothing to send; the prompt and the session end then arrive inside the 15 seconds in which
/// no hook starts another one.
#[cfg(unix)]
#[test]
fn hooks_alone_deliver_a_session_that_ends_soon_after_it_starts() {
    deliver_with_hooks_alone("ordered-self", false);
}

#[cfg(unix)]
#[test]
fn hooks_alone_deliver_new_work_while_other_work_waits() {
    deliver_with_hooks_alone("ordered-self-waiting", true);
}

/// A `PATH` whose process list is empty: the drainer checks processes, and this keeps the ones of the
/// test machine out of it.
#[cfg(unix)]
fn empty_process_list(agent: &Agent) -> String {
    use std::os::unix::fs::PermissionsExt;

    let bin = agent.home.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let ps = bin.join("ps");
    std::fs::write(&ps, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&ps, std::fs::Permissions::from_mode(0o755)).unwrap();
    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap())
}

#[cfg(unix)]
fn deliver_with_hooks_alone(label: &str, waiting: bool) {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, label);
    let agent = &team.owner;
    let path = empty_process_list(agent);
    let alone_in = |session: &str, event: &str, prompt: &str| {
        let mut run = command(&agent.home);
        run.env("XDG_STATE_HOME", agent.home.join("state"))
            .env_remove("CAIRN_TEST_OUTBOX_MANUAL")
            .env("CAIRN_TEST_NO_DRAIN", "1")
            .env("PATH", &path)
            .args(["hook", event, "--agent", "claude"]);
        let payload = json!({"session_id": session, "cwd": agent.home, "prompt": prompt});
        assert!(with_stdin(&mut run, &payload.to_string()).status.success());
    };
    let count = |query: &str| -> i64 {
        server
            .block_on(sqlx::query_scalar(query).fetch_one(server.store.pool()))
            .unwrap()
    };
    let alone = |event: &str, prompt: &str| alone_in("short", event, prompt);
    // Another session whose capture the server keeps failing: the drainer then has work left.
    if waiting {
        server.inject(Rule {
            suffix: "/hook-events",
            status: 500,
            after_commit: false,
            min_entries: 0,
            needle: Some("never arrives"),
            times: 1000,
        });
        alone_in("stuck", "SessionStart", "");
        std::thread::sleep(std::time::Duration::from_secs(1));
        alone_in("stuck", "UserPromptSubmit", "never arrives");
    }
    alone("SessionStart", "");
    std::thread::sleep(std::time::Duration::from_secs(3));
    alone("UserPromptSubmit", "sent without a manual drain");
    std::thread::sleep(std::time::Duration::from_secs(1));
    alone("SessionEnd", "");
    let ended = "SELECT count(*) FROM sessions WHERE session_id = 'short' AND ended_at IS NOT NULL";
    let started = std::time::Instant::now();
    while count(ended) == 0 {
        assert!(
            // Well under the pause between retries.
            started.elapsed() < std::time::Duration::from_secs(15),
            "the session end never left this computer: {}",
            doctor(agent)
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(
        count("SELECT count(*) FROM observations WHERE session_id = 'short'"),
        1
    );
    // The drainer holds this lock until it exits; the fixture's folder is removed after that.
    // With work left it exits once its config file is gone.
    if waiting {
        std::fs::remove_file(agent.home.join("cairn/config.json")).unwrap();
    }
    let spool = std::fs::read_dir(agent.home.join("state/cairn/spool"))
        .unwrap()
        .flatten()
        .next()
        .unwrap()
        .path();
    let lock = std::fs::read_dir(&spool)
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().starts_with("schedule-"))
        .unwrap()
        .path();
    let schedule = std::fs::File::open(lock).unwrap();
    schedule.lock().unwrap();
}

/// Makes the last pass old enough that the next hook only saves its work, as when offline. A hook
/// sends by itself for a minute after a pass.
fn offline(agent: &Agent) {
    let spools = agent.home.join("state/cairn/spool");
    for spool in std::fs::read_dir(spools).unwrap().flatten() {
        for record in std::fs::read_dir(spool.path().join("owners"))
            .unwrap()
            .flatten()
        {
            let mut route: serde_json::Value =
                serde_json::from_slice(&std::fs::read(record.path()).unwrap()).unwrap();
            route["observed_at"] = json!(0);
            std::fs::write(record.path(), route.to_string()).unwrap();
        }
    }
}

/// The ID of the owner's device named `name`.
fn device_id(web: &cairn_client::Client, name: &str) -> String {
    let devices = web.get("/cairn-memory/devices").unwrap();
    devices
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["name"] == name)
        .unwrap()["device_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// `cairn setup` with a token of another device in the config file at `config`.
fn set_token(agent: &Agent, config: &std::path::Path, url: &str, token: &str) {
    let mut run = command(&agent.home);
    run.env("CAIRN_CONFIG", config).args(["setup", url]);
    let output = with_stdin(&mut run, token);
    assert!(output.status.success(), "{output:?}");
}

fn main_config(agent: &Agent) -> std::path::PathBuf {
    agent.home.join("cairn/config.json")
}

/// A hook of the agent whose config file is `config`.
fn capture_with(agent: &Agent, config: &std::path::Path, session: &str, text: &str) {
    let mut run = command(&agent.home);
    run.env("CAIRN_CONFIG", config)
        .env("CAIRN_TEST_NO_DRAIN", "1")
        .args(["hook", "UserPromptSubmit", "--agent", "claude"]);
    let output = with_stdin(&mut run, &prompt_payload(agent, session, text));
    assert!(output.status.success(), "{output:?}");
}

fn drain_with(agent: &Agent, config: &std::path::Path) {
    let output = command(&agent.home)
        .env("CAIRN_CONFIG", config)
        .args(["outbox", "drain"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// A new device token in the same config file takes over what waited under the replaced one, and
/// the conversations it started, with no other step. The old device may be revoked already.
#[test]
fn a_replaced_device_token_hands_over_its_waiting_work_and_conversations() {
    for revoked in [true, false] {
        let Some(server) = Server::start() else {
            return;
        };
        let team = common::team(&server.url, &format!("ordered-replaced-{revoked}"));
        let owner = &team.owner;
        capture(owner, "talk", "before");
        capture(owner, "quiet", "all sent");
        drain(owner);
        drain(owner);
        offline(owner);
        capture(owner, "talk", "waiting");
        // Never claimed by the old device.
        capture(owner, "fresh", "never claimed");
        let old = device_id(&team.owner_web, "owner agent");
        if revoked {
            team.owner_web
                .post("/cairn-memory/devices/revoke", &json!({"device_id": old}))
                .unwrap();
        }
        let token = common::device_token(&team.owner_web, "owner agent again");
        set_token(owner, &main_config(owner), &server.url, &token);
        capture(owner, "talk", "after");
        drain(owner);
        drain(owner);
        assert_eq!(
            contents(&server, "talk"),
            ["before", "waiting", "after"],
            "{revoked}: {}",
            doctor(owner)
        );
        assert_eq!(contents(&server, "fresh"), ["never claimed"]);
        // Nothing waited there, and the conversation still goes on.
        capture(owner, "quiet", "continued");
        drain(owner);
        assert_eq!(
            contents(&server, "quiet"),
            ["all sent", "continued"],
            "{revoked}: {}",
            doctor(owner)
        );
        assert!(
            !doctor(owner).contains("retained capture"),
            "{}",
            doctor(owner)
        );
    }
}

/// The token is replaced while the switch-over still waits: the old device is known but never
/// registered a proof, so the new one takes over what waited under it and its conversations.
#[test]
fn a_device_replaced_before_it_registered_a_proof_hands_over_too() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-replaced-early");
    let owner = &team.owner;
    server.inject(Rule {
        suffix: "/hook-writer/enroll",
        status: 500,
        after_commit: false,
        min_entries: 0,
        needle: None,
        times: 100,
    });
    capture(owner, "talk", "before");
    drain(owner);
    offline(owner);
    capture(owner, "talk", "waiting");
    server.tap.rules.lock().unwrap().clear();
    let token = common::device_token(&team.owner_web, "owner agent again");
    set_token(owner, &main_config(owner), &server.url, &token);
    capture(owner, "talk", "after");
    drain(owner);
    drain(owner);
    assert_eq!(
        contents(&server, "talk"),
        ["before", "waiting", "after"],
        "{}",
        doctor(owner)
    );
    assert!(
        !doctor(owner).contains("retained capture"),
        "{}",
        doctor(owner)
    );
}

/// The server committed a send of the old device and its reply was lost: the new device neither
/// loses that capture nor stores it twice.
#[test]
fn a_lost_reply_is_not_sent_twice_after_a_token_replacement() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-replaced-lost");
    let owner = &team.owner;
    capture(owner, "talk", "before");
    drain(owner);
    server.inject(Rule {
        suffix: "/hook-events",
        status: 500,
        after_commit: true,
        min_entries: 0,
        needle: None,
        times: 1,
    });
    capture(owner, "talk", "reply lost");
    drain(owner);
    offline(owner);
    capture(owner, "talk", "waiting");
    assert_eq!(contents(&server, "talk"), ["before", "reply lost"]);
    let token = common::device_token(&team.owner_web, "owner agent again");
    set_token(owner, &main_config(owner), &server.url, &token);
    drain(owner);
    expire_backoff(owner, "talk");
    drain(owner);
    drain(owner);
    assert_eq!(
        contents(&server, "talk"),
        ["before", "reply lost", "waiting"],
        "{}",
        doctor(owner)
    );
    assert!(
        !doctor(owner).contains("retained capture"),
        "{}",
        doctor(owner)
    );
}

/// Two config files may hold two live tokens of one person on one computer. Neither takes the
/// other's conversations, not even after one of them held the other's token for a while.
#[test]
fn two_live_tokens_on_one_computer_never_take_each_others_sessions() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-two-live");
    let owner = &team.owner;
    let main = main_config(owner);
    let second = owner.home.join("second/config.json");
    std::fs::create_dir_all(second.parent().unwrap()).unwrap();
    std::fs::copy(&main, &second).unwrap();
    // The second file starts as a copy of the first, is used, and then gets its own token.
    capture_with(owner, &second, "copied", "while both held one token");
    drain_with(owner, &second);
    let token = common::device_token(&team.owner_web, "owner agent too");
    set_token(owner, &second, &server.url, &token);
    capture_with(owner, &main, "first", "one");
    drain_with(owner, &main);
    offline(owner);
    capture_with(owner, &main, "first", "waiting under the first");
    capture_with(owner, &second, "second", "from the second");
    drain_with(owner, &second);
    drain_with(owner, &second);
    assert_eq!(
        contents(&server, "first"),
        ["one"],
        "the second token took the first one's work"
    );
    assert_eq!(contents(&server, "second"), ["from the second"]);
    drain_with(owner, &main);
    drain_with(owner, &main);
    assert_eq!(
        contents(&server, "first"),
        ["one", "waiting under the first"]
    );
    assert_eq!(contents(&server, "second"), ["from the second"]);
}

/// A rotated token that has not sent anything yet still counts as in use: the other config file
/// asks the server whose it is before it moves anything.
#[test]
fn a_rotated_token_in_another_config_still_counts_as_in_use() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-two-rotated");
    let owner = &team.owner;
    let main = main_config(owner);
    let second = owner.home.join("second/config.json");
    std::fs::create_dir_all(second.parent().unwrap()).unwrap();
    std::fs::copy(&main, &second).unwrap();
    capture_with(owner, &second, "copied", "while both held one token");
    drain_with(owner, &second);
    let token = common::device_token(&team.owner_web, "owner agent too");
    set_token(owner, &second, &server.url, &token);
    capture_with(owner, &main, "first", "one");
    drain_with(owner, &main);
    offline(owner);
    capture_with(owner, &main, "first", "waiting under the first");
    let rotated = team
        .owner_web
        .post(
            "/cairn-memory/devices/rotate",
            &json!({"device_id": device_id(&team.owner_web, "owner agent")}),
        )
        .unwrap();
    set_token(
        owner,
        &main,
        &server.url,
        rotated["token"].as_str().unwrap(),
    );
    capture_with(owner, &second, "second", "from the second");
    drain_with(owner, &second);
    drain_with(owner, &second);
    assert_eq!(
        contents(&server, "first"),
        ["one"],
        "the second token took the first one's work"
    );
    drain_with(owner, &main);
    drain_with(owner, &main);
    assert_eq!(
        contents(&server, "first"),
        ["one", "waiting under the first"]
    );
}

/// Another account's token on the same computer takes nothing over, and doctor says why.
#[test]
fn another_persons_token_takes_nothing_over() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-other-person");
    let owner = &team.owner;
    capture(owner, "talk", "before");
    drain(owner);
    offline(owner);
    capture(owner, "talk", "the owner's");
    set_token(owner, &main_config(owner), &server.url, &team.member.token);
    capture(owner, "talk", "the member continues it");
    capture(owner, "mine", "the member's own");
    drain(owner);
    drain(owner);
    assert_eq!(contents(&server, "talk"), ["before"]);
    assert_eq!(contents(&server, "mine"), ["the member's own"]);
    let report = doctor(owner);
    assert!(report.contains("another account"), "{report}");
}

/// The move is safe to repeat: the server fails before or after its commit, the client stops after
/// the reply, or the server is too old to move anything.
#[test]
fn a_token_handover_survives_failures_on_both_sides() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-handover-faults");
    let owner = &team.owner;
    capture(owner, "talk", "before");
    drain(owner);
    offline(owner);
    capture(owner, "talk", "waiting");
    let token = common::device_token(&team.owner_web, "owner agent again");
    set_token(owner, &main_config(owner), &server.url, &token);
    let take_over = |status, after_commit, needle, times| Rule {
        suffix: "/take-over",
        status,
        after_commit,
        min_entries: 0,
        needle,
        times,
    };
    // A server without the route: the work stays, and doctor says what to do.
    server.inject(take_over(404, false, None, 100));
    drain(owner);
    drain(owner);
    assert_eq!(contents(&server, "talk"), ["before"]);
    let report = doctor(owner);
    assert!(report.contains("update the server"), "{report}");
    server.tap.rules.lock().unwrap().clear();
    // Failures before and after the commit, of the check and of the move.
    let session = Some("\"session_id\"");
    for rule in [
        take_over(500, false, None, 1),
        take_over(500, false, session, 1),
        take_over(500, true, session, 1),
    ] {
        server.inject(rule);
        drain(owner);
        expire_backoff(owner, "talk");
        assert_eq!(contents(&server, "talk"), ["before"]);
    }
    // The client stops between the server's reply and its own record.
    let stopped = drain_with_fault(owner, "take-over");
    assert_eq!(stopped.status.code(), Some(86), "{stopped:?}");
    expire_backoff(owner, "talk");
    drain(owner);
    drain(owner);
    assert_eq!(
        contents(&server, "talk"),
        ["before", "waiting"],
        "{}",
        doctor(owner)
    );
    // A server that refuses the move later does not stop conversations that need none.
    server.inject(take_over(403, false, session, 100));
    capture(owner, "later", "a new conversation");
    drain(owner);
    drain(owner);
    assert_eq!(
        contents(&server, "later"),
        ["a new conversation"],
        "{}",
        doctor(owner)
    );
}

/// Whether the drainer ends by itself; it is killed otherwise.
#[cfg(unix)]
fn leaves(drainer: &mut std::process::Child) -> bool {
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(20) {
        if let Some(status) = drainer.try_wait().unwrap() {
            return status.success();
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    drainer.kill().unwrap();
    drainer.wait().unwrap();
    false
}

/// Two config files with two tokens have a drainer each, and neither holds, waits for or blocks the
/// other's work, also not work an older release queued.
#[cfg(unix)]
#[test]
fn two_tokens_on_one_computer_each_send_their_own_work() {
    use sha2::{Digest, Sha256};

    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-two-drainers");
    let owner = &team.owner;
    let path = empty_process_list(owner);
    let main = main_config(owner);
    let second = owner.home.join("second/config.json");
    std::fs::create_dir_all(second.parent().unwrap()).unwrap();
    let token = common::device_token(&team.owner_web, "owner agent too");
    set_token(owner, &second, &server.url, &token);
    capture_with(owner, &second, "second", "from the second");
    let device =
        cairn_core::id::hex(&Sha256::digest(format!("cairn-outbox-v3\0{token}")))[..32].to_owned();
    std::fs::write(
        owner.home.join("second/outbox.json"),
        json!({"version": 3, "origin": server.url, "device": device, "events": [
            {"event_id": "older", "attempts": 0, "queued_at": 10,
             "body": {"session_id": "queued", "event_id": "older", "kind": "prompt",
                      "content": "queued before"}}]})
        .to_string(),
    )
    .unwrap();
    server.inject(Rule {
        suffix: "/hook-events",
        status: 500,
        after_commit: false,
        min_entries: 0,
        needle: Some("never arrives"),
        times: 1000,
    });
    capture_with(owner, &main, "stuck", "never arrives");
    let drainer = |config: &std::path::Path| {
        command(&owner.home)
            .env("CAIRN_CONFIG", config)
            .env("CAIRN_TEST_OUTBOX_PAUSE_MS", "200")
            .env("PATH", &path)
            .args(["outbox", "drain", "--scheduled"])
            .spawn()
            .unwrap()
    };
    let mut first = drainer(&main);
    // It is under way, with work of its own left.
    std::thread::sleep(std::time::Duration::from_secs(2));
    let mut other = drainer(&second);
    let sent = leaves(&mut other);
    let report = doctor(owner);
    assert!(
        sent && contents(&server, "second") == ["from the second"],
        "the second config's drainer did not send its work: {report}"
    );
    assert_eq!(contents(&server, "queued"), ["queued before"], "{report}");
    assert!(!report.contains("unresolved"), "{report}");
    // Work of the second, with no drainer of its own, does not keep the first one.
    capture_with(owner, &second, "later", "for the second to send");
    server.tap.rules.lock().unwrap().clear();
    expire_backoff(owner, "stuck");
    assert!(leaves(&mut first), "{}", doctor(owner));
    assert_eq!(contents(&server, "stuck"), ["never arrives"]);
    assert!(contents(&server, "later").is_empty());
    let report = doctor(owner);
    assert!(!report.contains("unresolved"), "{report}");
    drain_with(owner, &second);
    assert_eq!(contents(&server, "later"), ["for the second to send"]);
}

/// A send that failed and then worked leaves no hold behind, also when it was the session's last
/// entry.
#[test]
fn a_retried_checkpoint_leaves_no_hold_behind() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-checkpoint-retry");
    let owner = &team.owner;
    capture(owner, "talk", "before");
    drain(owner);
    // A checkpoint is queued only after tool work, behind captures that still wait.
    offline(owner);
    capture(owner, "talk", "waiting");
    let mut tool = command(&owner.home);
    tool.env("CAIRN_TEST_NO_DRAIN", "1")
        .args(["hook", "PostToolUse", "--agent", "claude"]);
    let call = json!({"session_id": "talk", "cwd": owner.home, "tool_name": "Bash",
        "tool_input": {"command": "cargo test"}, "tool_response": {"exit_code": 0}});
    assert!(with_stdin(&mut tool, &call.to_string()).status.success());
    hook(owner, "PreCompact", "talk", "", None);
    server.inject(Rule {
        suffix: "/session/checkpoint",
        status: 500,
        after_commit: false,
        min_entries: 0,
        needle: None,
        times: 1,
    });
    drain(owner);
    assert_eq!(contents(&server, "talk")[..2], ["before", "waiting"]);
    let report = doctor(owner);
    assert!(report.contains("warn  outbox"), "{report}");
    expire_backoff(owner, "talk");
    drain(owner);
    let report = doctor(owner);
    assert!(report.contains("ok    outbox"), "{report}");
}

/// A server that fails while it is shown another folder's proof has not refused it: no advice to
/// add a new device, and the next pass sends.
#[test]
fn a_server_failure_is_not_a_refused_installation_proof() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-proof-timeout");
    let owner = &team.owner;
    std::fs::create_dir_all(owner.home.join("state/cairn")).unwrap();
    std::fs::write(
        owner.home.join("state/cairn/hook-installation"),
        "\"the-usual-folders-installation-proof\"",
    )
    .unwrap();
    capture(owner, "first", "enrolls the usual folder");
    drain(owner);
    capture_in(owner, "fresh", "fresh", "from the other folder");
    server.inject(Rule {
        suffix: "/hook-writer/enroll",
        status: 500,
        after_commit: false,
        min_entries: 0,
        needle: Some("the-usual-folders-installation-proof"),
        times: 1,
    });
    drain_in(owner, "fresh");
    assert!(contents(&server, "fresh").is_empty());
    let report = doctor_in(owner, "fresh");
    assert!(!report.contains("new device"), "{report}");
    // Past the retry pause of the failed pass.
    std::thread::sleep(std::time::Duration::from_secs(3));
    drain_in(owner, "fresh");
    assert_eq!(contents(&server, "fresh"), ["from the other folder"]);
}

/// A Cairn process whose `XDG_STATE_HOME` is another folder is not an older hook: it does not hold
/// the switch-over to ordered sending.
#[cfg(unix)]
#[test]
fn a_process_of_another_state_folder_does_not_hold_the_switch_over() {
    use std::os::unix::fs::PermissionsExt;

    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-other-process");
    let owner = &team.owner;
    // Records the other folder beside the config file.
    capture_in(owner, "other", "there", "from the other folder");
    // A hook of that folder, alive while it waits for its input.
    let mut running = command(&owner.home)
        .env("XDG_STATE_HOME", owner.home.join("other"))
        .env("LOCALAPPDATA", owner.home.join("other"))
        .env("CAIRN_TEST_NO_DRAIN", "1")
        .args(["hook", "UserPromptSubmit", "--agent", "claude"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let records = owner.home.join("other/cairn/running");
    let prefix = format!("{}-", running.id());
    let started = std::time::Instant::now();
    while !std::fs::read_dir(&records)
        .unwrap()
        .flatten()
        .any(|record| record.file_name().to_string_lossy().starts_with(&prefix))
    {
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let path = empty_process_list(owner);
    let ps = owner.home.join("bin/ps");
    std::fs::write(
        &ps,
        format!(
            "#!/bin/sh\necho '{} {}'\n",
            running.id(),
            env!("CARGO_BIN_EXE_cairn")
        ),
    )
    .unwrap();
    std::fs::set_permissions(&ps, std::fs::Permissions::from_mode(0o755)).unwrap();
    capture(owner, "s", "waiting for the switch-over");
    let output = command(&owner.home)
        .env_remove("CAIRN_TEST_OUTBOX_MANUAL")
        .env("PATH", &path)
        .args(["outbox", "drain"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let report = doctor(owner);
    running.kill().unwrap();
    running.wait().unwrap();
    assert!(!report.contains("legacy hook process"), "{report}");
    assert_eq!(contents(&server, "s"), ["waiting for the switch-over"]);
}

/// One proof serves every server of a state folder, so the drainers of two servers change it one at
/// a time: a proof the second server accepted is not replaced under it.
#[test]
fn a_proof_one_server_accepted_is_not_replaced_by_another_servers_drainer() {
    let (Some(server), Some(other)) = (Server::start(), Server::start()) else {
        return;
    };
    let team = common::team(&server.url, "ordered-proof-race");
    let elsewhere = common::team(&other.url, "ordered-proof-race-other");
    let owner = &team.owner;
    let second = owner.home.join("second/config.json");
    std::fs::create_dir_all(second.parent().unwrap()).unwrap();
    let token = common::device_token(&elsewhere.owner_web, "owner agent there");
    set_token(owner, &second, &other.url, &token);
    // The first server accepted the proof of another folder; the usual one has its own.
    capture_in(owner, "moved", "moved", "from the other folder");
    drain_in(owner, "moved");
    std::fs::create_dir_all(owner.home.join("state/cairn")).unwrap();
    std::fs::write(
        owner.home.join("state/cairn/hook-installation"),
        "\"the-usual-folders-installation-proof\"",
    )
    .unwrap();
    capture(owner, "here", "for the first server");
    capture_with(owner, &second, "there", "for the second server");
    let (mut first, gate) = paused(owner, &["outbox", "drain"], None, "proof-replace");
    let mut meanwhile = command(&owner.home)
        .env("CAIRN_CONFIG", &second)
        .args(["outbox", "drain"])
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(3));
    drop(gate);
    assert!(first.wait().unwrap().success());
    assert!(meanwhile.wait().unwrap().success());
    capture_with(owner, &second, "there", "and one more");
    drain_with(owner, &second);
    assert_eq!(
        contents(&other, "there"),
        ["for the second server", "and one more"],
        "{}",
        doctor(owner)
    );
    assert_eq!(contents(&server, "here"), ["for the first server"]);
}

/// An update leaves the replaced binary's drainer at work for up to a retry pause: the new binary's
/// drainer does not wait for it.
#[test]
fn a_drainer_of_a_replaced_binary_does_not_keep_the_new_one_out() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "ordered-update-lock");
    let owner = &team.owner;
    drain(owner);
    // The binary from before the update: the same program in other bytes.
    let previous = owner
        .home
        .join(format!("previous-cairn{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(env!("CARGO_BIN_EXE_cairn"), &previous).unwrap();
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&previous)
        .unwrap();
    std::io::Write::write_all(&mut file, b"\0").unwrap();
    drop(file);
    capture(owner, "first", "delivered before the update");
    drain(owner);
    // The old drainer stays at its work, holding its lock.
    let mut run = std::process::Command::new(&previous);
    common::isolate(&mut run, &owner.home);
    let args = ["outbox", "drain", "--scheduled"];
    let (mut old, gate) = paused_in(run, owner, &args, None, "ack-floor-pause");
    capture(owner, "second", "saved after the update");
    let mut new = command(&owner.home).args(args).spawn().unwrap();
    assert!(leaves(&mut new), "{}", doctor(owner));
    assert_eq!(
        contents(&server, "second"),
        ["saved after the update"],
        "{}",
        doctor(owner)
    );
    drop(gate);
    assert!(leaves(&mut old), "{}", doctor(owner));
}

/// A killed process leaves its record behind: a drain removes it, and keeps the records that
/// running processes hold.
#[test]
fn a_drain_forgets_the_records_of_killed_processes() {
    let home = temp_dir("dead-records");
    let running = home.join("state/cairn/running");
    std::fs::create_dir_all(&running).unwrap();
    let left = running.join("4194001-left-by-a-killed-process");
    std::fs::File::create(&left)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120))
        .unwrap();
    // A process creates its record a moment before it locks it.
    let starting = running.join("4194003-made-a-moment-ago");
    std::fs::write(&starting, "").unwrap();
    let held = running.join("4194002-held-by-a-running-one");
    let record = std::fs::File::create(&held).unwrap();
    record.lock().unwrap();
    // It has no config, so it sends nothing.
    command(&home).args(["outbox", "drain"]).output().unwrap();
    assert!(!left.exists(), "the dead record stayed");
    assert!(held.exists(), "a held record was removed");
    assert!(starting.exists(), "a record not yet locked was removed");
}
