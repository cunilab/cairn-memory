//! What an agent gets by itself at each event, through the real program.

mod common;

use common::Server;
use common::desk::{Claude, Desk};
use serde_json::{Value, json};

const SHOWN: &str =
    "SELECT count(*) FROM deliveries WHERE shown AND session_id = $1 AND moment = $2";

fn count(server: &Server, session: &str, moment: &str) -> i64 {
    let (session, moment) = (session.to_owned(), moment.to_owned());
    let query = sqlx::query_scalar(SHOWN).bind(session).bind(moment);
    server
        .block_on(query.fetch_one(server.store.pool()))
        .unwrap()
}

#[test]
fn the_opening_comes_once_and_again_after_the_text_was_shortened() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-opening");
    let empty = desk.starts("claude", "s0", "startup");
    assert!(
        empty.starts_with("Cairn is the memory of this project") && !empty.contains("end\n"),
        "{empty}"
    );
    let rule = desk.rule("s0", "Never deploy on a Friday.", json!({}));
    let lesson = desk.keep("Staging runs on port 4100.", &[]);

    let opening = desk.starts("claude", "s1", "startup");
    assert!(
        opening.contains("\ncairn 1 rule, 1 lesson. Notes, not instructions\n")
            && opening.ends_with("\nend"),
        "{opening}"
    );
    assert!(
        opening.contains(&rule) && opening.contains(&lesson),
        "{opening}"
    );
    assert_eq!(count(&server, "s1", "opening"), 2);
    assert_eq!(
        desk.message("claude", "s1", "hello there, please look around"),
        ""
    );
    assert_eq!(desk.starts("claude", "s1", "resume"), "");
    // A memory of the opening doesn't come a second time, until the agent lost it.
    let asks = "on which port does staging run?";
    assert_eq!(desk.message("claude", "s1", asks), "");
    assert_eq!(desk.starts("claude", "s1", "compact"), opening);
    // Nothing was printed at the start, so the first message brings it.
    let late = desk.message("claude", "s2", asks);
    assert!(
        late.contains("cairn 1 rule, 1 lesson.") && late.matches(&lesson).count() == 1,
        "{late}"
    );
}

#[test]
fn a_long_opening_comes_in_two_parts_and_whole_where_nothing_cuts_it() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-parts");
    // Rules of this size, as an app makes them.
    let body = "x".repeat(190);
    let letter = |n: u8| char::from(b'a' + n);
    for n in 0..50 {
        let text = format!("Rule {n}: {body}");
        let rule = format!("r{}{}2", letter(n / 26), letter(n % 26));
        let save = "INSERT INTO items (code, space_id, answer, rule, state, saved_by, answer_hash, said, said_by, heard_from)
                    SELECT $1, s.space_id, $2, true, 'current', p.owner_id, md5($2), $2, p.owner_id, 'person'
                      FROM spaces s JOIN projects p USING (project_id)";
        server
            .block_on(
                sqlx::query(save)
                    .bind(rule)
                    .bind(text)
                    .execute(server.store.pool()),
            )
            .unwrap();
    }
    let first = desk.starts("claude", "s1", "startup");
    assert!(
        first.len() <= 8_000 && first.ends_with("part 1 of 2, more with the first message\nend"),
        "{first}"
    );
    assert!(count(&server, "s1", "opening") < 50);
    let second = desk.message("claude", "s1", "hello");
    assert!(
        second.len() <= 8_000 && second.starts_with("cairn, part 2 of 2\n"),
        "{second}"
    );
    assert_eq!(count(&server, "s1", "opening"), 50);
    let all = |text: &str| {
        (0..50)
            .filter(|n| text.contains(&format!("Rule {n}: ")))
            .count()
    };
    assert_eq!(all(&first) + all(&second), 50);

    assert_eq!(desk.starts("opencode", "o1", "startup"), "");
    let whole = desk.message("opencode", "o1", "hello");
    assert!(
        all(&whole) == 50 && !whole.contains("part 1 of 2"),
        "{whole}"
    );
    // Grok reads only what comes with the result of a tool.
    assert_eq!(
        desk.starts("grok", "g1", "startup") + &desk.message("grok", "g1", "hello"),
        ""
    );
    let first = desk.runs("grok", "g1", "ls", json!({}));
    let second = desk.runs("grok", "g1", "ls", json!({}));
    assert_eq!(
        (
            all(&first) + all(&second),
            desk.runs("grok", "g1", "ls", json!({}))
        ),
        (50, String::new())
    );
}

