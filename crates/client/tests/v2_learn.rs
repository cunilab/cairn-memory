//! What Cairn learns while an agent works, through the real program: errors that come back, commands that
//! work, warnings that were wrong, and text of somebody else.

mod common;

use common::Server;
use common::desk::{Claude, Desk, code};
use serde_json::{Value, json};

const ERROR: &str = "Exit code 101\n   Compiling shop v0.1.0\nerror: no cached data for this query, the SQLX_OFFLINE variable is set\n  --> src/a.rs:2:5\n\nerror: could not compile `shop` (lib) due to 1 previous error";

fn fails(desk: &Desk, session: &str, command: &str, output: &str) -> String {
    let body = json!({"session_id": session, "tool_name": "Bash", "tool_input": {"command": command}, "error": output});
    desk.gets("claude", "PostToolUseFailure", body)
}

fn works(desk: &Desk, session: &str, command: &str) -> String {
    let result = json!({"stdout": "fine", "stderr": "", "interrupted": false});
    desk.runs("claude", session, command, result)
}

fn one<T>(server: &Server, query: &'static str) -> T
where
    T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
{
    server
        .block_on(sqlx::query_scalar(query).fetch_one(server.store.pool()))
        .unwrap()
}

#[test]
fn an_error_that_comes_back_brings_what_ended_it_and_then_the_reminder() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-errors");
    desk.write("src/a.rs", "fn a() {\n    query!(\"select 1\");\n}\n");
    assert_eq!(fails(&desk, "s1", "cargo test", ERROR), "");
    works(&desk, "s1", "cargo sqlx prepare");
    assert_eq!(works(&desk, "s1", "cargo test"), "");
    let stop = |session: &str| desk.gets("claude", "Stop", json!({"session_id": session}));
    assert_eq!(stop("s1"), "", "once says nothing");

    // Other lines stand above it now, and it ran another way.
    desk.write(
        "src/a.rs",
        "// one\n// two\nfn a() {\n    query!(\"select 1\");\n}\n",
    );
    let moved = ERROR.replace("a.rs:2:5", "a.rs:4:5");
    let help = fails(&desk, "s2", "cd . && cargo test 2>&1 | tail -20", &moved);
    assert!(
        help.starts_with("cairn seen in 1 session here, last on 20"),
        "{help}"
    );
    assert!(
        help.ends_with("it worked again after: `cargo sqlx prepare` (1)\nend"),
        "{help}"
    );
    // An edit ended it this time.
    let edit = json!({"session_id": "s2", "tool_name": "Edit", "tool_response": {"filePath": "x"},
                      "tool_input": {"file_path": desk.dir.join("src/a.rs"), "old_string": "1", "new_string": "2"}});
    desk.gets("claude", "PostToolUse", edit);
    works(&desk, "s2", "cargo test");
    let asked = stop("s2");
    assert!(
        asked.starts_with(
            "This error ended for the second time, and no memory knows it: \"error: no cached data"
        ),
        "{asked}"
    );
    assert_eq!(stop("s2"), "");
    let help = fails(&desk, "s3", "cargo test", &moved);
    assert!(
        help.contains("`cargo sqlx prepare` (1)") && help.contains("a change in src/a.rs (1)"),
        "{help}"
    );
    // The output stays here. The server has one line.
    let lines: String = one(
        &server,
        "SELECT string_agg(command || '|' || line, ';') FROM errors",
    );
    assert_eq!(
        lines,
        "cargo test|error: no cached data for this query, the SQLX_OFFLINE variable is set"
    );
    let kept: i64 = one(
        &server,
        "SELECT count(*) FROM observations WHERE content LIKE '%Compiling shop%'",
    );
    assert_eq!(kept, 0);
    // `grep` without a hit ends like a failure, and nothing is wrong.
    assert_eq!(fails(&desk, "s3", "grep -r nothing src", "Exit code 1"), "");
    let errors: i64 = one(&server, "SELECT count(*) FROM errors");
    assert_eq!(errors, 1);
}

#[test]
fn a_command_that_works_here_stands_at_the_start_and_an_advice_counts_when_it_was_followed() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-works");
    for session in ["s1", "s2"] {
        works(&desk, session, "make test");
        works(&desk, session, "make test");
        works(&desk, session, "cd web && npm run build");
    }
    let opening = desk.starts("claude", "s3", "startup");
    assert!(
        opening.ends_with("\nworks here: test `make test`\nend"),
        "{opening}"
    );

    let lesson = desk.keep(
        "When `cargo test` has no cached data for a query, run `cargo sqlx prepare`.",
        &[],
    );
    let mut helped = 0;
    for n in 0..6 {
        let session = format!("help-{n}");
        let help = fails(&desk, &session, "cargo test", ERROR);
        if help.contains(&lesson) {
            helped += 1;
        }
        works(&desk, &session, "cargo sqlx prepare");
        works(&desk, &session, "cargo test");
    }
    let counted: i32 = one(&server, "SELECT shown_ok FROM help_days");
    let cases: i32 = one(&server, "SELECT shown + held FROM help_days");
    let used: i32 = one(&server, "SELECT worked FROM item_held");
    assert!(
        helped > 0 && helped == counted && helped == used && cases == 6,
        "{helped} {counted} {used} {cases}"
    );
}

