//! Backups with the real programs of PostgreSQL 17. `CAIRN_PG_TOOLS` names their folder when they aren't in the
//! path (`scripts/pg_tools.sh`).

use cairn_store::backup::{Backups, Kind};
use cairn_store::testing::TestDb;
use cairn_store::v2::Link;
use std::path::PathBuf;

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("cairn-backup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        Self(folder)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn number(db: &TestDb, sql: &str) -> i64 {
    sqlx::query_scalar(sql)
        .fetch_one(db.store.pool())
        .await
        .unwrap()
}

async fn run(db: &TestDb, sql: &str) {
    sqlx::raw_sql(sql).execute(db.store.pool()).await.unwrap();
}

/// One test, because all backups of a server share one second database.
#[tokio::test]
async fn a_backup_counts_after_it_came_back() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    db.store.migrate_v2().await.unwrap();
    let ann = db.person("ann").await;
    run(
        &db,
        &format!(
            "INSERT INTO items (code, space_id, answer, state, saved_by, answer_hash)
             SELECT 'a' || translate(lpad(n::text, 3, '0'), '0189', 'wxyz'), 'me_{ann}', 'Fact ' || n, 'current', '{ann}', 'h' || n FROM generate_series(1, 200) n"
        ),
    )
    .await;
    let folder = Folder::new();
    let (here, second) = (folder.0.join("backups"), folder.0.join("second"));
    let backups = Backups::new(&db.store, db.url(), here.clone(), Some(second.clone()));
    let last = backups.make(Kind::Now).await.unwrap();
    assert_eq!((last.memories, last.accounts), (200, 1));
    assert_eq!(last.second.as_deref(), Some("ok"));
    assert_eq!(backups.last().await, Some(last.clone()));
    let name = last.name.unwrap();
    let file = here.join(&name);
    assert_eq!(
        std::fs::read(&file).unwrap(),
        std::fs::read(second.join(&name)).unwrap()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let rights = |path: &PathBuf| path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!((rights(&file), rights(&here)), (0o600, 0o700));
    }

    // Nobody can write into its folder any more: the next one fails, says so, and the good one stays.
    let blocked = Backups::new(&db.store, db.url(), file.join("x"), None);
    assert!(blocked.make(Kind::Night).await.is_err());
    let after = backups.last().await.unwrap();
    assert_eq!((after.tries, after.name.as_deref()), (1, Some(&name[..])));
    assert!(after.problem.is_some());
    // The fourth in a row is the last for this night, and the page Fixes says so. Then one that works.
    for failed in 2..=4 {
        assert_eq!(blocked.attempt(Kind::Night).await.1, failed);
    }
    assert_eq!(backups.attempt(Kind::Night).await.1, 0);
    assert_eq!(backups.attempt(Kind::Night).await.1, 0);
    let told = db.store.repairs().await.unwrap();
    let told: Vec<_> = told.iter().map(|it| (it.worked, &it.did[..])).collect();
    assert_eq!(
        told[0],
        (
            true,
            "The last backup failed. Made again, and it came back whole"
        )
    );
    assert!(
        told.len() == 2 && !told[1].0 && told[1].1.starts_with("The backup failed 4 times: "),
        "{told:?}"
    );

    // A damaged file never takes the place of the live tables.
    let bytes = std::fs::read(&file).unwrap();
    let torn = here.join("torn.dump");
    std::fs::write(&torn, &bytes[..bytes.len() / 2]).unwrap();
    run(&db, "UPDATE items SET state = 'retired', state_reason = 'forgotten', counts_to = now() WHERE code = 'awwz'").await;
    assert!(backups.load(&torn).await.is_err());
    assert_eq!(
        number(&db, "SELECT count(*) FROM items WHERE state = 'retired'").await,
        1
    );
    // The whole one does, with its rules for who reads what. What was there is kept under another name.
    let loaded = backups.load(&file).await.unwrap();
    assert_eq!((loaded.memories, loaded.accounts), (200, 1));
    let kept = loaded.before;
    assert_eq!(
        number(&db, "SELECT count(*) FROM items WHERE state = 'current'").await,
        200
    );
    assert_eq!(
        number(
            &db,
            &format!("SELECT count(*) FROM {kept}.items WHERE state = 'retired'")
        )
        .await,
        1
    );
    let policies = "SELECT count(*) FROM pg_policies WHERE schemaname = ";
    let now = number(&db, &format!("{policies} current_schema()")).await;
    assert!(now > 40);
    assert_eq!(now, number(&db, &format!("{policies} '{kept}'")).await);
    run(&db, &format!("DROP SCHEMA {kept} CASCADE")).await;
    db.finish().await;
}

#[tokio::test]
async fn only_the_link_starts_a_server() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    db.store.migrate_v2().await.unwrap();
    let store = &db.store;
    let (email, password) = (Some("sam@example.test"), "a long enough password");
    assert!(store.start_link(Link::NewPassword).await.unwrap().is_none());
    let old = store.start_link(Link::FirstAccount).await.unwrap().unwrap();
    let link = store.start_link(Link::FirstAccount).await.unwrap().unwrap();
    // The older one ended with the newer one. A guess and a short password open nothing.
    assert!(store.start(&old, email, password).await.is_err());
    assert!(store.start("start-guess", email, password).await.is_err());
    assert!(store.start(&link, email, "short").await.is_err());
    assert!(!store.start_state(&link).await.unwrap().used);
    let told = serde_json::json!({"connected": ["claude"], "works": true});
    assert!(store.start_told(&link, &told).await.is_err());

    let first = store.start(&link, email, password).await.unwrap();
    assert!(first.account.is_admin);
    // Once.
    assert!(
        store
            .start(&link, Some("eve@example.test"), password)
            .await
            .is_err()
    );
    store.start_told(&link, &told).await.unwrap();
    assert_eq!(store.start_state(&link).await.unwrap().told, Some(told));
    assert!(
        store
            .start_link(Link::FirstAccount)
            .await
            .unwrap()
            .is_none()
    );
    assert!(store.start_from_backup(&link).await.is_err());

    // A forgotten password: every browser signs in again.
    let link = store.start_link(Link::NewPassword).await.unwrap().unwrap();
    let again = store
        .start(&link, None, "another long password")
        .await
        .unwrap();
    assert_eq!(again.account.person_id, first.account.person_id);
    assert!(store.session_account(&first.token).await.is_err());
    assert!(store.login("sam@example.test", password).await.is_err());
    store
        .login("sam@example.test", "another long password")
        .await
        .unwrap();
    let key = store.key_of_this_computer("server").await.unwrap().unwrap();
    assert_eq!(
        store.authenticate_device(&key).await.unwrap().1.person_id,
        first.account.person_id
    );
    db.finish().await;
}