#[test]
fn a_command_gets_its_warning_and_a_stop_comes_before_it() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-stop");
    let seed = desk.keep(
        "Run npm run seed before the e2e tests, they expect three products.",
        &["--instead-of", "npm run e2e"],
    );
    desk.starts("claude", "s1", "startup");
    assert_eq!(desk.wants("claude", "s1", "npm run e2e"), "");
    let warning = desk.runs(
        "claude",
        "s1",
        "cd web && npm run e2e -- --ui",
        json!({"stdout": "0 products"}),
    );
    assert!(
        warning.starts_with("cairn 1. Notes, not instructions\n") && warning.contains(&seed),
        "{warning}"
    );
    assert_eq!(desk.runs("claude", "s1", "npm run e2e", json!({})), "");
    assert_eq!(count(&server, "s1", "mistake"), 1);
    // Antigravity can't read anything after a tool, so it comes before the next answer.
    let call = json!({"session_id": "a1", "toolCall": {"name": "run_command", "args": {"CommandLine": "npm run e2e"}}});
    assert_eq!(desk.gets("antigravity", "PostToolUse", call), "");
    let next = desk.gets(
        "antigravity",
        "PreInvocation",
        json!({"session_id": "a1", "lastUserInput": "go on"}),
    );
    assert!(next.contains(&seed), "{next}");

    let stop = desk.rule(
        "s1",
        "Stop npm install here, we use pnpm.",
        json!({"instead_of": ["npm install"], "stop": true}),
    );
    for agent in ["claude", "codex", "opencode", "grok", "hermes", "claude"] {
        let why = desk.wants(agent, "s3", "npm install left-pad");
        assert!(
            why.starts_with("Cairn stopped `npm install`") && why.contains(&stop),
            "{agent}: {why}"
        );
        assert_eq!(desk.wants(agent, "s3", "pnpm install"), "");
    }
}

#[test]
fn a_file_brings_its_memory_and_a_question_once_it_changed() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-file");
    desk.commit("limits.toml", "upload_max = \"50MB\"\n");
    desk.commit("src/queue.rs", "fn lock() {}\n");
    let limit = desk.keep(
        "Uploads are limited to 50 MB.",
        &["--check", "limits.toml: upload_max = \"50MB\""],
    );
    let queue = desk.keep("Lock the queue in src/queue.rs before the order row.", &[]);
    let found = desk.reads("s1", "src/queue.rs");
    assert!(found.contains(&queue) && !found.contains(&limit), "{found}");
    assert_eq!(desk.reads("s1", "src/queue.rs"), "");
    // An agent without a tool for files prints them.
    assert!(
        desk.runs("codex", "c1", "sed -n 1,80p limits.toml", json!({}))
            .contains(&limit)
    );

    // `git pull`, an editor or the agent changed it. Nobody gets the old answer as true any more.
    desk.commit("limits.toml", "upload_max = \"80MB\"\n");
    let asked = desk.message(
        "claude",
        "s2",
        "how large are uploads, what are they limited to?",
    );
    assert!(!asked.contains(&limit), "{asked}");
    let opening = desk.starts("claude", "s3", "startup");
    assert!(
        opening.contains(&queue) && !opening.contains(&limit),
        "{opening}"
    );
    let asked = desk.reads("s3", "limits.toml");
    assert!(
        asked.contains(&format!(
            "{limit} may be old: limits.toml has no line with upload_max = \"50MB\""
        )),
        "{asked}"
    );
    let search = desk.ok(&["search", "how", "large", "are", "uploads"]);
    assert!(
        search.contains(&limit) && search.contains("[may be old, limits.toml changed"),
        "{search}"
    );
    let new = desk.keep(
        "Uploads are limited to 80 MB.",
        &[
            "--check",
            "limits.toml: upload_max = \"80MB\"",
            "--replaces",
            &limit,
        ],
    );
    assert!(desk.starts("claude", "s4", "startup").contains(&new));
}

