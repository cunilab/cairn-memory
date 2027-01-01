//! `TestDb`: one schema per test inside `CAIRN_TEST_DATABASE_URL`, so tests run in parallel
//! against one container. Enabled by the `testing` feature.

use crate::Store;
use cairn_core::id::{new_id, sha256_hex};

pub struct TestDb {
    pub store: Store,
    url: String,
}

impl TestDb {
    /// A migrated, empty schema `t_<16 hex>`. With no database configured the test prints
    /// `SKIP` and gets `None`; with `CAIRN_TEST_REQUIRE_DB=1` (CI) it panics instead.
    pub async fn new() -> Option<Self> {
        let Ok(url) = std::env::var("CAIRN_TEST_DATABASE_URL") else {
            assert!(
                std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref() != Ok("1"),
                "CAIRN_TEST_REQUIRE_DB=1 but CAIRN_TEST_DATABASE_URL is not set"
            );
            println!("SKIP (no CAIRN_TEST_DATABASE_URL)");
            return None;
        };
        let schema = format!("t_{}", &sha256_hex(&[&new_id("t")])[..16]);
        let store = Store::open(&url, &schema)
            .await
            .expect("connect and migrate test schema");
        Some(Self { store, url })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Opens another pool on this test's disposable, already migrated schema.
    pub async fn limited_store(&self, max_connections: u32) -> Store {
        Store::connect_with_limit(self.url(), self.store.schema(), max_connections)
            .await
            .expect("connect test pool")
    }

    /// Drops the schema. A panicking test leaks its schema, which is harmless.
    pub async fn finish(self) {
        let schema = self.store.schema().to_owned();
        sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
            .execute(self.store.pool())
            .await
            .expect("drop test schema");
        self.store.pool().close().await;
    }
}

impl TestDb {
    /// A new account. The first one in the schema is bootstrapped as the admin.
    pub async fn person(&self, name: &str) -> String {
        let email = format!("{name}@example.test");
        let password = "correct horse battery staple";
        if self
            .store
            .list_accounts()
            .await
            .expect("list accounts")
            .is_empty()
        {
            self.store
                .bootstrap(&email, password)
                .await
                .expect("bootstrap")
                .account
                .person_id
        } else {
            self.store
                .register(&email, password)
                .await
                .expect("register")
                .person_id
        }
    }
}

/// Every column, limit, index, trigger, function, view, access rule and right of another login in the
/// schema, one line each and without the schema's name, so that two schemas can be compared.
pub async fn catalog(store: &Store) -> Vec<String> {
    sqlx::query_scalar(
        "WITH here AS (SELECT oid, nspname || '.' AS prefix FROM pg_namespace WHERE nspname = current_schema())
         SELECT replace(replace(line, prefix, ''), quote_literal(current_schema()), 'here') FROM here, LATERAL (
           SELECT format('column %s.%s %s, not null: %s, default: %s', c.relname, a.attname,
                         format_type(a.atttypid, a.atttypmod), a.attnotnull, pg_get_expr(d.adbin, d.adrelid))
             FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid
             LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum
            WHERE c.relnamespace = here.oid AND c.relkind = 'r' AND a.attnum > 0 AND NOT a.attisdropped
           UNION ALL
           SELECT format('limit %s.%s %s', c.relname, l.conname, pg_get_constraintdef(l.oid))
             FROM pg_constraint l JOIN pg_class c ON c.oid = l.conrelid WHERE c.relnamespace = here.oid
           UNION ALL
           SELECT pg_get_indexdef(i.indexrelid)
             FROM pg_index i JOIN pg_class c ON c.oid = i.indrelid WHERE c.relnamespace = here.oid
           UNION ALL
           SELECT pg_get_triggerdef(t.oid)
             FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid
            WHERE c.relnamespace = here.oid AND NOT t.tgisinternal
           UNION ALL
           SELECT pg_get_functiondef(f.oid) FROM pg_proc f WHERE f.pronamespace = here.oid
           UNION ALL
           SELECT format('view %s %s', c.relname, pg_get_viewdef(c.oid))
             FROM pg_class c WHERE c.relnamespace = here.oid AND c.relkind = 'v'
           UNION ALL
           SELECT format('rule %s.%s, %s for %s: %s, %s', tablename, policyname, cmd, roles, qual, with_check)
             FROM pg_policies WHERE schemaname || '.' = prefix
           UNION ALL
           SELECT format('rules count on %s', c.relname)
             FROM pg_class c WHERE c.relnamespace = here.oid AND c.relrowsecurity
           UNION ALL
           SELECT format('right to %s %s.%s for %s', privilege_type, table_name, column_name, grantee)
             FROM information_schema.column_privileges
            WHERE table_schema || '.' = prefix AND grantee IN ('cairn_app', 'cairn_jobs')
           UNION ALL
           SELECT format('right to delete from %s for %s', table_name, grantee)
             FROM information_schema.table_privileges
            WHERE table_schema || '.' = prefix AND privilege_type = 'DELETE'
              AND grantee IN ('cairn_app', 'cairn_jobs')
         ) AS part (line) ORDER BY 1",
    )
    .fetch_all(store.pool())
    .await
    .expect("read the catalog")
}

/// A `SaveInput` from JSON, for tests.
pub fn save_input(value: serde_json::Value) -> cairn_core::memory::SaveInput {
    serde_json::from_value(value).expect("valid save input")
}

/// A rule with a distinct title, which is enough for most tests. A short title is padded to pass
/// the agent quality rules.
pub fn rule(title: &str) -> cairn_core::memory::SaveInput {
    // Agent saves need a title of 8+ characters.
    let title = &if title.chars().count() < 8 {
        format!("{title} (test rule)")
    } else {
        title.to_owned()
    };
    save_input(
        serde_json::json!({"kind": "rule", "title": title, "summary": format!("{title} summary for the test"), "reason": "because the test needs one"}),
    )
}
