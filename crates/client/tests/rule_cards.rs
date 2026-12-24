//! Confirmed rule cards, client side: a card counts as shown only after the hook printed it. The
//! hook is the real binary and the server is the real one.
mod common;

use common::{Agent, Rule, Server, Stall, command, with_stdin};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};
use std::time::{Duration, Instant};

const POLL: &str = "/session/rule-cards";
const ACK: &str = "/session/rule-cards/ack";
const OLD_POLL: &str = "/session/new-rules";

fn start(label: &str) -> Option<(Server, common::Team)> {
    let server = Server::start()?;
    let team = common::team(&server.url, label);
    Some((server, team))
}

/// One Claude hook of `agent` with no drain after it. `envs` changes where and how it runs.
fn run(agent: &Agent, event: &str, session: &str, text: &str, envs: &[(&str, &str)]) -> Output {
    let mut hook = command(&agent.home);
    hook.env("CAIRN_TEST_NO_DRAIN", "1")
        .args(["hook", event, "--agent", "claude"])
        .envs(envs.iter().copied());
    with_stdin(&mut hook, &payload(agent, session, text))
}

fn payload(agent: &Agent, session: &str, text: &str) -> String {
    json!({
        "session_id": session, "cwd": agent.home, "prompt": text,
        "tool_name": "Bash", "tool_input": {"command": "cargo test"}
    })
    .to_string()
}

