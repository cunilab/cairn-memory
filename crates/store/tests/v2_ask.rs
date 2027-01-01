//! How the server of 0.2.0 comes to its two logins, and what a request of it can read.

use cairn_core::v2::At;
use cairn_store::testing::TestDb;
use cairn_store::v2::{Asker, Passwords, V2};

const CODES: &str = "SELECT coalesce(string_agg(code, ' ' ORDER BY code), '') FROM items";

fn asker(account: &str, at: &str) -> Asker {
    Asker {
        account: account.into(),
        device: None,
        app: false,
        at: At::parse(at).unwrap(),
    }
}

async fn world() -> Option<TestDb> {
    let db = TestDb::new().await?;
    db.store.migrate_v2().await.unwrap();
    sqlx::raw_sql(include_str!("v2_access/world.sql"))
        .execute(db.store.pool())
        .await
        .unwrap();
    Some(db)
}

#[tokio::test]
async fn each_request_reads_what_its_person_may_read_with_and_without_passwords() {
    let Some(db) = world().await else {
        return;
    };
    // The same words for every test, because the logins count for the whole database server.
    let made_up = Passwords {
        app: Some("made-up, it's only a test".into()),
        jobs: Some("made-up, it's only a test".into()),
    };
    for passwords in [Passwords::default(), made_up] {
        let v2 = V2::open(&db.store, db.url(), &passwords).await.unwrap();
        let read = async |who: &Asker| {
            let mut tx = v2.ask(who).await.unwrap();
            let codes: String = sqlx::query_scalar(CODES).fetch_one(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
            codes
        };
        assert_eq!(
            read(&asker("bob", "{}")).await,
            "copy farm from libf libr mbob shop team"
        );
        let place = |rest: &str| {
            format!(
                r#"{{"place":{{"kind":"chat","id":"00112233445566778899aabbccddeeff"{rest}}}}}"#
            )
        };
        let group = place(r#","owner":true,"audience":"many""#);
        assert_eq!(read(&asker("bob", &group)).await, "", "a group");
        let other = place(r#","owner":false,"audience":"one""#);
        assert_eq!(read(&asker("bob", &other)).await, "", "somebody else");
        let alone = place(r#","owner":true,"audience":"one""#);
        assert!(read(&asker("bob", &alone)).await.contains("mbob"));
        assert_eq!(read(&asker("nobody", "{}")).await, "");

        // The connections were used, and nothing of the requests is left in them.
        for _ in 0..8 {
            let codes: String = sqlx::query_scalar(CODES).fetch_one(v2.app()).await.unwrap();
            assert_eq!(codes, "", "without saying who asks");
        }
        for login in [v2.app(), v2.jobs()] {
            let gone = sqlx::query("DELETE FROM items").execute(login).await;
            assert!(gone.is_err(), "a login deleted something");
        }
    }
    db.finish().await;
}

#[tokio::test]
async fn a_login_that_the_rules_do_not_hold_back_stops_the_start() {
    let Some(db) = world().await else {
        return;
    };
    for open in [
        "ALTER TABLE items DISABLE ROW LEVEL SECURITY",
        "GRANT DELETE ON items TO cairn_app",
        "GRANT TRUNCATE ON works TO cairn_jobs",
    ] {
        let mut hole = db.store.pool().begin().await.unwrap();
        sqlx::query(open).execute(&mut *hole).await.unwrap();
        hole.commit().await.unwrap();
        let passwords = Passwords::default();
        let error = match V2::open(&db.store, db.url(), &passwords).await {
            Ok(_) => panic!("{open}: it started"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains("can go around the access rules"), "{error}");
        for close in [
            "ALTER TABLE items ENABLE ROW LEVEL SECURITY",
            "REVOKE DELETE, TRUNCATE ON items, works FROM cairn_app, cairn_jobs",
        ] {
            sqlx::query(close).execute(db.store.pool()).await.unwrap();
        }
        V2::open(&db.store, db.url(), &passwords).await.unwrap();
    }
    db.finish().await;
}
