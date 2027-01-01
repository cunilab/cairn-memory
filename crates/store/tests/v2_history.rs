//! The lock on history and the limits of the new tables (`migrations/v2/`). The statements
//! run as the owner of the tables, so nothing but the tables themselves refuses them.

use cairn_store::testing::TestDb;

/// Rows of these are never removed.
const KEPT: [&str; 19] = [
    "error_ends",
    "errors",
    "files",
    "item_alarms",
    "item_asks",
    "item_checks",
    "item_files",
    "item_from",
    "item_held",
    "item_log",
    "item_names",
    "item_origin",
    "item_rests",
    "item_source",
    "items",
    "pairs",
    "project_runs",
    "work_log",
    "works",
];

struct History(TestDb);

impl History {
    /// The tables of 0.2.0 with one person, one project and one memory in it, `aaaa`.
    async fn new() -> Option<Self> {
        let db = TestDb::new().await?;
        db.store.migrate_v2().await.expect("add the 0.2.0 tables");
        let history = Self(db);
        history
            .done(
                "INSERT INTO accounts (person_id, email, password_hash) VALUES ('ann', 'ann@example.test', 'x');
                 INSERT INTO projects (project_id, owner_id, repository, name) VALUES ('shop', 'ann', 'example/shop', 'shop');
                 INSERT INTO subjects (subject, shelf) VALUES ('sqlx', 'package')",
            )
            .await;
        history.done(&item("aaaa", "", "")).await;
        Some(history)
    }

    async fn run(&self, sql: &str) -> Result<(), sqlx::Error> {
        let done = sqlx::raw_sql(sql).execute(self.0.store.pool()).await;
        done.map(|_| ())
    }