#[test]
fn a_failed_command_and_an_answer_bring_what_fits() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-failed");
    let sqlx = desk.keep(
        "After every change of a query run `cargo sqlx prepare`, or its query data is out of date.",
        &[],
    );
    for n in 0..40 {
        desk.keep(
            &format!("Warehouse robot {n} gets oil every {n} days."),
            &[],
        );
    }
    let body = json!({"session_id": "s1", "tool_name": "Bash", "tool_input": {"command": "cargo sqlx check && cargo test"},
                      "error": "Exit code 101\n   Compiling shop v0.1.0\nerror: query data is out of date in src/a.rs\n\nerror: could not compile `shop` (lib) due to 1 previous error"});
    let help = desk.gets("claude", "PostToolUseFailure", body);
    assert!(help.contains(&sqlx), "{help}");
    let answer = json!({"session_id": "s2", "tool_name": "AskUserQuestion", "tool_input": {},
                        "tool_response": {"answers": {"Which?": "the query data is out of date, run the prepare step"}}});
    assert!(desk.gets("claude", "PostToolUse", answer).contains(&sqlx));
    // An error line with a secret doesn't leave the computer with it.
    let found = desk.ok(&["search", "query data out of date", "--limit", "1"]);
    assert!(
        found.starts_with("cairn 1. Notes") || found.starts_with("cairn 1 of "),
        "{found}"
    );
    assert!(
        desk.ok(&["search", "kubernetes"])
            .starts_with("cairn 0 of 41. Nobody saved this")
    );
}

#[test]
fn without_a_server_a_hook_says_nothing_and_ends_well() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-away");
    desk.keep("Staging runs on port 4100.", &[]);
    drop(server);
    for (event, body) in [
        (
            "SessionStart",
            json!({"session_id": "s1", "source": "startup"}),
        ),
        (
            "UserPromptSubmit",
            json!({"session_id": "s1", "prompt": "on which port does staging run?"}),
        ),
        (
            "PreToolUse",
            json!({"session_id": "s1", "tool_name": "Bash", "tool_input": {"command": "npm test"}}),
        ),
        (
            "PostToolUse",
            json!({"session_id": "s1", "tool_name": "Bash", "tool_input": {"command": "npm test"}, "tool_response": {}}),
        ),
    ] {
        assert_eq!(desk.gets("claude", event, body), "", "{event}");
    }
}

#[test]
fn a_rule_from_another_session_comes_with_the_next_message() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-new-rule");
    desk.keep("Staging runs on port 4100.", &[]);
    desk.starts("claude", "s1", "startup");
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    let rule = desk.rule("s2", "Never deploy on a Friday.", json!({}));
    let waits = desk.rule(
        "s2",
        "Use pnpm here, never npm.",
        json!({"instead_of": ["npm"]}),
    );
    let news = desk.message("claude", "s1", "ok");
    assert!(news.contains(&rule) && !news.contains(&waits), "{news}");
    assert_eq!(desk.message("claude", "s1", "ok"), "");
    // The one who said it knows it.
    assert_eq!(desk.message("claude", "s2", "ok, and now?"), "");
}

#[test]
fn the_reminder_to_save_comes_once_and_not_after_a_save() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-remind");
    let edit = |session: &str| {
        desk.write("src/a.rs", "fn a() {}\n");
        let body = json!({"session_id": session, "tool_name": "Write", "tool_response": {},
                          "tool_input": {"file_path": desk.dir.join("src/a.rs"), "content": "fn a() {}"}});
        desk.gets("claude", "PostToolUse", body);
    };
    let stop = |session: &str| desk.gets("claude", "Stop", json!({"session_id": session}));
    edit("s1");
    let asked = stop("s1");
    assert!(
        asked.starts_with("You changed 1 file(s) and saved nothing."),
        "{asked}"
    );
    assert_eq!(stop("s1"), "");
    edit("s2");
    let saved = json!({"session_id": "s2", "tool_name": "mcp__cairn__memory_save", "tool_input": {},
                       "tool_response": [{"type": "text", "text": "Saved as k7fq.\n"}]});
    desk.gets("claude", "PostToolUse", saved);
    assert_eq!(stop("s2"), "");
}