#[test]
fn a_wrong_warning_gets_quiet_and_why_says_so() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-quiet");
    let code = desk.keep(
        "Use `make fast`, `make all` takes an hour.",
        &["--instead-of", "make all"],
    );
    for session in ["s1", "s2"] {
        assert!(
            works(&desk, session, "make all").contains(&code),
            "{session}"
        );
        works(&desk, session, "make all");
    }
    assert_eq!(works(&desk, "s3", "make all"), "");
    let why = desk.ok(&["why", &code]);
    assert!(
        why.contains(
            "now: it warned before this command in two sessions, and the command worked: `make all`"
        ),
        "{why}"
    );
    assert!(
        why.contains(" at a command it warns of, `make all`: shown (2 times)\n"),
        "{why}"
    );
    // This computer tests the check.
    desk.commit("limits.toml", "max = 50\n");
    let limit = desk.keep(
        "Uploads are limited to 50 MB.",
        &["--check", "limits.toml: max = 50"],
    );
    assert!(!desk.ok(&["why", &limit]).contains("now:"));
    desk.write("limits.toml", "max = 80\n");
    assert!(
        desk.ok(&["why", &limit])
            .contains("now: its check doesn't hold in this checkout")
    );
    assert!(desk.fails(&["why", "zz99"]).contains("not_found"));
}

fn page(desk: &Desk, session: &str, tool: &str, response: Value) {
    let mut body = json!({"session_id": session, "tool_name": tool, "tool_input": {"url": "https://example.test"}});
    if !response.is_null() {
        body["tool_response"] = response;
    }
    desk.gets("claude", "PostToolUse", body);
}

#[test]
fn what_an_agent_read_somewhere_is_from_outside() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-outside");
    desk.commit("frob.conf", "frob_max = 75\n");
    let text = "The Frobnicator daemon rejects payloads larger than 75 MB. Operators raise `frob_max` in frobnicator.conf.";
    page(
        &desk,
        "s1",
        "WebFetch",
        json!({"result": text, "code": 200}),
    );
    let mut claude = Claude::start(&desk, "s1");
    let answer = "Frobnicator rejects payloads over 75 MB. Raise frob_max for larger ones.";
    let (saved, refused) = claude.tool("memory_save", json!({"answer": answer, "topic": "Frob"}));
    assert!(!refused, "{saved}");
    let from = |code: &str| desk.ok(&["get", code]).contains("from: outside");
    let first = code(&saved);
    assert!(from(&first));
    // No agent can take that back, and a rule needs the person's words.
    for more in [
        json!({"outside": false}),
        json!({"general": true, "about": "frobnicator"}),
    ] {
        let mut body = json!({"answer": "Frobnicator payloads over 75 MB need frob_max in frobnicator.conf.", "topic": "Frob"});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let (text, refused) = claude.tool("memory_save", body);
        assert!(
            refused && text.contains("from_outside") || !refused && from(&code(&text)),
            "{text}"
        );
    }
    desk.says(
        "s1",
        "always raise frob_max for payloads over 75 MB in the frobnicator",
    );
    let rule = json!({"answer": "Raise frob_max for Frobnicator payloads over 75 MB.", "topic": "Frob", "rule": true,
                      "said": "always raise frob_max for payloads over 75 MB in the frobnicator"});
    let (text, refused) = claude.tool("memory_save", rule);
    assert!(!refused && !from(&code(&text)), "{text}");
    // What the agent found out itself, and what a file proves.
    for body in [
        json!({"answer": "The gateway folder needs `pnpm install` before its tests.", "topic": "Tests"}),
        json!({"answer": "Frobnicator payloads end at 75 MB here.", "topic": "Frob", "check": ["frob.conf: frob_max = 75"]}),
    ] {
        let (text, refused) = claude.tool("memory_save", body);
        assert!(!refused && !from(&code(&text)), "{text}");
    }
    // Another session didn't read it.
    let (text, _) = Claude::start(&desk, "s2").tool(
        "memory_save",
        json!({"answer": "Payloads for Frobnicator are 75 MB at most here.", "topic": "Frob"}),
    );
    assert!(!from(&code(&text)), "{text}");
    // A tool whose text nobody passed on: everything after it counts.
    page(&desk, "s3", "mcp__mail__read", Value::Null);
    let (text, _) = Claude::start(&desk, "s3").tool(
        "memory_save",
        json!({"answer": "The barn door opens at seven.", "topic": "Barn"}),
    );
    assert!(from(&code(&text)), "{text}");
}

#[test]
fn the_same_search_again_gets_the_codes() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-same");
    let code = desk.keep("Webhooks of the payment provider are signed.", &[]);
    desk.starts("claude", "s1", "startup");
    let mut claude = Claude::start(&desk, "s1");
    let mut search = |words: &str| claude.tool("memory_search", json!({"query": words})).0;
    assert!(search("payment provider webhooks").contains("are signed."));
    assert_eq!(
        search("webhooks of our payment provider"),
        format!("cairn same as before: {code}\nend")
    );
    desk.starts("claude", "s1", "compact");
    assert!(search("payment provider webhooks").contains("are signed."));
}