    async fn done(&self, sql: &str) {
        self.run(sql)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    /// The statement fails, and the message holds `why`: the lock, or the name of a limit.
    async fn refused(&self, sql: &str, why: &str) {
        match self.run(sql).await {
            Ok(()) => panic!("not refused: {sql}"),
            Err(error) => assert!(error.to_string().contains(why), "{sql}: {error}"),
        }
    }

    async fn text(&self, sql: &str) -> String {
        let row = sqlx::query_scalar(sql).fetch_one(self.0.store.pool()).await;
        row.unwrap_or_else(|error| panic!("{sql}: {error}"))
    }
}

/// An `INSERT` of a current memory of the project, with more columns and their values.
fn item(code: &str, columns: &str, values: &str) -> String {
    format!(
        "INSERT INTO items (code, space_id, answer, state, saved_by, answer_hash{columns})
         VALUES ('{code}', 'in_shop', 'Answer {code}.', 'current', 'ann', '{code}'{values})"
    )
}

#[tokio::test]
async fn no_login_removes_what_was_known() {
    let Some(history) = History::new().await else {
        return;
    };
    let schema = history.0.store.schema();
    let kept = history
        .text(
            "SELECT string_agg(c.relname, ' ' ORDER BY c.relname COLLATE \"C\") FROM pg_trigger t
               JOIN pg_class c ON c.oid = t.tgrelid
              WHERE c.relnamespace = current_schema()::regnamespace AND t.tgname = 'keep_rows'",
        )
        .await;
    assert_eq!(kept, KEPT.join(" "));
    // The owner, and then a login that was given every right there is on them.
    let login = format!("{schema}_login");
    history
        .done(&format!(
            "CREATE ROLE {login}; GRANT USAGE ON SCHEMA {schema} TO {login};
             GRANT ALL ON ALL TABLES IN SCHEMA {schema} TO {login}"
        ))
        .await;
    for role in ["", &format!("SET LOCAL ROLE {login}; ")] {
        for table in KEPT {
            history
                .refused(&format!("{role}DELETE FROM {table}"), "history: DELETE on")
                .await;
            history
                .refused(
                    &format!("{role}TRUNCATE {table} CASCADE"),
                    "history: TRUNCATE on",
                )
                .await;
        }
    }
    history
        .done(&format!("DROP OWNED BY {login}; DROP ROLE {login}"))
        .await;
    // Emptying a table that a memory points to would empty the memories with it.
    for table in ["accounts", "projects", "memories", "spaces"] {
        history
            .refused(&format!("TRUNCATE {table} CASCADE"), "history: TRUNCATE on")
            .await;
    }
    assert_eq!(
        history
            .text("SELECT string_agg(code, ' ') FROM items")
            .await,
        "aaaa"
    );
    history.0.finish().await;
}

#[tokio::test]
async fn a_code_always_means_the_same_words() {
    let Some(history) = History::new().await else {
        return;
    };
    for change in [
        "code = 'bbbb'",
        "old_id = 'mem_1'",
        "answer = 'x'",
        "topic = 'x'",
        "more = 'x'",
        "instead_of = '{x}'",
        "proof = '{x}'",
        "said = 'x'",
        "said_by = 'ann'",
        "rule = true",
        "stop = true",
        "rule_from = 'aaaa'",
        "saved_by = 'bob'",
        "born_in = 'shop'",
        "created_at = now() - interval '1 day'",
        "only_project = 'shop'",
        "other_speaker = 'h1'",
        "about = 'sqlx'",
        "about_version = '0.8'",
        "general = true",
        "until = '2030-01-01'",
        // Only the functions that blank a secret may, and a setting alone is none of them.
        "answer = 'x' WHERE set_config('cairn.blank', 'x', true) = 'x'",
    ] {
        history
            .refused(
                &format!("UPDATE items SET {change}"),
                "history: UPDATE on items",
            )
            .await;
    }
    // Its state is no part of the words.
    history
        .done("UPDATE items SET state = 'retired', state_reason = 'forgotten', counts_to = now()")
        .await;
    history.done("UPDATE items SET state = 'current', state_reason = NULL, counts_to = NULL, answer = answer").await;

    // What is only ever added. The lock answers before a row is looked for.
    for table in [
        "item_alarms",
        "item_asks",
        "item_from",
        "item_log",
        "item_names",
        "item_origin",
        "item_source",
        "work_log",
    ] {
        history
            .refused(
                &format!("UPDATE {table} SET code = 'bbbb'"),
                &format!("history: UPDATE on {table}"),
            )
            .await;
    }
    history
        .refused("UPDATE errors SET line = 'x'", "history: UPDATE on errors")
        .await;
    history.0.finish().await;
}

#[tokio::test]
async fn work_files_and_errors_keep_how_they_were() {
    let Some(history) = History::new().await else {
        return;
    };
    // Work: each state before a change stays, also for a connection that never heard of the schema.
    history
        .done(
            "INSERT INTO works (code, person_id, project_id, checkout, goal, next)
             VALUES ('wwww', 'ann', 'shop', 'main', 'Ship uploads', 'write the test')",
        )
        .await;
    history
        .done("UPDATE works SET next = 'open the pull request'")
        .await;
    history.done("UPDATE works SET next = next").await;
    let schema = history.0.store.schema();
    history
        .done(&format!(
            "SET LOCAL search_path = pg_catalog; UPDATE {schema}.works SET next = 'release'"
        ))
        .await;
    let before = history
        .text("SELECT string_agg(was->>'next', ' > ' ORDER BY log_id) FROM work_log")
        .await;
    assert_eq!(before, "write the test > open the pull request");

    // A file: the bytes may arrive and be blanked. They never become other bytes, or come back.
    let (hash, other) = ("a".repeat(64), "b".repeat(64));
    history
        .done(&format!(
            "INSERT INTO files (hash, size, kind) VALUES ('{hash}', 9, 'text/plain'), ('{other}', 9, 'text/plain');
             INSERT INTO item_files (code, n, hash, name) VALUES ('aaaa', 1, '{hash}', 'limits.txt')"
        ))
        .await;
    for change in [&format!("hash = '{other}'"), "name = 'x'", "n = 2"] {
        history
            .refused(
                &format!("UPDATE item_files SET {change}"),
                "history: UPDATE on item_files",
            )
            .await;
    }
    history
        .done("UPDATE item_files SET proven_at = now()")
        .await;
    history
        .done("UPDATE item_files SET blanked_at = now()")
        .await;
    history
        .refused(
            "UPDATE item_files SET blanked_at = NULL",
            "history: UPDATE on item_files",
        )
        .await;

    // An error: how it ended is written once.
    let error = "c".repeat(16);
    history
        .done(&format!(
            "INSERT INTO errors (project_id, error, command, line) VALUES ('shop', '{error}', 'make', 'no rule');
             INSERT INTO error_ends (project_id, error, session_id, person_id) VALUES ('shop', '{error}', 's1', 'ann')"
        ))
        .await;
    history
        .done("UPDATE error_ends SET how = 'changed', files = '{Makefile}', steps = 2")
        .await;
    history
        .refused(
            "UPDATE error_ends SET how = 'again', files = '{}'",
            "history: UPDATE on error_ends",
        )
        .await;
    history.0.finish().await;
}

#[tokio::test]
async fn the_tables_refuse_what_no_memory_may_be() {
    let Some(history) = History::new().await else {
        return;
    };
    for (columns, values, limit) in [
        (", rule", ", true", "rule_needs_a_person"),
        (", for_role", ", 'worker'", "only_rules_have_a_role"),
        (
            ", rule, said_by, heard_from",
            ", true, 'ann', 'outside'",
            "outside_has_no_power",
        ),
        (", other_speaker", ", 'h1'", "others_are_outside"),
        (", general", ", true", "general_is_a_lesson"),
        (
            ", general, about, proof",
            ", true, 'sqlx', '{src/shop.rs}'",
            "general_is_bare",
        ),
        (
            ", rule, stop, said_by",
            ", true, true, 'ann'",
            "items_check1",
        ),
        (", topic", ", repeat('x', 41)", "items_topic_check"),
    ] {
        history.refused(&item("bbbb", columns, values), limit).await;
    }
    history
        .refused(&item("a1b1", "", ""), "items_code_check")
        .await;
    let twice = item("bbbb", "", "").replace("'bbbb')", "'aaaa')");
    history.refused(&twice, "items_same_words").await;
    history
        .done(&item("bbbb", ", general, about", ", true, 'sqlx'"))
        .await;

    let hash = "a".repeat(64);
    history
        .done(&format!(
            "INSERT INTO files (hash, size, kind) VALUES ('{hash}', 9, 'text/plain')"
        ))
        .await;
    let file = |n: usize, name: &str, path: &str| {
        format!(
            "INSERT INTO item_files (code, n, hash, name, repo_path) VALUES ('aaaa', {n}, '{hash}', '{name}', {path})"
        )
    };
    for name in ["a/b.pdf", "a\\b.pdf", "a\nb", ""] {
        history
            .refused(&file(1, name, "NULL"), "item_files_name_check")
            .await;
    }
    for path in ["'../x'", "'a/../../x'", "'/x'", "'C:\\x'"] {
        history
            .refused(&file(1, "x", path), "item_files_repo_path_check")
            .await;
        let check = format!("INSERT INTO item_checks (code, n, path) VALUES ('aaaa', 1, {path})");
        history.refused(&check, "item_checks_path_check").await;
    }
    for (n, name) in ["Laporan akhir (2).pdf", "設計図.png"].iter().enumerate() {
        history.done(&file(n + 1, name, "'docs/x'")).await;
    }

    // Two memories make one pair, in whichever order, and only with a reason.
    let pair = |id: &str, older: &str, newer: &str, signs: &str| {
        format!(
            "INSERT INTO pairs (pair_id, older, newer, signs) VALUES ('{id}', '{older}', '{newer}', '{signs}')"
        )
    };
    history
        .refused(&pair("p1", "aaaa", "bbbb", "{}"), "pairs_signs_check")
        .await;
    history
        .done(&pair("p1", "aaaa", "bbbb", "{same command}"))
        .await;
    history
        .refused(&pair("p2", "bbbb", "aaaa", "{same line}"), "pairs_once")
        .await;
    history.0.finish().await;
}