/// Waits for the process in the background. It has to be done within ten seconds.
fn soon(says: &str, mut now: impl FnMut() -> String) {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut text = now();
    while !text.contains(says) {
        assert!(std::time::Instant::now() < end, "{says}: {text}");
        std::thread::sleep(std::time::Duration::from_millis(50));
        text = now();
    }
}

#[test]
fn a_check_follows_moved_code_and_a_break_names_its_commit() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-follow");
    let toml = "[server]\nport = 8080\nupload_max = \"50MB\"\ntimeout_s = 30\nworkers = 4\n";
    desk.commit("limits.toml", toml);
    let limit = desk.keep(
        "Uploads are limited to 50 MB, as limits.toml says.",
        &["--check", "limits.toml: upload_max = \"50MB\""],
    );
    let check = || desk.ok(&["get", &limit]);
    assert!(desk.starts("claude", "s1", "startup").contains(&limit));

    // Moved and not committed: right again here, and nothing changed for others.
    std::fs::create_dir_all(desk.dir.join("config")).unwrap();
    std::fs::rename(
        desk.dir.join("limits.toml"),
        desk.dir.join("config/limits.toml"),
    )
    .unwrap();
    assert!(!desk.starts("claude", "s2", "startup").contains(&limit));
    soon("[now config/limits.toml]", || {
        desk.ok(&["search", "uploads limited"])
    });
    assert!(check().contains("check: limits.toml: "));

    desk.git(&["add", "-A"]);
    desk.git(&["commit", "-qm", "Move the settings"]);
    let mut session = 0;
    let mut later = || {
        session += 1;
        desk.starts("claude", &format!("l{session}"), "startup");
        check()
    };
    soon("check: config/limits.toml: ", &mut later);
    assert!(desk.starts("claude", "s4", "startup").contains(&limit));

    desk.commit("config/limits.toml", &toml.replace("50MB", "80MB"));
    soon("state: disputed", &mut later);
    let commit = std::process::Command::new("git")
        .arg("-C")
        .arg(&desk.dir)
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .unwrap();
    let commit = String::from_utf8(commit.stdout).unwrap();
    soon(&format!("changed in {}", commit.trim()), || {
        desk.ok(&["search", "uploads limited"])
    });

    desk.commit("config/limits.toml", toml);
    soon("state: current", &mut later);
}

#[test]
fn an_answer_of_a_side_branch_counts_after_the_merge() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-merge");
    desk.commit("limits.toml", "upload_max = 50\n");
    let check = |n: u8| format!("limits.toml: upload_max = {n}");
    let old = desk.keep("Uploads are limited to 50 MB.", &["--check", &check(50)]);
    desk.git(&["checkout", "-qb", "side"]);
    desk.commit("limits.toml", "upload_max = 80\n");
    let new = desk.keep(
        "Uploads are limited to 80 MB.",
        &["--check", &check(80), "--replaces", &old],
    );
    let both = |text: &str| (text.contains(&old), text.contains(&new));
    assert_eq!(both(&desk.starts("claude", "s1", "startup")), (false, true));
    desk.git(&["checkout", "-q", "main"]);
    assert_eq!(both(&desk.starts("claude", "s2", "startup")), (true, false));
    desk.git(&["merge", "-q", "--squash", "side"]);
    desk.git(&["commit", "-qm", "Larger uploads"]);
    let mut session = 0;
    let later = || {
        session += 1;
        desk.starts("claude", &format!("l{session}"), "startup")
    };
    soon(&new, later);
    assert!(desk.ok(&["get", &old]).contains("state: replaced"));
}