/// What a hook put into the context.
fn context(stdout: &[u8]) -> String {
    serde_json::from_slice::<Value>(stdout)
        .ok()
        .and_then(|reply| {
            reply["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

fn printed(output: &Output) -> String {
    assert!(output.status.success(), "{output:?}");
    context(&output.stdout)
}

fn prompt(agent: &Agent, session: &str, text: &str) -> String {
    printed(&run(agent, "UserPromptSubmit", session, text, &[]))
}

fn drain(agent: &Agent) {
    common::drain_outbox(&agent.home);
}

fn drain_with(agent: &Agent, envs: &[(&str, &str)]) {
    let output = command(&agent.home)
        .envs(envs.iter().copied())
        .args(["outbox", "drain"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// A session with its brief, on a device that sends in order.
fn begin(agent: &Agent, session: &str) {
    prompt(agent, session, "hello");
    drain(agent);
}

/// A personal rule saved by no session, so every session can be offered it.
fn rule(server: &Server, team: &common::Team, title: &str) -> String {
    rule_in(server, team, title, json!({}))
}

/// The same from a work context: a chat's rules are offered in that chat only.
fn rule_in(server: &Server, team: &common::Team, title: &str, context: Value) -> String {
    let context = serde_json::from_value(context).unwrap();
    server
        .block_on(
            server
                .store
                .save(&team.owner_id, cairn_store::testing::rule(title), &context),
        )
        .unwrap()
        .id
}

fn fault(suffix: &'static str, status: u16, after_commit: bool, times: usize) -> Rule {
    Rule {
        suffix,
        status,
        after_commit,
        min_entries: 0,
        needle: None,
        times,
    }
}

fn clear_faults(server: &Server) {
    server.tap.rules.lock().unwrap().clear();
}

/// The marker files below `state`, one per printed block still to be confirmed.
fn marker_files(state: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(state.join("cairn/spool"))
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|origin| {
            std::fs::read_dir(origin.path().join("cards"))
                .into_iter()
                .flatten()
        })
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|end| end == "json"))
        .collect()
}

fn markers_in(state: &Path) -> Vec<Value> {
    marker_files(state)
        .iter()
        .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap())
        .collect()
}

fn markers(agent: &Agent) -> Vec<Value> {
    markers_in(&agent.home.join("state"))
}

/// Lets the next sender try every waiting marker now: the pause after a failure is wall-clock time.
fn retry_now(state: &Path) {
    for path in marker_files(state) {
        let mut marker: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        marker["retry_at"] = json!(0);
        std::fs::write(&path, marker.to_string()).unwrap();
    }
}

fn pushed(server: &Server, memory: &str) -> i64 {
    server
        .block_on(
            sqlx::query_scalar(
                "SELECT coalesce(max(pushed), 0)::bigint FROM push_usage WHERE memory_id = $1",
            )
            .bind(memory)
            .fetch_one(server.store.pool()),
        )
        .unwrap()
}

fn states(server: &Server, session: &str) -> Vec<String> {
    server
        .block_on(
            sqlx::query_scalar(
                "SELECT state FROM rule_deliveries WHERE session_id = $1 ORDER BY receipt_id",
            )
            .bind(session)
            .fetch_all(server.store.pool()),
        )
        .unwrap()
}

fn doctor(agent: &Agent) -> String {
    String::from_utf8_lossy(&agent.run(&["doctor"]).stdout).into_owned()
}

/// Rewrites the hook state of the agent's one session.
fn edit_state(agent: &Agent, edit: impl Fn(&mut Value)) {
    let dir = agent.home.join("cairn/hook-state");
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|end| end == "json") {
            let mut state: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            edit(&mut state);
            std::fs::write(&path, state.to_string()).unwrap();
        }
    }
}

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

/// `cairn setup` with `token` in the config file at `config`.
fn set_token(agent: &Agent, config: &Path, url: &str, token: &str) {
    let mut setup = command(&agent.home);
    setup.env("CAIRN_CONFIG", config).args(["setup", url]);
    let output = with_stdin(&mut setup, token);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn a_printed_card_is_confirmed_and_counted_once() {
    let Some((server, team)) = start("cards-basic") else {
        return;
    };
    let agent = &team.owner;
    begin(agent, "s1");
    let id = rule(&server, &team, "Amber lantern rule");
    assert!(prompt(agent, "s1", "one").contains(&id));
    assert_eq!(states(&server, "s1"), ["confirmed"]);
    assert_eq!(pushed(&server, &id), 1);
    assert_eq!(markers(agent), Vec::<Value>::new());
    assert!(!prompt(agent, "s1", "two").contains(&id));
    assert!(server.seen(OLD_POLL).is_empty());
}

#[test]
fn a_lost_poll_or_ack_reply_prints_the_card_once_and_counts_it_once() {
    let Some((server, team)) = start("cards-lost") else {
        return;
    };
    let agent = &team.owner;
    let state = agent.home.join("state");
    begin(agent, "s1");
    let first = rule(&server, &team, "Basalt orchard rule");
    // The poll committed and its reply was lost: the next poll prints the card.
    server.inject(fault(POLL, 500, true, 1));
    assert!(!prompt(agent, "s1", "one").contains(&first));
    assert!(markers(agent).is_empty());
    // The acknowledgement committed and its reply was lost.
    server.inject(fault(ACK, 500, true, 1));
    assert!(prompt(agent, "s1", "two").contains(&first));
    assert_eq!(markers(agent).len(), 1);
    assert!(!prompt(agent, "s1", "three").contains(&first));
    retry_now(&state);
    drain(agent);
    assert!(markers(agent).is_empty(), "{:?}", markers(agent));
    assert_eq!(pushed(&server, &first), 1);
    // The acknowledgement never arrived: the server offers the card again, not to be printed.
    let second = rule(&server, &team, "Cedar quarry rule");
    server.inject(fault(ACK, 503, false, 1));
    assert!(prompt(agent, "s1", "four").contains(&second));
    let polls = server.seen(POLL).len();
    assert!(!prompt(agent, "s1", "five").contains(&second));
    assert_eq!(server.seen(POLL).len(), polls + 1);
    retry_now(&state);
    drain(agent);
    assert!(markers(agent).is_empty(), "{:?}", markers(agent));
    assert_eq!(pushed(&server, &second), 1);
}

#[test]
fn a_hook_killed_around_its_marker_counts_the_card_once() {
    let Some((server, team)) = start("cards-killed") else {
        return;
    };
    let agent = &team.owner;
    begin(agent, "s1");
    let kill = |fault: &str| {
        let output = run(
            agent,
            "UserPromptSubmit",
            "s1",
            fault,
            &[("CAIRN_TEST_OUTBOX_FAULT", fault)],
        );
        assert_eq!(output.status.code(), Some(86), "{output:?}");
        context(&output.stdout)
    };
    // Printed, then killed before the record: the card may be printed again.
    let first = rule(&server, &team, "Damson furrow rule");
    assert!(kill("card-printed").contains(&first));
    assert!(markers(agent).is_empty());
    assert!(prompt(agent, "s1", "again").contains(&first));
    assert_eq!(pushed(&server, &first), 1);
    // Killed after the record: it is not printed again, and the sender confirms it.
    let second = rule(&server, &team, "Elder wharf rule");
    assert!(kill("card-marked").contains(&second));
    assert_eq!(markers(agent).len(), 1);
    assert!(!prompt(agent, "s1", "later").contains(&second));
    drain(agent);
    assert!(markers(agent).is_empty(), "{:?}", markers(agent));
    assert_eq!(pushed(&server, &second), 1);
}

#[test]
fn a_closed_stdout_records_nothing_and_the_card_returns() {
    let Some((server, team)) = start("cards-closed") else {
        return;
    };
    let agent = &team.owner;
    begin(agent, "s1");
    let id = rule(&server, &team, "Fennel granary rule");
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut hook = command(&agent.home);
    let mut child = hook
        .env("CAIRN_TEST_NO_DRAIN", "1")
        .args(["hook", "UserPromptSubmit", "--agent", "claude"])
        .stdin(Stdio::piped())
        .stdout(writer)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "{}",
        payload(agent, "s1", "one")
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    assert!(!errors.contains("panicked"), "{errors}");
    assert!(markers(agent).is_empty());
    assert_eq!(states(&server, "s1"), ["pending"]);
    assert!(prompt(agent, "s1", "two").contains(&id));
    assert_eq!(pushed(&server, &id), 1);
}

#[test]
fn a_slow_reader_holds_the_poll_and_nothing_else() {
    let Some((server, team)) = start("cards-slow") else {
        return;
    };
    let agent = &team.owner;
    begin(agent, "s1");
    let id = rule(&server, &team, "Gorse lockgate rule");
    // A full pipe that nobody reads yet: the hook's reply waits in its write. The filler is NUL,
    // which no reply holds.
    let (mut reader, writer) = std::io::pipe().unwrap();
    let mut filler = writer.try_clone().unwrap();
    let filling = std::thread::spawn(move || filler.write_all(&vec![0u8; 1 << 20]).unwrap());
    std::thread::sleep(Duration::from_millis(300));
    let mut hook = command(&agent.home);
    hook.env("CAIRN_TEST_NO_DRAIN", "1")
        .args(["hook", "UserPromptSubmit", "--agent", "claude"])
        .stdin(Stdio::piped())
        .stdout(writer)
        .stderr(Stdio::null());
    let mut child = hook.spawn().unwrap();
    // The command holds a copy of the write end, which would keep the pipe open.
    drop(hook);
    writeln!(
        child.stdin.take().unwrap(),
        "{}",
        payload(agent, "s1", "one")
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while server.seen(POLL).is_empty() {
        assert!(Instant::now() < deadline, "no poll");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        child.try_wait().unwrap().is_none(),
        "the write did not block"
    );
    assert!(markers(agent).is_empty());
    // Another prompt of the session: captured and recalled, with no poll of its own.
    let recalls = server.seen("/session/prompt-recall").len();
    let during = "Which amber lantern rule applies to the harbour gate?";
    assert!(!prompt(agent, "s1", during).contains(&id));
    assert_eq!(server.seen(POLL).len(), 1);
    assert_eq!(server.seen("/session/prompt-recall").len(), recalls + 1);
    let captured: i64 = {
        drain(agent);
        server
            .block_on(
                sqlx::query_scalar("SELECT count(*) FROM observations WHERE content = $1")
                    .bind(during)
                    .fetch_one(server.store.pool()),
            )
            .unwrap()
    };
    assert_eq!(captured, 1);
    // The reader goes on: the reply arrives, then the record and its confirmation.
    server.inject(fault(ACK, 503, false, 1));
    let mut all = Vec::new();
    reader.read_to_end(&mut all).unwrap();
    filling.join().unwrap();
    assert!(child.wait().unwrap().success());
    all.retain(|byte| *byte != 0);
    assert!(
        context(&all).contains(&id),
        "{}",
        String::from_utf8_lossy(&all)
    );
    assert_eq!(markers(agent).len(), 1);
}

#[test]
fn the_background_sender_confirms_a_card_after_the_session_ends() {
    let Some((server, team)) = start("cards-end") else {
        return;
    };
    let agent = &team.owner;
    begin(agent, "s1");
    let id = rule(&server, &team, "Hazel kiln rule");
    server.inject(fault(ACK, 503, false, 1));
    assert!(prompt(agent, "s1", "one").contains(&id));
    assert_eq!(states(&server, "s1"), ["pending"]);
    let mut hook = command(&agent.home);
    hook.env("CAIRN_TEST_NO_DRAIN", "1")
        .env_remove("CAIRN_TEST_OUTBOX_MANUAL")
        .env("CAIRN_TEST_OUTBOX_PAUSE_MS", "200")
        .args(["hook", "SessionEnd", "--agent", "claude"]);
    printed(&with_stdin(&mut hook, &payload(agent, "s1", "")));
    let deadline = Instant::now() + Duration::from_secs(60);
    while !markers(agent).is_empty() {
        assert!(Instant::now() < deadline, "{}", doctor(agent));
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(states(&server, "s1"), ["confirmed"]);
    assert_eq!(pushed(&server, &id), 1);
}

#[test]
fn two_devices_count_a_card_once() {
    let Some((server, team)) = start("cards-devices") else {
        return;
    };
    let agent = &team.owner;
    let phone = Agent::setup(
        "cards-devices-phone",
        &server.url,
        &common::device_token(&team.owner_web, "phone"),
    );
    begin(agent, "s1");
    begin(&phone, "s1");
    let id = rule(&server, &team, "Iris kettle rule");
    server.inject(fault(ACK, 503, false, 1));
    assert!(prompt(agent, "s1", "one").contains(&id));
    // The other device has not printed it, so it does, and confirms it.
    assert!(prompt(&phone, "s1", "two").contains(&id));
    assert_eq!(states(&server, "s1"), ["confirmed"]);
    retry_now(&agent.home.join("state"));
    drain(agent);
    assert!(markers(agent).is_empty() && markers(&phone).is_empty());
    assert_eq!(pushed(&server, &id), 1);
}

#[test]
fn a_replaced_token_confirms_the_cards_shown_under_the_old_one() {
    for revoked in [true, false] {
        let Some((server, team)) = start(&format!("cards-replaced-{revoked}")) else {
            return;
        };
        let agent = &team.owner;
        let state = agent.home.join("state");
        begin(agent, "talk");
        begin(agent, "quiet");
        drain(agent);
        let id = rule(&server, &team, "Juniper lathe rule");
        server.inject(fault(ACK, 503, false, 100));
        assert!(prompt(agent, "talk", "waiting").contains(&id));
        // A session that only polls: nothing but its marker ties it to the new token.
        let shown = printed(&run(agent, "PreToolUse", "quiet", "", &[]));
        assert!(shown.contains(&id), "{shown}");
        assert_eq!(markers(agent).len(), 2);
        let old = device_id(&team.owner_web, "owner agent");
        if revoked {
            team.owner_web
                .post("/cairn-memory/devices/revoke", &json!({"device_id": old}))
                .unwrap();
        }
        let token = common::device_token(&team.owner_web, "owner agent again");
        set_token(
            agent,
            &agent.home.join("cairn/config.json"),
            &server.url,
            &token,
        );
        clear_faults(&server);
        retry_now(&state);
        drain(agent);
        drain(agent);
        assert!(markers(agent).is_empty(), "{revoked}: {}", doctor(agent));
        assert_eq!(states(&server, "talk"), ["confirmed"], "{revoked}");
        assert_eq!(states(&server, "quiet"), ["confirmed"], "{revoked}");
    }
}

#[test]
fn each_config_file_confirms_its_own_cards() {
    let Some((server, team)) = start("cards-two-configs") else {
        return;
    };
    let agent = &team.owner;
    let state = agent.home.join("state");
    let second = agent.home.join("second/config.json");
    std::fs::create_dir_all(second.parent().unwrap()).unwrap();
    let token = common::device_token(&team.owner_web, "owner agent too");
    set_token(agent, &second, &server.url, &token);
    let there = [("CAIRN_CONFIG", second.to_str().unwrap())];
    let there_prompt =
        |session: &str, text: &str| printed(&run(agent, "UserPromptSubmit", session, text, &there));
    begin(agent, "s1");
    there_prompt("s2", "hello");
    drain_with(agent, &there);
    let id = rule(&server, &team, "Kelp mortar rule");
    server.inject(fault(ACK, 503, false, 2));
    assert!(prompt(agent, "s1", "one").contains(&id));
    assert!(there_prompt("s2", "two").contains(&id));
    clear_faults(&server);
    retry_now(&state);
    drain(agent);
    drain(agent);
    assert_eq!(states(&server, "s1"), ["confirmed"]);
    assert_eq!(states(&server, "s2"), ["pending"], "{}", doctor(agent));
    drain_with(agent, &there);
    assert_eq!(states(&server, "s2"), ["confirmed"]);
    assert!(markers(agent).is_empty());
}

#[test]
fn a_missing_route_stops_the_poll_until_it_is_offered_again() {
    let Some((server, team)) = start("cards-rollback") else {
        return;
    };
    let agent = &team.owner;
    let state = agent.home.join("state");
    begin(agent, "s1");
    let first = rule(&server, &team, "Larch anvil rule");
    server.inject(fault(ACK, 404, false, 100));
    assert!(prompt(agent, "s1", "one").contains(&first));
    let report = doctor(agent);
    assert!(
        report.contains("1 shown rule card waits for confirmation")
            && report.contains("update the server"),
        "{report}"
    );
    let second = rule(&server, &team, "Myrtle beacon rule");
    server.inject(fault(POLL, 404, false, 1));
    assert!(!prompt(agent, "s1", "two").contains(&second));
    let polls = server.seen(POLL).len();
    assert!(!prompt(agent, "s1", "three").contains(&second));
    assert_eq!(server.seen(POLL).len(), polls, "polled a missing route");
    // A server too old for discover offers nothing either.
    server.inject(fault("/hook-writer/discover", 404, false, 1));
    std::thread::sleep(Duration::from_millis(1100));
    drain(agent);
    assert!(!prompt(agent, "s1", "four").contains(&second));
    assert_eq!(server.seen(POLL).len(), polls, "polled a missing route");
    assert_eq!(markers(agent).len(), 1, "the marker is kept");
    // The server is back.
    clear_faults(&server);
    retry_now(&state);
    drain(agent);
    assert!(prompt(agent, "s1", "five").contains(&second));
    assert!(markers(agent).is_empty(), "{:?}", markers(agent));
    assert_eq!(pushed(&server, &first), 1);
    assert_eq!(pushed(&server, &second), 1);
    assert!(server.seen(OLD_POLL).is_empty());
}

#[test]
fn a_session_begun_before_the_route_learns_it_from_discover() {
    let Some((server, team)) = start("cards-resumed") else {
        return;
    };
    let agent = &team.owner;
    begin(agent, "s1");
    // What a 0.1.21 hook stored: the server's rule updates, and nothing about receipts.
    edit_state(agent, |state| {
        state.as_object_mut().unwrap().remove("rule_cards");
    });
    let id = rule(&server, &team, "Nettle harbor rule");
    assert!(prompt(agent, "s1", "one").contains(&id));
    assert_eq!(states(&server, "s1"), ["confirmed"]);
    assert!(server.seen(OLD_POLL).is_empty());
}

#[test]
fn a_chat_card_stays_in_its_thread() {
    let Some((server, team)) = start("cards-chat") else {
        return;
    };
    let agent = &team.owner;
    let session = format!("hchat_{}", "c".repeat(32));
    let chat = |thread: &str| {
        json!({"platform": "matrix", "kind": "dm", "chat_id_hash": "a".repeat(64),
               "thread_id_hash": thread.repeat(64)})
    };
    let say = |thread: &str, text: &str| {
        let body = json!({"session_id": session, "chat_context": chat(thread),
                          "user_message": text});
        let mut hook = command(&agent.home);
        hook.env("CAIRN_TEST_NO_DRAIN", "1").args([
            "hook",
            "UserPromptSubmit",
            "--agent",
            "hermes",
        ]);
        printed(&with_stdin(&mut hook, &body.to_string()))
    };
    say("d", "hello");
    drain(agent);
    let in_thread = json!({"chat": chat("d")});
    let id = rule_in(&server, &team, "Ochre granary rule", in_thread.clone());
    server.inject(fault(ACK, 503, false, 1));
    let first = say("d", "one");
    assert!(first.contains(&id));
    let marker = markers(agent).remove(0);
    assert_eq!(marker["session_id"], session.as_str());
    assert_eq!(marker["chat"], chat("d"));
    retry_now(&agent.home.join("state"));
    drain(agent);
    assert_eq!(states(&server, &session), ["confirmed"]);
    // Another thread of the chat is refused: nothing is printed or recorded there.
    let second = rule_in(&server, &team, "Poplar sluice rule", in_thread);
    assert!(!say("e", "two").contains(&second));
    assert!(markers(agent).is_empty());
    assert!(say("d", "three").contains(&second));
}

#[test]
fn a_poll_keeps_the_hook_inside_its_time() {
    let stall = Stall::default();
    let Some(server) = Server::start_with(stall.clone()) else {
        return;
    };
    let team = common::team(&server.url, "cards-time");
    let agent = &team.owner;
    begin(agent, "s1");
    let id = rule(&server, &team, "Quince capstan rule");
    let hold = |suffix: &str, millis: u64| {
        *stall.lock().unwrap() = Some((suffix.to_owned(), Duration::from_millis(millis)));
    };
    // With the product's own deadlines: Claude allows 3 s before a tool.
    let before_tool = || {
        let started = Instant::now();
        let mut hook = command(&agent.home);
        hook.env("CAIRN_TEST_NO_DRAIN", "1")
            .env_remove("CAIRN_TEST_RECALL_TIMEOUT_MS")
            .args(["hook", "PreToolUse", "--agent", "claude"]);
        let text = printed(&with_stdin(&mut hook, &payload(agent, "s1", "")));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
        text
    };
    // The reply is too slow: nothing is printed or recorded, and the card is offered again.
    hold(POLL, 2500);
    assert!(!before_tool().contains(&id));
    assert!(markers(agent).is_empty());
    *stall.lock().unwrap() = None;
    assert!(prompt(agent, "s1", "one").contains(&id));
    // A request before it used the time: the poll is not sent at all.
    let second = rule(&server, &team, "Rowan ferry rule");
    edit_state(agent, |state| {
        state.as_object_mut().unwrap().remove("new_rules_asked_at");
    });
    let polls = server.seen(POLL).len();
    hold("/session/command-recall", 1500);
    assert!(!before_tool().contains(&second));
    assert_eq!(server.seen(POLL).len(), polls, "a late poll was sent");
    *stall.lock().unwrap() = None;
    // Put off, not used up: the next tool call with time left asks and prints it.
    let text = printed(&run(agent, "PreToolUse", "s1", "", &[]));
    assert!(text.contains(&second), "{text}");
}

#[test]
fn doctor_counts_held_cards_only_when_a_person_can_act() {
    let Some((server, team)) = start("cards-doctor") else {
        return;
    };
    let agent = &team.owner;
    begin(agent, "s1");
    let id = rule(&server, &team, "Sorrel winch rule");
    server.inject(fault(ACK, 503, false, 100));
    assert!(prompt(agent, "s1", "one").contains(&id));
    let report = doctor(agent);
    assert!(!report.contains("rule card"), "{report}");
    clear_faults(&server);
    let config = agent.home.join("cairn/config.json");
    set_token(agent, &config, &server.url, &team.member.token);
    retry_now(&agent.home.join("state"));
    drain(agent);
    let report = doctor(agent);
    assert!(
        report.contains("1 shown rule card waits for confirmation")
            && report.contains("another account"),
        "{report}"
    );
    assert_eq!(markers(agent).len(), 1);
}

#[test]
fn cards_of_another_state_folder_are_counted_and_sent_from_there() {
    let Some((server, team)) = start("cards-folder") else {
        return;
    };
    let agent = &team.owner;
    begin(agent, "s1");
    let other = agent.home.join("elsewhere");
    let there = [
        ("XDG_STATE_HOME", other.to_str().unwrap()),
        ("LOCALAPPDATA", other.to_str().unwrap()),
    ];
    let there_prompt = |text: &str| printed(&run(agent, "UserPromptSubmit", "s1", text, &there));
    there_prompt("there");
    drain_with(agent, &there);
    let id = rule(&server, &team, "Teasel mooring rule");
    server.inject(fault(ACK, 503, false, 1));
    assert!(there_prompt("one").contains(&id));
    assert_eq!(markers_in(&other).len(), 1);
    let report = doctor(agent);
    assert!(
        report.contains("state folder") && report.contains("1 unconfirmed rule card"),
        "{report}"
    );
    // Printed there, so not again from the usual folder.
    assert!(!prompt(agent, "s1", "two").contains(&id));
    retry_now(&other);
    drain_with(agent, &there);
    assert!(markers_in(&other).is_empty(), "{}", doctor(agent));
    assert_eq!(states(&server, "s1"), ["confirmed"]);
    assert_eq!(pushed(&server, &id), 1);
}

#[test]
fn a_refused_card_does_not_stop_the_others_or_count_as_a_capture() {
    let Some((server, team)) = start("cards-refused") else {
        return;
    };
    let agent = &team.owner;
    begin(agent, "kept");
    begin(agent, "sent");
    let id = rule(&server, &team, "Umber sluice rule");
    server.inject(fault(ACK, 503, false, 2));
    assert!(prompt(agent, "kept", "one").contains(&id));
    assert!(prompt(agent, "sent", "two").contains(&id));
    clear_faults(&server);
    server.inject(Rule {
        needle: Some("\"kept\""),
        ..fault(ACK, 403, false, 100)
    });
    retry_now(&agent.home.join("state"));
    drain(agent);
    assert_eq!(states(&server, "kept"), ["pending"]);
    assert_eq!(states(&server, "sent"), ["confirmed"]);
    assert_eq!(markers(agent).len(), 1);
    let report = doctor(agent);
    assert!(!report.contains("retained capture"), "{report}");
}

/// A background sender as a hook starts it, with the product's own request timeout, retrying
/// quickly, every record due now.
fn sender(agent: &Agent) -> Child {
    retry_now(&agent.home.join("state"));
    command(&agent.home)
        .env_remove("CAIRN_TEST_RECALL_TIMEOUT_MS")
        .env("CAIRN_TEST_OUTBOX_PAUSE_MS", "200")
        .args(["outbox", "drain", "--scheduled"])
        .spawn()
        .unwrap()
}

/// Whether the sender ends by itself within `wait`. One that does not is stopped.
fn left(mut sender: Child, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if sender.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    sender.kill().unwrap();
    sender.wait().unwrap();
    false
}

#[test]
fn the_sender_stays_for_a_failure_and_leaves_when_only_refused_cards_wait() {
    let stall = Stall::default();
    let Some(server) = Server::start_with(stall.clone()) else {
        return;
    };
    let team = common::team(&server.url, "cards-sender");
    let agent = &team.owner;
    begin(agent, "s1");
    // A reply that does not arrive in time is a network failure: the sender stays for one that does.
    let lost = rule(&server, &team, "Vetch anvil rule");
    server.inject(fault(ACK, 503, false, 1));
    assert!(prompt(agent, "s1", "one").contains(&lost));
    *stall.lock().unwrap() = Some((ACK.to_owned(), Duration::from_secs(10)));
    let mut running = sender(agent);
    std::thread::sleep(Duration::from_secs(4));
    assert!(running.try_wait().unwrap().is_none(), "{}", doctor(agent));
    *stall.lock().unwrap() = None;
    assert!(left(running, Duration::from_secs(60)), "{}", doctor(agent));
    assert!(markers(agent).is_empty());

    let id = rule(&server, &team, "Willow bellows rule");
    server.inject(fault(ACK, 503, false, 100));
    assert!(prompt(agent, "s1", "two").contains(&id));
    for status in [503, 429] {
        clear_faults(&server);
        server.inject(fault(ACK, status, false, 100));
        assert!(!left(sender(agent), Duration::from_secs(3)), "{status}");
    }
    for status in [401, 404, 405, 403] {
        clear_faults(&server);
        server.inject(fault(ACK, status, false, 100));
        assert!(left(sender(agent), Duration::from_secs(20)), "{status}");
        assert_eq!(markers(agent).len(), 1, "{status}");
    }
    // Nobody can act on the last refusal.
    let report = doctor(agent);
    assert!(!report.contains("rule card"), "{report}");
    // A later hook starts a sender, which tries the record again.
    clear_faults(&server);
    retry_now(&agent.home.join("state"));
    let mut hook = command(&agent.home);
    hook.env("CAIRN_TEST_NO_DRAIN", "1")
        .env_remove("CAIRN_TEST_OUTBOX_MANUAL")
        .env("CAIRN_TEST_OUTBOX_PAUSE_MS", "200")
        .args(["hook", "SessionEnd", "--agent", "claude"]);
    printed(&with_stdin(&mut hook, &payload(agent, "s1", "")));
    let deadline = Instant::now() + Duration::from_secs(60);
    while !markers(agent).is_empty() {
        assert!(Instant::now() < deadline, "{}", doctor(agent));
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(states(&server, "s1"), ["confirmed", "confirmed"]);
    assert_eq!(pushed(&server, &id), 1);
}

#[test]
fn the_sender_leaves_a_rolled_back_server_and_confirms_the_card_after_the_upgrade() {
    let Some(server) = Server::start() else {
        return;
    };
    let team = common::team(&server.url, "cards-rolled-back");
    let agent = &team.owner;
    begin(agent, "s1");
    let id = rule(&server, &team, "Vetch anvil rule");
    server.inject(fault(ACK, 503, false, 1));
    assert!(prompt(agent, "s1", "one").contains(&id));
    // A release before 0.1.22 has none of these routes. A device that already sends in order can
    // send it nothing, so with only a card record left a sender has nothing to wait for.
    clear_faults(&server);
    for route in [
        "/hook-writer/discover",
        "/hook-events",
        "/session/rule-cards",
        ACK,
    ] {
        server.inject(fault(route, 404, false, 1000));
    }
    assert!(
        left(sender(agent), Duration::from_secs(20)),
        "{}",
        doctor(agent)
    );
    assert_eq!(markers(agent).len(), 1);
    // A capture waits for the upgrade, and its sender waits with it.
    prompt(agent, "s1", "two");
    assert!(!left(sender(agent), Duration::from_secs(3)));
    clear_faults(&server);
    assert!(
        left(sender(agent), Duration::from_secs(60)),
        "{}",
        doctor(agent)
    );
    assert!(markers(agent).is_empty(), "{}", doctor(agent));
    assert_eq!(states(&server, "s1"), ["confirmed"]);
    assert_eq!(pushed(&server, &id), 1);
}

#[test]
fn the_sender_stays_for_a_hand_over_only_while_one_may_still_happen() {
    const TAKE_OVER: &str = "/hook-writer/take-over";
    let Some((server, team)) = start("cards-hand-over") else {
        return;
    };
    let agent = &team.owner;
    let config = agent.home.join("cairn/config.json");
    begin(agent, "s1");
    let id = rule(&server, &team, "Yarrow bobbin rule");
    server.inject(fault(ACK, 503, false, 100));
    assert!(prompt(agent, "s1", "one").contains(&id));
    // No capture stays behind: only the card record belongs to the old token.
    drain(agent);
    let token = common::device_token(&team.owner_web, "owner agent again");
    set_token(agent, &config, &server.url, &token);
    clear_faults(&server);
    server.inject(fault(TAKE_OVER, 503, false, 100));
    assert!(!left(sender(agent), Duration::from_secs(3)), "not yet");
    clear_faults(&server);
    server.inject(fault(TAKE_OVER, 403, false, 100));
    assert!(left(sender(agent), Duration::from_secs(20)), "refused");
    assert_eq!(markers(agent).len(), 1);
    clear_faults(&server);
    set_token(agent, &config, &server.url, &team.member.token);
    assert!(
        left(sender(agent), Duration::from_secs(20)),
        "another account"
    );
    assert_eq!(markers(agent).len(), 1);
}
