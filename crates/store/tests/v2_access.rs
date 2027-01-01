//! Who reads what, who may change what, and the few functions with more power (`migrations/v2/0003` to `0005`).
//! Each line of `v2_access/*.txt` names who asks, for what, and what comes back, on the made-up people of
//! `v2_access/world.sql`.

use cairn_store::testing::TestDb;
use futures_util::StreamExt;
use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{Connection, Either, Executor, Row};
use std::str::FromStr;

/// The tables that `cairn_app` has any right to read. `near_items` is a view.
const READABLE: &str = "SELECT relname::text FROM pg_class c
     WHERE relnamespace = current_schema()::regnamespace AND relkind IN ('r', 'v')
       AND (has_table_privilege('cairn_app', oid, 'SELECT') OR has_any_column_privilege('cairn_app', oid, 'SELECT'))
     ORDER BY relname COLLATE \"C\"";

/// Everything the server may say about a request.
const CONTEXT: [&str; 9] = [
    "account", "person", "audience", "chat", "app", "origin", "session", "device", "blank",
];

/// What the server says about a request, from the first column.
fn settings(who: &str) -> Vec<(&str, &str)> {
    let mut words = who.split_whitespace();
    let account = words.next().unwrap();
    let (account, person) = account.split_once('/').unwrap_or((account, account));
    let mut said = vec![("account", account), ("person", person)];
    said.extend(words.map(|word| match word.split_once('=') {
        Some(pair) => pair,
        None if word == "app" => ("app", "yes"),
        None => ("audience", word),
    }));
    said.retain(|(_, value)| *value != "-");
    said
}

/// The second column as SQL.
fn query(who: &str, what: &str, tables: &[String]) -> String {
    if what == "tables" {
        let rows: Vec<_> = tables
            .iter()
            .map(|t| format!("SELECT '{t}' WHERE EXISTS (SELECT FROM {t})"))
            .collect();
        return format!(
            "SELECT string_agg(t, ' ' ORDER BY t COLLATE \"C\") FROM ({}) x (t)",
            rows.join(" UNION ALL ")
        );
    }
    if let Some(memory) = what.strip_prefix("save ") {
        return save(memory, who.split([' ', '/']).next().unwrap());
    }
    match what.split_once('.') {
        Some((table, column)) if !what.contains(' ') => format!(
            "SELECT string_agg(v, ' ' ORDER BY v COLLATE \"C\") FROM (SELECT DISTINCT {column}::text AS v FROM {table}) x"
        ),
        _ => what.to_owned(),
    }
}

/// `CODE SPACE, column=value, …` as an insert of a memory that the account saved.
fn save(memory: &str, account: &str) -> String {
    let mut parts = memory.split(", ");
    let (code, space) = parts.next().unwrap().split_once(' ').unwrap();
    let mut columns = vec![
        ("code", format!("'{code}'")),
        ("space_id", format!("'{space}'")),
        ("answer", format!("'Answer {code}'")),
        ("state", "'current'".into()),
        ("saved_by", format!("'{account}'")),
        ("answer_hash", format!("'{code}'")),
    ];
    for part in parts {
        let (column, value) = part.split_once('=').unwrap();
        match columns.iter_mut().find(|(name, _)| *name == column) {
            Some(known) => known.1 = value.into(),
            None => columns.push((column, value.into())),
        }
    }
    let (names, values): (Vec<_>, Vec<_>) = columns.into_iter().unzip();
    format!(
        "INSERT INTO items ({}) VALUES ({})",
        names.join(", "),
        values.join(", ")
    )
}

/// The first value of the last row, else how many rows it changed, `-` when there is neither, or the error.
async fn answer(db: &mut PgConnection, sql: &str) -> String {
    let mut answer = None;
    let mut parts = db.fetch_many(sqlx::raw_sql(sql));
    while let Some(part) = parts.next().await {
        answer = match part {
            Ok(Either::Right(row)) => Some(row.get_unchecked::<Option<String>, _>(0)),
            // A statement that answers with rows ends with their number too.
            Ok(Either::Left(_)) if answer.is_some() => continue,
            Ok(Either::Left(done)) => match done.rows_affected() {
                0 => None,
                changed => Some(Some(format!("{changed} changed"))),
            },
            Err(sqlx::Error::Database(error)) => return format!("refused: {}", error.message()),
            Err(error) => panic!("{sql}: {error}"),
        };
    }
    match answer.flatten().as_deref() {
        None => "-",
        Some("t") => "true",
        Some("f") => "false",
        Some(value) => value,
    }
    .to_owned()
}