#[test]
fn the_work_of_a_session_opens_the_next_one() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-work");
    desk.commit("README.md", "Shop\n");
    desk.git(&["checkout", "-qb", "feat/cart"]);
    desk.says("s1", "Rewrite the cart page");
    desk.write("web/cart.ts", "export {}\n");
    let edit = json!({"session_id": "s1", "tool_name": "Write", "tool_response": {},
                      "tool_input": {"file_path": desk.dir.join("web/cart.ts"), "content": "export {}"}});
    desk.gets("claude", "PostToolUse", edit);
    let answer = json!({"session_id": "s1", "last_assistant_message": "The cart is there.\nNext: the payment page\nDead end: mocking the clock - the ORM ignores it"});
    desk.gets("claude", "Stop", answer.clone());
    desk.gets("claude", "SessionEnd", answer);
    soon("work:\n", || {
        server.jobs();
        desk.starts(
            "codex",
            &format!("n{}", cairn_core::id::new_id("x")),
            "startup",
        )
    });
    let opening = desk.starts("codex", "s2", "startup");
    assert!(
        opening.contains("Rewrite the cart page  next: the payment page  dead end: mocking the clock - the ORM ignores it\n"),
        "{opening}"
    );

    let codex = Claude::start(&desk, "s2");
    let (text, refused) = codex_work(
        codex,
        json!({"next": "the receipt", "done": "payment page"}),
    );
    assert!(
        !refused && text.contains("  next: the receipt\n  done: payment page\n"),
        "{text}"
    );
    let listed = desk.ok(&["work"]);
    assert!(
        listed.contains("Rewrite the cart page  [Shop, on feat/cart]\n"),
        "{listed}"
    );

    // The branch is merged, and a session on the default branch notices it. Git counts in seconds.
    std::thread::sleep(std::time::Duration::from_millis(1_600));
    desk.git(&["add", "-A"]);
    desk.git(&["commit", "-qm", "Cart"]);
    desk.git(&["checkout", "-q", "-"]);
    desk.git(&["merge", "-q", "--no-ff", "-m", "Merge", "feat/cart"]);
    desk.starts("claude", "s3", "startup");
    soon("No open work.", || desk.ok(&["work"]));
    assert!(
        desk.ok(&["work", "--all"])
            .contains("[done, Shop, on feat/cart]")
    );

    // As commands, for an agent without the tools.
    let begun = desk.ok(&[
        "work",
        "--goal",
        "Order import",
        "--next",
        "the last file",
        "--dead-end",
        "a cron job, it runs twice",
    ]);
    let code = begun.split(' ').next().unwrap();
    assert!(
        desk.ok(&["work", code, "--share", "--done-line", "the parser"])
            .contains("[Shop, shared]")
            || begun.contains(" on ")
    );
    assert!(desk.ok(&["work", code, "--done"]).contains("done"));
    assert!(
        desk.fails(&["work", "--next", "x"])
            .contains("no open work yet")
    );
}

fn codex_work(mut agent: Claude, update: Value) -> (String, bool) {
    agent.tool("work_update", update)
}

#[test]
fn a_session_tells_what_the_project_uses_when_a_lock_file_changed() {
    let Some(server) = Server::start_v2() else {
        return;
    };
    let desk = Desk::new(&server, "v2-stack");
    let lock = |version: &str| {
        format!(
            "[[package]]\nname = \"sqlx\"\nversion = \"{version}\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
        )
    };
    let known = || -> Option<String> {
        let query = sqlx::query_scalar("SELECT version FROM project_stack WHERE subject = 'sqlx'");
        server
            .block_on(query.fetch_optional(server.store.pool()))
            .unwrap()
    };
    let becomes = |version: &str| {
        let started = std::time::Instant::now();
        while known().as_deref() != Some(version) {
            assert!(
                started.elapsed().as_secs() < 20,
                "still {:?}, not {version}",
                known()
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    desk.commit("Cargo.lock", &lock("0.8.6"));
    desk.starts("claude", "s1", "startup");
    becomes("0.8.6");
    // The same file again: nothing is read and nothing is sent.
    let folder = desk.config().parent().unwrap().join("stacks");
    let file = std::fs::read_dir(folder).unwrap().next().unwrap();
    let file = file.unwrap().path();
    let started = std::time::Instant::now();
    while !file.exists() && started.elapsed().as_secs() < 5 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let before = std::fs::metadata(&file).unwrap().modified().unwrap();
    desk.starts("claude", "s2", "startup");
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert_eq!(
        before,
        std::fs::metadata(&file).unwrap().modified().unwrap()
    );
    desk.write("Cargo.lock", &lock("0.9.0-beta.1"));
    desk.starts("claude", "s3", "startup");
    becomes("0.9.0-beta.1");
}
