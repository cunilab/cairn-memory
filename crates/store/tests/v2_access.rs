//! Who reads what (`migrations/v2/0003_who_reads.sql`): `v2_access/reads.txt` names who asks, for
//! what, and all that may come back, on the made-up people of `v2_access/world.sql`.

use cairn_store::testing::TestDb;
use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{Connection, Row};
use std::str::FromStr;

/// The tables that `cairn_app` has any right to read. `near_items` is a view.
const READABLE: &str = "SELECT relname::text FROM pg_class c
     WHERE relnamespace = current_schema()::regnamespace AND relkind IN ('r', 'v')
       AND (has_table_privilege('cairn_app', oid, 'SELECT') OR has_any_column_privilege('cairn_app', oid, 'SELECT'))
     ORDER BY relname COLLATE \"C\"";

/// What the server says about a request, from the first column of `reads.txt`.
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

/// The second column of `reads.txt` as SQL.
fn query(what: &str, tables: &[String]) -> String {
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
    match what.split_once('.') {
        Some((table, column)) if !what.contains(' ') => format!(
            "SELECT string_agg(v, ' ' ORDER BY v COLLATE \"C\") FROM (SELECT DISTINCT {column}::text AS v FROM {table}) x"
        ),
        _ => what.to_owned(),
    }
}

/// The first value of the last row, `-` when there is none, or the error.
async fn answer(db: &mut PgConnection, sql: &str) -> String {
    match sqlx::raw_sql(sql).fetch_all(db).await {
        Ok(rows) => rows
            .last()
            .and_then(|row| row.get_unchecked::<Option<String>, _>(0))
            .unwrap_or_else(|| "-".into()),
        Err(sqlx::Error::Database(error)) => format!("refused: {}", error.message()),
        Err(error) => panic!("{sql}: {error}"),
    }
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
    let tables: Vec<String> = sqlx::query_scalar(READABLE)
        .fetch_all(db.store.pool())
        .await
        .unwrap();
    let mut wrong = Vec::new();
    let lines = include_str!("v2_access/reads.txt").lines();
    let checks: Vec<_> = lines
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    for line in &checks {
        let [who, what, expected] = line.splitn(3, " | ").collect::<Vec<_>>()[..] else {
            panic!("not three columns: {line}");
        };
        let mut tx = db.store.pool().begin().await.unwrap();
        let (role, said) = match who.trim() {
            "owner" => ("NONE", vec![]),
            "jobs" => ("cairn_jobs", vec![]),
            who => ("cairn_app", settings(who)),
        };
        sqlx::raw_sql(&format!("SET LOCAL ROLE {role}"))
            .execute(&mut *tx)
            .await
            .unwrap();
        for (name, value) in said {
            sqlx::query("SELECT set_config('cairn.' || $1, $2, true)")
                .bind(name)
                .bind(value)
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        let got = answer(&mut tx, &query(what, &tables)).await;
        let same = match expected.starts_with("refused") {
            true => got.starts_with(expected),
            false => got == expected,
        };
        if !same {
            wrong.push(format!("{line}\n    came back: {got}"));
        }
        tx.rollback().await.unwrap();
    }
    assert!(
        wrong.is_empty(),
        "{} of {} checks failed\n{}",
        wrong.len(),
        checks.len(),
        wrong.join("\n")
    );
    println!("{} checks", checks.len());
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