/// Runs the lines of a file up to each empty line in one transaction, so that a line sees what the lines
/// above it changed.
async fn run(db: &TestDb, name: &str, file: &str, keep: bool) {
    let tables: Vec<String> = sqlx::query_scalar(READABLE)
        .fetch_all(db.store.pool())
        .await
        .unwrap();
    let (mut wrong, mut checks) = (Vec::new(), 0);
    let mut tx = db.store.pool().begin().await.unwrap();
    for line in file.lines().filter(|line| !line.starts_with('#')) {
        if line.is_empty() {
            tx.rollback().await.unwrap();
            tx = db.store.pool().begin().await.unwrap();
            continue;
        }
        let [who, what, expected] = line.splitn(3, " | ").collect::<Vec<_>>()[..] else {
            panic!("not three columns: {line}");
        };
        let (who, what, expected) = (who.trim(), what.trim(), expected.trim());
        let (role, said) = match who {
            "owner" => ("NONE", vec![]),
            "jobs" => ("cairn_jobs", vec![]),
            who => ("cairn_app", settings(who)),
        };
        let mut before = String::from("SAVEPOINT line; ");
        for name in CONTEXT {
            let value = said.iter().rev().find(|(said, _)| *said == name);
            let value = value.map_or("", |(_, value)| value);
            before += &format!("SELECT set_config('cairn.{name}', '{value}', true); ");
        }
        before += &format!("SET LOCAL ROLE {role}");
        sqlx::raw_sql(&before).execute(&mut *tx).await.unwrap();
        let got = answer(&mut tx, &query(who, what, &tables)).await;
        let after = match keep && !got.starts_with("refused: ") {
            true => "RESET ROLE; RELEASE line",
            false => "ROLLBACK TO line",
        };
        sqlx::raw_sql(after).execute(&mut *tx).await.unwrap();
        let same = match expected.starts_with("refused") {
            true => got.starts_with(expected),
            false => got == expected,
        };
        if !same {
            wrong.push(format!("{line}\n    came back: {got}"));
        }
        checks += 1;
    }
    tx.rollback().await.unwrap();
    assert!(
        wrong.is_empty(),
        "{name}: {} of {checks} checks failed\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    println!("{name}: {checks} checks");
}

/// The tables of 0.2.0 with the made-up people in them.
async fn world() -> Option<TestDb> {
    let db = TestDb::new().await?;
    db.store.migrate_v2().await.expect("add the 0.2.0 tables");
    sqlx::raw_sql(include_str!("v2_access/world.sql"))
        .execute(db.store.pool())
        .await
        .expect("fill in the made-up people");
    Some(db)
}

#[tokio::test]
async fn each_person_reads_what_is_theirs_and_nothing_else() {
    let Some(db) = world().await else {
        return;
    };
    run(&db, "reads", include_str!("v2_access/reads.txt"), false).await;
    db.finish().await;
}

#[tokio::test]
async fn a_request_changes_only_what_its_person_may_change() {
    let Some(db) = world().await else {
        return;
    };
    run(&db, "writes", include_str!("v2_access/writes.txt"), true).await;
    db.finish().await;
}

#[tokio::test]
async fn secrets_files_and_the_library_go_through_a_few_functions() {
    let Some(db) = world().await else {
        return;
    };
    run(&db, "powers", include_str!("v2_access/powers.txt"), true).await;
    db.finish().await;
}

/// A real sign-in with a password, as the server will do it. What one request says is gone with it.
#[tokio::test]
async fn a_signed_in_login_keeps_nothing_and_gains_nothing() {
    let Some(db) = world().await else {
        return;
    };
    let schema = db.store.schema();
    // Its own login, so that nobody's `cairn_app` gets another password.
    let login = format!("{schema}_login");
    sqlx::raw_sql(&format!(
        "CREATE ROLE {login} LOGIN PASSWORD 'made-up' IN ROLE cairn_app"
    ))
    .execute(db.store.pool())
    .await
    .unwrap();
    let options = PgConnectOptions::from_str(db.url()).unwrap();
    let options = options
        .username(&login)
        .password("made-up")
        .options([("search_path", format!("{schema},public"))]);
    let mut session = PgConnection::connect_with(&options).await.unwrap();

    let all = "SELECT string_agg(code, ' ' ORDER BY code) FROM items";
    let bob = "SET LOCAL cairn.account = 'bob'; SET LOCAL cairn.person = 'bob'; SET LOCAL cairn.audience = 'alone'";
    let mut request = session.begin().await.unwrap();
    assert_eq!(
        answer(&mut request, &format!("{bob}; {all}")).await,
        "copy farm from libf libr mbob shop team"
    );
    request.commit().await.unwrap();
    assert_eq!(answer(&mut session, all).await, "-", "the next request");

    let owner = answer(
        &mut session,
        "SELECT tableowner::text FROM pg_tables WHERE tablename = 'items' AND schemaname = current_schema()",
    )
    .await;
    for sql in [
        &format!("SET ROLE {owner}"),
        &format!("SET SESSION AUTHORIZATION {owner}"),
        &format!("ALTER ROLE {login} BYPASSRLS"),
        "ALTER TABLE items DISABLE ROW LEVEL SECURITY",
        "DROP POLICY readable ON items",
        "CREATE POLICY everything ON items FOR SELECT USING (true)",
        "CREATE TABLE mine (a int)",
        "SELECT password_hash FROM accounts",
    ] {
        let got = answer(&mut session, sql).await;
        assert!(got.starts_with("refused"), "{sql}: {got}");
    }
    session.close().await.unwrap();
    sqlx::raw_sql(&format!("DROP ROLE {login}"))
        .execute(db.store.pool())
        .await
        .unwrap();
    db.finish().await;
}
