use cairn_store::testing::TestDb;
use cairn_store::{Store, StoreError};
use sqlx::Row;

#[tokio::test]
async fn migrate_twice_is_a_no_op() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    db.store.migrate().await.expect("second migrate");
    db.store.migrate().await.expect("third migrate");
    let versions: Vec<String> = sqlx::query_scalar("SELECT version FROM schema_version")
        .fetch_all(db.store.pool())
        .await
        .unwrap();
    assert_eq!(
        versions,
        [
            "0001_foundation",
            "0002_capture",
            "0003_retrieval",
            "0004_processing",
            "0005_console",
            "0006_agent_instructions",
            "0007_memory_rank",
            "0008_proof_count",
            "0009_memory_aliases",
            "0010_session_outcome",
            "0011_fixes",
            "0012_always_active",
            "0013_link_origin_system",
            "0014_memory_owner_project_created",
            "0015_memory_detail",
            "0016_project_archive",
            "0017_device_agents",
            "0018_memory_usage",
            "0019_session_shown",
            "0020_device_agent_hermes",
            "0021_push_usage",
            "0022_memory_pins",
            "0023_hermes_chat",
            "0024_hermes_route_privacy",
            "0025_skills",
            "0026_session_provenance_pin_order",
            "0027_retrieval_trace",
            "0028_memory_text_caps",
            "0029_usage_seen",
            "0030_project_about_test",
            "0031_rule_acronym_terms",
            "0032_status_kind",
            "0033_applies_here",
            "0034_applies_when",
            "0035_stale_label",
            "0036_held_notes",
            "0037_save_provenance",
            "0038_held_corrections",
            "0039_session_rule_recall",
            "0040_active_rule_created_idx",
            "0041_session_runs",
            "0042_hook_streams",
            "0043_hook_close_evidence",
            "0044_rule_deliveries",
            "0045_prompt_recall",
            "0046_text_review",
            "0048_code_names",
        ]
    );
    let tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.tables WHERE table_schema = current_schema() AND table_type = 'BASE TABLE'",
    )
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(tables, 35);
    // Everything lives in the test schema, nothing leaks into public.
    let public: i64 = sqlx::query_scalar("SELECT count(*) FROM information_schema.tables WHERE table_schema = 'public' AND table_name IN ('memories','accounts','jobs','session_shown','push_usage','skills','skill_versions','session_skill_shown')")
        .fetch_one(db.store.pool())
        .await
        .unwrap();
    assert_eq!(public, 0);
    db.finish().await;
}

#[tokio::test]
async fn parallel_migrations_into_separate_schemas_do_not_race() {
    let Some(first) = TestDb::new().await else {
        return;
    };
    let url = first.url().to_owned();
    let open = |i: u32| {
        let url = url.clone();
        async move {
            let schema = format!("t_race_{}_{i}", std::process::id());
            let store = Store::open(&url, &schema).await.expect("open");
            sqlx::raw_sql(&format!("DROP SCHEMA {schema} CASCADE"))
                .execute(store.pool())
                .await
                .unwrap();
        }
    };
    tokio::join!(open(0), open(1), open(2), open(3));
    first.finish().await;
}

/// D2: a database holding `public.cairn_memories` is refused, never dropped. Uses its own
/// database so no other test sees the legacy table.
#[tokio::test]
async fn pre_0_1_6_database_is_refused() {
    let Ok(url) = std::env::var("CAIRN_TEST_DATABASE_URL") else {
        assert!(
            std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref() != Ok("1"),
            "database required"
        );
        println!("SKIP (no CAIRN_TEST_DATABASE_URL)");
        return;
    };
    let (base, tail) = url.rsplit_once('/').expect("url has a database");
    let query = tail.split_once('?').map_or("", |(_, q)| q);
    let with_db = |name: &str| {
        if query.is_empty() {
            format!("{base}/{name}")
        } else {
            format!("{base}/{name}?{query}")
        }
    };
    let admin = Store::connect(&url, "public").await.unwrap();
    let name = format!("cairn_legacy_{}", std::process::id());
    sqlx::raw_sql(&format!("CREATE DATABASE {name}"))
        .execute(admin.pool())
        .await
        .expect("create database");

    let legacy = Store::connect(&with_db(&name), "cairn").await.unwrap();
    sqlx::raw_sql("CREATE TABLE public.cairn_memories (memory_id text)")
        .execute(legacy.pool())
        .await
        .unwrap();
    let error = legacy.migrate().await.expect_err("refused");
    assert!(matches!(error, StoreError::LegacyDatabase));
    assert_eq!(error.to_string(), "pre-0.1.6 database; recreate it");
    let schemas =
        sqlx::query("SELECT 1 FROM information_schema.schemata WHERE schema_name = 'cairn'")
            .fetch_optional(legacy.pool())
            .await
            .unwrap();
    assert!(schemas.is_none(), "nothing was created");
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM public.cairn_memories")
        .fetch_one(legacy.pool())
        .await
        .unwrap();
    assert_eq!(kept, 0);
    legacy.pool().close().await;
    sqlx::raw_sql(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(admin.pool())
        .await
        .unwrap();
}

/// A database at the pre-rank schema (0001–0006) already has rows. Adding `rank` keeps every row
/// and backfills `normal`.
#[tokio::test]
async fn rank_backfill_keeps_rows_normal() {
    let Ok(url) = std::env::var("CAIRN_TEST_DATABASE_URL") else {
        assert!(
            std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref() != Ok("1"),
            "database required"
        );
        println!("SKIP (no CAIRN_TEST_DATABASE_URL)");
        return;
    };
    let schema = format!("t_rank_{}", std::process::id());
    let store = Store::connect(&url, &schema).await.expect("connect");
    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::raw_sql(&format!("CREATE SCHEMA {schema}"))
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS vector SCHEMA public")
        .execute(store.pool())
        .await
        .unwrap();
    for (version, file) in [
        ("0001_foundation", "0001_foundation.sql"),
        ("0002_capture", "0002_capture.sql"),
        ("0003_retrieval", "0003_retrieval.sql"),
        ("0004_processing", "0004_processing.sql"),
        ("0005_console", "0005_console.sql"),
        ("0006_agent_instructions", "0006_agent_instructions.sql"),
    ] {
        let sql = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../migrations")
                .join(file),
        )
        .unwrap_or_else(|error| panic!("read {file}: {error}"));
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
        sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
            .bind(version)
            .execute(store.pool())
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO accounts (person_id, email, password_hash, is_admin)
         VALUES ('per_old', 'old@example.test', 'x', true)",
    )
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, evidence_hash, identity_hash, origin)
         VALUES ('mem_agent', 'per_old', 'personal', 'fact', 'Agent fact kept', 'An agent fact that already existed.', 'e1', 'i1', 'agent'),
                ('mem_system', 'per_old', 'personal', 'gotcha', 'System gotcha kept', 'A system gotcha that already existed.', 'e2', 'i2', 'system')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let before: Vec<String> =
        sqlx::query_scalar("SELECT memory_id FROM memories ORDER BY memory_id")
            .fetch_all(store.pool())
            .await
            .unwrap();
    assert_eq!(before, ["mem_agent", "mem_system"]);
    store.migrate().await.expect("apply rank migration");
    let after: Vec<(String, String)> =
        sqlx::query_as("SELECT memory_id, rank FROM memories ORDER BY memory_id")
            .fetch_all(store.pool())
            .await
            .unwrap();
    assert_eq!(
        after,
        [
            ("mem_agent".to_owned(), "normal".to_owned()),
            ("mem_system".to_owned(), "normal".to_owned()),
        ]
    );
    store.migrate().await.expect("idempotent");
    let again: Vec<(String, String)> =
        sqlx::query_as("SELECT memory_id, rank FROM memories ORDER BY memory_id")
            .fetch_all(store.pool())
            .await
            .unwrap();
    assert_eq!(again, after);
    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    store.pool().close().await;
}

/// A 0.1.8 database (0001–0006) already has rows and supersede links. `proof_count` keeps every
/// row, counts only automatic supersedes (`source_id` is the newer side), and a second run
/// changes nothing. A handoff chain (`origin = 'agent'`) adds no proof.
#[tokio::test]
async fn proof_backfill_idempotent() {
    let Ok(url) = std::env::var("CAIRN_TEST_DATABASE_URL") else {
        assert!(
            std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref() != Ok("1"),
            "database required"
        );
        println!("SKIP (no CAIRN_TEST_DATABASE_URL)");
        return;
    };
    let schema = format!("t_proof_{}", std::process::id());
    let store = Store::connect(&url, &schema).await.expect("connect");
    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::raw_sql(&format!("CREATE SCHEMA {schema}"))
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS vector SCHEMA public")
        .execute(store.pool())
        .await
        .unwrap();
    for (version, file) in [
        ("0001_foundation", "0001_foundation.sql"),
        ("0002_capture", "0002_capture.sql"),
        ("0003_retrieval", "0003_retrieval.sql"),
        ("0004_processing", "0004_processing.sql"),
        ("0005_console", "0005_console.sql"),
        ("0006_agent_instructions", "0006_agent_instructions.sql"),
    ] {
        let sql = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../migrations")
                .join(file),
        )
        .unwrap_or_else(|error| panic!("read {file}: {error}"));
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
        sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
            .bind(version)
            .execute(store.pool())
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO accounts (person_id, email, password_hash, is_admin)
         VALUES ('per_old', 'old@example.test', 'x', true)",
    )
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, evidence_hash, identity_hash, origin)
         VALUES
           ('mem_new', 'per_old', 'personal', 'gotcha', 'Use node 20', 'Use node 20 for the desktop app today.', 'e1', 'i1', 'agent'),
           ('mem_old', 'per_old', 'personal', 'gotcha', 'Use node 20 once', 'An older note of the same gotcha.', 'e2', 'i2', 'agent'),
           ('mem_old2', 'per_old', 'personal', 'gotcha', 'Use node 20 twice', 'Another older note of the same gotcha.', 'e3', 'i3', 'agent'),
           ('mem_hand_new', 'per_old', 'personal', 'handoff', 'Session today', 'The latest handoff on this checkout.', 'e4', 'i4', 'system'),
           ('mem_hand_old', 'per_old', 'personal', 'handoff', 'Session yesterday', 'The previous handoff on this checkout.', 'e5', 'i5', 'system'),
           ('mem_plain', 'per_old', 'personal', 'fact', 'Plain fact kept', 'A fact with no supersede link at all.', 'e6', 'i6', 'agent')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO links (source_id, target_id, relation, origin) VALUES
           ('mem_new', 'mem_old', 'supersedes', 'auto'),
           ('mem_new', 'mem_old2', 'supersedes', 'auto'),
           ('mem_hand_new', 'mem_hand_old', 'supersedes', 'agent')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let before: Vec<String> =
        sqlx::query_scalar("SELECT memory_id FROM memories ORDER BY memory_id")
            .fetch_all(store.pool())
            .await
            .unwrap();
    store.migrate().await.expect("apply proof migration");
    let after: Vec<(String, i32)> =
        sqlx::query_as("SELECT memory_id, proof_count FROM memories ORDER BY memory_id")
            .fetch_all(store.pool())
            .await
            .unwrap();
    let ids: Vec<String> = after.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(ids, before, "no row lost");
    assert!(after.iter().all(|(_, proof)| *proof >= 1));
    assert_eq!(
        after,
        [
            ("mem_hand_new".into(), 1),
            ("mem_hand_old".into(), 1),
            ("mem_new".into(), 3),
            ("mem_old".into(), 1),
            ("mem_old2".into(), 1),
            ("mem_plain".into(), 1),
        ]
    );
    store.migrate().await.expect("idempotent");
    let again: Vec<(String, i32)> =
        sqlx::query_as("SELECT memory_id, proof_count FROM memories ORDER BY memory_id")
            .fetch_all(store.pool())
            .await
            .unwrap();
    assert_eq!(again, after);
    sqlx::query("UPDATE memories SET proof_count = 9 WHERE memory_id = 'mem_new'")
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE memories m SET proof_count = 1 + s.n
           FROM (SELECT source_id, count(*) n FROM links
                  WHERE relation = 'supersedes' AND origin = 'auto' GROUP BY 1) s
          WHERE m.memory_id = s.source_id AND m.proof_count < 1 + s.n",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let kept: i32 =
        sqlx::query_scalar("SELECT proof_count FROM memories WHERE memory_id = 'mem_new'")
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!(kept, 9, "backfill never lowers");
    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    store.pool().close().await;
}

#[tokio::test]
async fn test_0012_is_additive_on_populated_db() {
    let Ok(url) = std::env::var("CAIRN_TEST_DATABASE_URL") else {
        assert!(
            std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref() != Ok("1"),
            "database required"
        );
        println!("SKIP (no CAIRN_TEST_DATABASE_URL)");
        return;
    };
    let schema = format!("t_always_{}", std::process::id());
    let store = Store::connect(&url, &schema).await.expect("connect");
    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::raw_sql(&format!("CREATE SCHEMA {schema}"))
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS vector SCHEMA public")
        .execute(store.pool())
        .await
        .unwrap();
    for (version, file) in [
        ("0001_foundation", "0001_foundation.sql"),
        ("0002_capture", "0002_capture.sql"),
        ("0003_retrieval", "0003_retrieval.sql"),
        ("0004_processing", "0004_processing.sql"),
        ("0005_console", "0005_console.sql"),
        ("0006_agent_instructions", "0006_agent_instructions.sql"),
        ("0007_memory_rank", "0007_memory_rank.sql"),
    ] {
        let sql = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../migrations")
                .join(file),
        )
        .unwrap_or_else(|error| panic!("read {file}: {error}"));
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
        sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
            .bind(version)
            .execute(store.pool())
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO accounts (person_id, email, password_hash, is_admin)
         VALUES ('per_old', 'old@example.test', 'x', true)",
    )
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, evidence_hash, identity_hash, origin, status)
         VALUES ('mem_live', 'per_old', 'personal', 'fact', 'Live fact kept', 'A fact that already existed here.', 'e1', 'i1', 'agent', 'active'),
                ('mem_old', 'per_old', 'personal', 'fact', 'Old fact kept', 'A superseded fact that already existed.', 'e2', 'i2', 'agent', 'superseded')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let before: Vec<String> =
        sqlx::query_scalar("SELECT memory_id FROM memories ORDER BY memory_id")
            .fetch_all(store.pool())
            .await
            .unwrap();
    let count_before: i64 = sqlx::query_scalar("SELECT count(*) FROM memories")
        .fetch_one(store.pool())
        .await
        .unwrap();
    store.migrate().await.expect("apply 0012");
    let after: Vec<String> =
        sqlx::query_scalar("SELECT memory_id FROM memories ORDER BY memory_id")
            .fetch_all(store.pool())
            .await
            .unwrap();
    let count_after: i64 = sqlx::query_scalar("SELECT count(*) FROM memories")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(after, before);
    assert_eq!(count_after, count_before);
    let indexes: Vec<String> = sqlx::query_scalar(
        "SELECT indexname FROM pg_indexes WHERE schemaname = current_schema() AND indexname LIKE 'memories_embedding_hnsw%' ORDER BY 1",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(
        indexes,
        ["memories_embedding_hnsw", "memories_embedding_hnsw_always"]
    );
    store.migrate().await.expect("idempotent");
    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    store.pool().close().await;
}

/// A 0.1.8 database (0001–0006) already has rows. Alias backfill adds one derived title per
/// non-forgotten memory with a non-empty title and one clipped symptom for a gotcha, leaves
/// forgotten rows and empty titles alone, and a second run inserts nothing. Memory rows are
/// not rewritten.
#[tokio::test]
async fn alias_backfill_idempotent() {
    let Ok(url) = std::env::var("CAIRN_TEST_DATABASE_URL") else {
        assert!(
            std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref() != Ok("1"),
            "database required"
        );
        println!("SKIP (no CAIRN_TEST_DATABASE_URL)");
        return;
    };
    let schema = format!("t_alias_{}", std::process::id());
    let store = Store::connect(&url, &schema).await.expect("connect");
    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::raw_sql(&format!("CREATE SCHEMA {schema}"))
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS vector SCHEMA public")
        .execute(store.pool())
        .await
        .unwrap();
    for (version, file) in [
        ("0001_foundation", "0001_foundation.sql"),
        ("0002_capture", "0002_capture.sql"),
        ("0003_retrieval", "0003_retrieval.sql"),
        ("0004_processing", "0004_processing.sql"),
        ("0005_console", "0005_console.sql"),
        ("0006_agent_instructions", "0006_agent_instructions.sql"),
    ] {
        let sql = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../migrations")
                .join(file),
        )
        .unwrap_or_else(|error| panic!("read {file}: {error}"));
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
        sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
            .bind(version)
            .execute(store.pool())
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO accounts (person_id, email, password_hash, is_admin)
         VALUES ('per_old', 'old@example.test', 'x', true)",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let symptom = "s".repeat(130);
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, fields, evidence_hash, identity_hash, origin, status)
         VALUES
           ('mem_fact', 'per_old', 'personal', 'fact', 'Fact title kept', 'A fact that already existed.', '{}', 'e1', 'i1', 'agent', 'active'),
           ('mem_gotcha', 'per_old', 'personal', 'gotcha', 'Gotcha title kept', 'A gotcha that already existed.', $1, 'e2', 'i2', 'agent', 'active'),
           ('mem_empty', 'per_old', 'personal', 'gotcha', 'Empty symptom kept', 'A gotcha with no symptom text.', '{\"symptom\":\"\"}', 'e3', 'i3', 'agent', 'active'),
           ('mem_forgot', 'per_old', 'personal', 'gotcha', 'Forgotten gotcha', 'A forgotten gotcha with a symptom.', '{\"symptom\":\"still there\"}', 'e4', 'i4', 'agent', 'forgotten'),
           ('mem_note', 'per_old', 'personal', 'note', 'Note title kept', 'A note that already existed.', '{}', 'e5', 'i5', 'agent', 'active'),
           ('mem_blank', 'per_old', 'personal', 'fact', '', 'A memory whose title is empty.', '{}', 'e6', 'i6', 'agent', 'active')",
    )
    .bind(serde_json::json!({ "symptom": symptom }))
    .execute(store.pool())
    .await
    .unwrap();
    let before: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT memory_id, title, summary, fields::text, status FROM memories ORDER BY memory_id",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    store.migrate().await.expect("apply alias migration");
    let after: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT memory_id, title, summary, fields::text, status FROM memories ORDER BY memory_id",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(after, before, "memory rows unchanged");
    let rows: Vec<(String, i16, String, String)> = sqlx::query_as(
        "SELECT memory_id, ord, source, text FROM memory_aliases ORDER BY memory_id, ord",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(
        rows,
        [
            (
                "mem_empty".into(),
                100,
                "derived".into(),
                "Empty symptom kept".into()
            ),
            (
                "mem_fact".into(),
                100,
                "derived".into(),
                "Fact title kept".into()
            ),
            (
                "mem_gotcha".into(),
                100,
                "derived".into(),
                "Gotcha title kept".into()
            ),
            ("mem_gotcha".into(), 101, "derived".into(), "s".repeat(120)),
            (
                "mem_note".into(),
                100,
                "derived".into(),
                "Note title kept".into()
            ),
        ]
    );
    assert!(
        !rows.iter().any(|(id, _, _, _)| id == "mem_blank"),
        "an empty title is not copied into an alias"
    );
    let sql = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../migrations/0009_memory_aliases.sql"),
    )
    .unwrap();
    for statement in sql.split(';') {
        let statement = statement
            .lines()
            .filter(|line| !line.trim_start().starts_with("--"))
            .collect::<Vec<_>>()
            .join("\n");
        if statement.trim().to_ascii_uppercase().starts_with("INSERT") {
            sqlx::raw_sql(statement.trim())
                .execute(store.pool())
                .await
                .unwrap();
        }
    }
    let again: Vec<(String, i16, String, String)> = sqlx::query_as(
        "SELECT memory_id, ord, source, text FROM memory_aliases ORDER BY memory_id, ord",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(again, rows, "second run inserts 0");
    sqlx::query(
        "INSERT INTO memory_aliases (memory_id, ord, source, text)
         VALUES ('mem_fact', 50, 'learned', 'a learned way to ask this')",
    )
    .execute(store.pool())
    .await
    .expect("learned is an allowed source");
    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    store.pool().close().await;
}

/// Migration 0013: on a DB with an agent-origin chain link between two system handoffs
/// plus an agent link between two agent handoffs, after 0013 the first is 'system',
/// the second still 'agent', link count unchanged, running the migration logic twice changes nothing.
#[tokio::test]
async fn test_0013_relabels_handoff_chain_links_to_system_and_is_idempotent() {
    let Ok(url) = std::env::var("CAIRN_TEST_DATABASE_URL") else {
        assert!(
            std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref() != Ok("1"),
            "database required"
        );
        println!("SKIP (no CAIRN_TEST_DATABASE_URL)");
        return;
    };
    let schema = format!("t_origin_{}", std::process::id());
    let store = Store::connect(&url, &schema).await.expect("connect");
    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::raw_sql(&format!("CREATE SCHEMA {schema}"))
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS vector SCHEMA public")
        .execute(store.pool())
        .await
        .unwrap();
    for (version, file) in [
        ("0001_foundation", "0001_foundation.sql"),
        ("0002_capture", "0002_capture.sql"),
        ("0003_retrieval", "0003_retrieval.sql"),
        ("0004_processing", "0004_processing.sql"),
        ("0005_console", "0005_console.sql"),
        ("0006_agent_instructions", "0006_agent_instructions.sql"),
        ("0007_memory_rank", "0007_memory_rank.sql"),
        ("0008_proof_count", "0008_proof_count.sql"),
        ("0009_memory_aliases", "0009_memory_aliases.sql"),
        ("0012_always_active", "0012_always_active.sql"),
    ] {
        let sql = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../migrations")
                .join(file),
        )
        .unwrap_or_else(|error| panic!("read {file}: {error}"));
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
        sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
            .bind(version)
            .execute(store.pool())
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO accounts (person_id, email, password_hash, is_admin)
         VALUES ('per_mig', 'mig@example.test', 'x', true)",
    )
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, evidence_hash, identity_hash, origin, status)
         VALUES
           ('mem_sh1', 'per_mig', 'personal', 'handoff', 'Sys handoff 1', 'summary 1', 'e1', 'i1', 'system', 'superseded'),
           ('mem_sh2', 'per_mig', 'personal', 'handoff', 'Sys handoff 2', 'summary 2', 'e2', 'i2', 'system', 'active'),
           ('mem_ah1', 'per_mig', 'personal', 'handoff', 'Agent handoff 1', 'summary 3', 'e3', 'i3', 'agent', 'superseded'),
           ('mem_ah2', 'per_mig', 'personal', 'handoff', 'Agent handoff 2', 'summary 4', 'e4', 'i4', 'agent', 'active')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO links (source_id, target_id, relation, origin)
         VALUES
           ('mem_sh2', 'mem_sh1', 'supersedes', 'agent'),
           ('mem_ah2', 'mem_ah1', 'supersedes', 'agent')",
    )
    .execute(store.pool())
    .await
    .unwrap();

    let before_links: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT source_id, target_id, relation, origin FROM links ORDER BY source_id",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(before_links.len(), 2);
    assert_eq!(before_links[0].3, "agent");
    assert_eq!(before_links[1].3, "agent");

    // Apply 0013 migration via store.migrate()
    store.migrate().await.expect("apply 0013");

    let after_links: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT source_id, target_id, relation, origin FROM links ORDER BY source_id",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(after_links.len(), 2, "link count unchanged");
    assert_eq!(
        after_links,
        vec![
            (
                "mem_ah2".into(),
                "mem_ah1".into(),
                "supersedes".into(),
                "agent".into()
            ),
            (
                "mem_sh2".into(),
                "mem_sh1".into(),
                "supersedes".into(),
                "system".into()
            ),
        ],
        "system handoff chain link relabeled to system; agent handoff link stays agent"
    );

    // Running migration logic twice changes nothing
    store.migrate().await.expect("second migrate");
    let again_links: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT source_id, target_id, relation, origin FROM links ORDER BY source_id",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(
        again_links, after_links,
        "running migrate twice changes nothing"
    );

    // Also running the 0013 SQL file directly changes nothing
    let sql_0013 = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../migrations/0013_link_origin_system.sql"),
    )
    .unwrap();
    sqlx::raw_sql(&sql_0013)
        .execute(store.pool())
        .await
        .unwrap();
    let direct_links: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT source_id, target_id, relation, origin FROM links ORDER BY source_id",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(
        direct_links, after_links,
        "running 0013 SQL again changes nothing"
    );

    // A new link with origin 'system' can now be inserted
    sqlx::query(
        "INSERT INTO links (source_id, target_id, relation, origin)
         VALUES ('mem_sh1', 'mem_ah1', 'relates', 'system')",
    )
    .execute(store.pool())
    .await
    .expect("origin='system' allowed by check constraint");

    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    store.pool().close().await;
}

#[tokio::test]
async fn session_outcome_columns_nullable() {
    let Ok(url) = std::env::var("CAIRN_TEST_DATABASE_URL") else {
        assert_ne!(std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref(), Ok("1"));
        return;
    };
    let schema = format!("t_outcome_{}", std::process::id());
    let store = Store::connect(&url, &schema).await.unwrap();
    sqlx::raw_sql(&format!("CREATE SCHEMA {schema}"))
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS vector SCHEMA public")
        .execute(store.pool())
        .await
        .unwrap();
    for version in [
        "0001_foundation",
        "0002_capture",
        "0003_retrieval",
        "0004_processing",
        "0005_console",
    ] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../migrations")
            .join(format!("{version}.sql"));
        sqlx::raw_sql(&std::fs::read_to_string(path).unwrap())
            .execute(store.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
            .bind(version)
            .execute(store.pool())
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO accounts (person_id, email, password_hash, is_admin) VALUES ('per_old', 'old@example.test', 'x', true)")
        .execute(store.pool()).await.unwrap();
    sqlx::query("INSERT INTO sessions (person_id, session_id, started_at) VALUES ('per_old', 's-prev', now())")
        .execute(store.pool()).await.unwrap();
    store.migrate().await.unwrap();
    store.migrate().await.unwrap();
    let person = "per_old";

    let row = sqlx::query(
        "SELECT EXTRACT(EPOCH FROM distilled_at)::bigint AS distilled_at, notes_written, digest_written, handoff_outcome, why_none, files_changed
           FROM sessions WHERE person_id = $1 AND session_id = 's-prev'",
    )
    .bind(person)
    .fetch_one(store.pool())
    .await
    .unwrap();

    let distilled_at: Option<i64> = row.try_get("distilled_at").unwrap();
    let notes_written: Option<i32> = row.try_get("notes_written").unwrap();
    let digest_written: Option<bool> = row.try_get("digest_written").unwrap();
    let handoff_outcome: Option<String> = row.try_get("handoff_outcome").unwrap();
    let why_none: Option<Vec<String>> = row.try_get("why_none").unwrap();
    let files_changed: Option<i32> = row.try_get("files_changed").unwrap();

    assert!(distilled_at.is_none());
    assert!(notes_written.is_none());
    assert!(digest_written.is_none());
    assert!(handoff_outcome.is_none());
    assert!(why_none.is_none());
    assert!(files_changed.is_none());

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(count, 1);
    sqlx::raw_sql(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    store.pool().close().await;
}

#[tokio::test]
async fn fixes_migration_additive() {
    let Ok(url) = std::env::var("CAIRN_TEST_DATABASE_URL") else {
        assert_ne!(std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref(), Ok("1"));
        return;
    };
    let schema = format!("t_fixes_{}", std::process::id());
    let store = Store::connect(&url, &schema).await.unwrap();
    sqlx::raw_sql(&format!("CREATE SCHEMA {schema}"))
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS vector SCHEMA public")
        .execute(store.pool())
        .await
        .unwrap();
    for (version, sql) in [
        (
            "0001_foundation",
            include_str!("../../../migrations/0001_foundation.sql"),
        ),
        (
            "0002_capture",
            include_str!("../../../migrations/0002_capture.sql"),
        ),
        (
            "0003_retrieval",
            include_str!("../../../migrations/0003_retrieval.sql"),
        ),
        (
            "0004_processing",
            include_str!("../../../migrations/0004_processing.sql"),
        ),
        (
            "0005_console",
            include_str!("../../../migrations/0005_console.sql"),
        ),
        (
            "0006_agent_instructions",
            include_str!("../../../migrations/0006_agent_instructions.sql"),
        ),
        (
            "0007_memory_rank",
            include_str!("../../../migrations/0007_memory_rank.sql"),
        ),
        (
            "0008_proof_count",
            include_str!("../../../migrations/0008_proof_count.sql"),
        ),
        (
            "0009_memory_aliases",
            include_str!("../../../migrations/0009_memory_aliases.sql"),
        ),
        (
            "0010_session_outcome",
            include_str!("../../../migrations/0010_session_outcome.sql"),
        ),
        (
            "0012_always_active",
            include_str!("../../../migrations/0012_always_active.sql"),
        ),
        (
            "0013_link_origin_system",
            include_str!("../../../migrations/0013_link_origin_system.sql"),
        ),
        (
            "0014_memory_owner_project_created",
            include_str!("../../../migrations/0014_memory_owner_project_created.sql"),
        ),
        (
            "0019_session_shown",
            include_str!("../../../migrations/0019_session_shown.sql"),
        ),
    ] {
        sqlx::raw_sql(sql).execute(store.pool()).await.unwrap();
        sqlx::query("INSERT INTO schema_version(version) VALUES ($1)")
            .bind(version)
            .execute(store.pool())
            .await
            .unwrap();
    }
    sqlx::raw_sql("INSERT INTO accounts (person_id,email,password_hash) VALUES ('p','a@a','x');
        INSERT INTO web_sessions (session_id,person_id,token_hash,expires_at) VALUES ('w','p','hash',now());
        INSERT INTO devices (device_id,person_id,name,token_hash,agent) VALUES ('d','p','device','hash','claude');
        INSERT INTO audit_events (audit_id,person_id,action) VALUES ('a','p','test');
        INSERT INTO projects (project_id,owner_id,repository,name) VALUES ('pr','p','repo','project');
        INSERT INTO project_members (project_id,person_id) VALUES ('pr','p');
        INSERT INTO memories (memory_id,owner_id,scope,kind,title,summary,evidence_hash,identity_hash) VALUES
            ('m1','p','personal','fact','one','one','e1','i1'),('m2','p','personal','fact','two','two','e2','i2');
        INSERT INTO session_shown(person_id,session_id,memory_id,source) VALUES
            ('p','session1','m1','brief'),('p','session2','m1','topic'),('p','session3','m1','recall');
        INSERT INTO memory_aliases(memory_id,ord,source,text) VALUES ('m1',1,'agent','one');
        INSERT INTO entities(memory_id,kind,name) VALUES ('m1','term','one');
        INSERT INTO links(source_id,target_id,relation,origin) VALUES ('m1','m2','relates','agent');
        INSERT INTO usage(memory_id,fetched,helpful,wrong,last_used_at) VALUES ('m1',7,2,1,now());
        INSERT INTO usage_votes(memory_id,person_id,vote) VALUES ('m1','p','helpful');
        INSERT INTO sessions(person_id,session_id) VALUES ('p','s');
        INSERT INTO observations(person_id,event_id,session_id,role,source,content,content_hash,expires_at) VALUES ('p','e','s','user','hook','text','h',now());
        INSERT INTO jobs(job_id,kind,job_key) VALUES ('j','embed','m1');
        INSERT INTO retrieval_log(person_id,bucket,kind) VALUES ('p',now(),'search');
        INSERT INTO server_state(key,value) VALUES ('test','value') ON CONFLICT DO NOTHING;")
        .execute(store.pool()).await.unwrap();
    let tables = [
        "accounts",
        "web_sessions",
        "devices",
        "audit_events",
        "projects",
        "project_members",
        "memories",
        "memory_aliases",
        "entities",
        "links",
        "usage",
        "usage_votes",
        "sessions",
        "observations",
        "jobs",
        "retrieval_log",
        "server_state",
    ];
    let mut before = Vec::new();
    for table in tables {
        let count: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert!(count > 0, "empty {table}");
        before.push(count);
    }
    let ids: Vec<String> = sqlx::query_scalar("SELECT memory_id FROM memories ORDER BY memory_id")
        .fetch_all(store.pool())
        .await
        .unwrap();
    let mut versions: Vec<String> =
        sqlx::query_scalar("SELECT version FROM schema_version ORDER BY version")
            .fetch_all(store.pool())
            .await
            .unwrap();
    store.migrate().await.unwrap();
    store.migrate().await.unwrap();
    let pins: i64 = sqlx::query_scalar("SELECT count(*) FROM memories WHERE pinned_at IS NOT NULL")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(pins, 0, "existing memories start unpinned");
    let awaits_brief: bool =
        sqlx::query_scalar("SELECT rule_recall_after IS NULL FROM sessions WHERE session_id = 's'")
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert!(
        awaits_brief,
        "existing sessions get a baseline on their next brief"
    );

    versions.push("0011_fixes".into());
    versions.push("0015_memory_detail".into());
    versions.push("0016_project_archive".into());
    versions.push("0017_device_agents".into());
    versions.push("0018_memory_usage".into());
    versions.push("0020_device_agent_hermes".into());
    versions.push("0021_push_usage".into());
    versions.push("0022_memory_pins".into());
    versions.push("0023_hermes_chat".into());
    versions.push("0024_hermes_route_privacy".into());
    versions.push("0025_skills".into());
    versions.push("0026_session_provenance_pin_order".into());
    versions.push("0027_retrieval_trace".into());
    versions.push("0028_memory_text_caps".into());
    versions.push("0029_usage_seen".into());
    versions.push("0030_project_about_test".into());
    versions.push("0031_rule_acronym_terms".into());
    versions.push("0032_status_kind".into());
    versions.push("0033_applies_here".into());
    versions.push("0034_applies_when".into());
    versions.push("0035_stale_label".into());
    versions.push("0036_held_notes".into());
    versions.push("0037_save_provenance".into());
    versions.push("0038_held_corrections".into());
    versions.push("0039_session_rule_recall".into());
    versions.push("0040_active_rule_created_idx".into());
    versions.push("0041_session_runs".into());
    versions.push("0042_hook_streams".into());
    versions.push("0043_hook_close_evidence".into());
    versions.push("0044_rule_deliveries".into());
    versions.push("0045_prompt_recall".into());
    versions.push("0046_text_review".into());
    versions.push("0048_code_names".into());

    versions.sort();
    let after_versions: Vec<String> =
        sqlx::query_scalar("SELECT version FROM schema_version ORDER BY version")
            .fetch_all(store.pool())
            .await
            .unwrap();
    assert_eq!(versions, after_versions);
    let project_is_active: bool =
        sqlx::query_scalar("SELECT archived_at IS NULL FROM projects WHERE project_id = 'pr'")
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert!(project_is_active);
    let usage: (i32, i32, i32, bool, i32, i32, bool) = sqlx::query_as(
        "SELECT fetched, helpful, wrong, last_used_at IS NOT NULL, shown, detail_opened,
                last_shown_at IS NULL FROM usage WHERE memory_id = 'm1'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(usage, (7, 2, 1, true, 0, 0, true));
    // Three old ledger rows are not evidence of non-use: the memory starts unmuted, uncounted.
    let pushes: i64 = sqlx::query_scalar("SELECT count(*) FROM push_usage")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(pushes, 0);
    for (table, expected) in tables.into_iter().zip(before) {
        let count: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(count, expected, "{table}");
    }
    let device: (String, String, String, String) = sqlx::query_as(
        "SELECT person_id, name, token_hash, agent FROM devices WHERE device_id = 'd'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(
        device,
        ("p".into(), "device".into(), "hash".into(), "claude".into())
    );
    for agent in ["grok", "antigravity", "hermes"] {
        sqlx::query("INSERT INTO devices (device_id,person_id,name,token_hash,agent) VALUES ($1,'p',$1,$1,$1)")
            .bind(agent)
            .execute(store.pool())
            .await
            .unwrap();
    }
    assert!(
        sqlx::query("UPDATE devices SET agent = 'unknown' WHERE device_id = 'd'")
            .execute(store.pool())
            .await
            .is_err()
    );
    let after: Vec<String> =
        sqlx::query_scalar("SELECT memory_id FROM memories ORDER BY memory_id")
            .fetch_all(store.pool())
            .await
            .unwrap();
    assert_eq!(ids, after);
    let details: Vec<String> = sqlx::query_scalar("SELECT detail FROM memories ORDER BY memory_id")
        .fetch_all(store.pool())
        .await
        .unwrap();
    assert_eq!(details, ["", ""]);
    let version: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM schema_version WHERE version='0011_fixes')",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert!(version);
    sqlx::raw_sql(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
}

/// A 0.1.11 database (0001-0027) with rows at the old 80 / 240 limits. 0028 swaps only the two CHECKs:
/// every row stays as it was and valid, and new rows may use 200 / 1000 characters.
#[tokio::test]
async fn test_0028_widens_text_caps_on_populated_db() {
    let Ok(url) = std::env::var("CAIRN_TEST_DATABASE_URL") else {
        assert!(
            std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref() != Ok("1"),
            "database required"
        );
        println!("SKIP (no CAIRN_TEST_DATABASE_URL)");
        return;
    };
    let schema = format!("t_caps_{}", std::process::id());
    let store = Store::connect(&url, &schema).await.expect("connect");
    for sql in [
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
        format!("CREATE SCHEMA {schema}"),
        "CREATE EXTENSION IF NOT EXISTS vector SCHEMA public".to_owned(),
    ] {
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".sql") && name.as_str() < "0028")
        .collect();
    files.sort();
    assert_eq!(files.len(), 27);
    for file in &files {
        let sql = std::fs::read_to_string(dir.join(file)).unwrap();
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
        sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
            .bind(file.trim_end_matches(".sql"))
            .execute(store.pool())
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO accounts (person_id, email, password_hash, is_admin)
         VALUES ('per_old', 'old@example.test', 'x', true)",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let insert = |id: &'static str, title: String, summary: String| {
        sqlx::query(
            "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, evidence_hash, identity_hash, origin, status)
             VALUES ($1, 'per_old', 'personal', 'fact', $2, $3, 'e', $1, 'agent', 'active')",
        )
        .bind(id)
        .bind(title)
        .bind(summary)
    };
    insert("mem_full", "t".repeat(80), "s".repeat(240))
        .execute(store.pool())
        .await
        .unwrap();
    insert("mem_short", "Short title".into(), "A short summary.".into())
        .execute(store.pool())
        .await
        .unwrap();
    let rows = "SELECT memory_id, title, summary, identity_hash, updated_at::text FROM memories ORDER BY memory_id";
    let snapshot = || async {
        sqlx::query_as::<_, (String, String, String, String, String)>(rows)
            .fetch_all(store.pool())
            .await
            .unwrap()
    };
    let before = snapshot().await;
    store.migrate().await.expect("apply 0028");
    assert_eq!(snapshot().await, before, "no row is rewritten");
    let checks: Vec<String> = sqlx::query_scalar(
        "SELECT conname || ' ' || pg_get_constraintdef(oid) FROM pg_constraint
          WHERE conrelid = to_regclass('memories') AND conname IN ('memories_title_check', 'memories_summary_check')
          ORDER BY conname",
    )
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(checks.len(), 2, "{checks:?}");
    assert!(checks[0].contains("<= 1000"), "{checks:?}");
    assert!(checks[1].contains("<= 200"), "{checks:?}");
    let invalid: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_constraint WHERE conrelid = to_regclass('memories') AND NOT convalidated",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(invalid, 0);
    insert("mem_cap", "t".repeat(200), "s".repeat(1000))
        .execute(store.pool())
        .await
        .expect("200 / 1000 fit");
    assert!(
        insert("mem_over", "t".repeat(201), "s".into())
            .execute(store.pool())
            .await
            .is_err()
    );
    assert!(
        insert("mem_over", "t".into(), "s".repeat(1001))
            .execute(store.pool())
            .await
            .is_err()
    );
    store.migrate().await.expect("idempotent");
    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    store.pool().close().await;
}

#[tokio::test]
async fn migration_0034_applies_cleanly() {
    let Ok(url) = std::env::var("CAIRN_TEST_DATABASE_URL") else {
        assert!(
            std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref() != Ok("1"),
            "database required"
        );
        println!("SKIP (no CAIRN_TEST_DATABASE_URL)");
        return;
    };
    let schema = format!(
        "t_a11_{}",
        &cairn_core::id::sha256_hex(&[&cairn_core::id::new_id("t")])[..16]
    );
    let store = Store::connect(&url, &schema).await.expect("connect");
    for sql in [
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
        format!("CREATE SCHEMA {schema}"),
        "CREATE EXTENSION IF NOT EXISTS vector SCHEMA public".to_owned(),
    ] {
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".sql") && name.as_str() < "0034")
        .collect();
    files.sort();
    assert_eq!(files.len(), 33, "{files:?}");
    for file in &files {
        let sql = std::fs::read_to_string(dir.join(file)).unwrap();
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
        sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
            .bind(file.trim_end_matches(".sql"))
            .execute(store.pool())
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO accounts (person_id, email, password_hash)
         VALUES ('p', 'old@example.test', 'x')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, evidence_hash, identity_hash)
         VALUES ('m_old', 'p', 'personal', 'fact', 'Old row', 'Old row summary', 'e', 'i')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    store.migrate().await.expect("0034");
    store.migrate().await.expect("second migrate");
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM schema_version WHERE version = '0034_applies_when'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(receipts, 1);
    let unrestricted: bool =
        sqlx::query_scalar("SELECT applies_when IS NULL FROM memories WHERE memory_id = 'm_old'")
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert!(unrestricted);
    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    store.pool().close().await;
}

const GUARD_0035: &str = "0035 refused: a memory is stale without stale_cause. Set stale_cause to missing or feedback on those rows, then migrate again. Cairn will not invent a cause.";

/// A schema with 0001..0034 applied and recorded, so `migrate` runs only 0035.
async fn database_before_0035(tag: &str) -> Option<(Store, String)> {
    let Ok(url) = std::env::var("CAIRN_TEST_DATABASE_URL") else {
        assert!(
            std::env::var("CAIRN_TEST_REQUIRE_DB").as_deref() != Ok("1"),
            "database required"
        );
        println!("SKIP (no CAIRN_TEST_DATABASE_URL)");
        return None;
    };
    let schema = format!(
        "t_{tag}_{}",
        &cairn_core::id::sha256_hex(&[&cairn_core::id::new_id("t")])[..12]
    );
    let store = Store::connect(&url, &schema).await.expect("connect");
    for sql in [
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
        format!("CREATE SCHEMA {schema}"),
    ] {
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
    }
    // CREATE EXTENSION IF NOT EXISTS still races on pg_extension. The migration lock serializes it.
    let mut tx = store.pool().begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(0x6361_6972_i64)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS vector SCHEMA public")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".sql") && name.as_str() < "0035")
        .collect();
    files.sort();
    assert_eq!(files.len(), 34, "{files:?}");
    for file in &files {
        let sql = std::fs::read_to_string(dir.join(file)).unwrap();
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
        sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
            .bind(file.trim_end_matches(".sql"))
            .execute(store.pool())
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO accounts (person_id, email, password_hash) VALUES ('p', 'old@example.test', 'x')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    Some((store, schema))
}

type Snapshot = (
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    String,
);

async fn memory_snapshot(store: &Store) -> Vec<Snapshot> {
    sqlx::query_as(
        "SELECT memory_id, status, stale_cause, rank, identity_hash,
                created_at::text, updated_at::text, status_changed_at::text
           FROM memories ORDER BY memory_id",
    )
    .fetch_all(store.pool())
    .await
    .unwrap()
}

async fn insert_labelled(
    store: &Store,
    id: &str,
    status: &str,
    cause: Option<&str>,
    rank: &str,
    hash: &str,
) {
    sqlx::query(
        "INSERT INTO memories (
            memory_id, owner_id, scope, kind, title, summary, evidence_hash, identity_hash,
            status, stale_cause, rank, created_at, updated_at, status_changed_at
         ) VALUES (
            $1, 'p', 'personal', 'fact', $2, $3, $4, $4,
            $5, $6, $7, '2020-01-01T00:00:00Z', '2020-01-02T00:00:00Z', '2020-01-03T00:00:00Z'
         )",
    )
    .bind(id)
    .bind(format!("Title {id}"))
    .bind(format!("Summary for {id} stays put"))
    .bind(hash)
    .bind(status)
    .bind(cause)
    .bind(rank)
    .execute(store.pool())
    .await
    .unwrap();
}

async fn drop_schema(store: Store, schema: &str) {
    sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(store.pool())
        .await
        .unwrap();
    store.pool().close().await;
}

#[tokio::test]
async fn migration_0035_relabels_stale_rows_without_rewriting_them() {
    let Some((store, schema)) = database_before_0035("ok").await else {
        return;
    };
    for (id, status, cause, rank, hash) in [
        ("m_fb", "stale", Some("feedback"), "normal", "hash-fb"),
        ("m_ms", "stale", Some("missing"), "normal", "hash-ms"),
        ("m_clean", "active", None, "normal", "hash-clean"),
        ("m_sup", "superseded", None, "normal", "hash-sup"),
        ("m_gone", "forgotten", None, "normal", "hash-gone"),
        ("m_cand", "stale", Some("missing"), "candidate", "hash-cand"),
    ] {
        insert_labelled(&store, id, status, cause, rank, hash).await;
    }
    let before = memory_snapshot(&store).await;
    assert_eq!(before.len(), 6);
    store.migrate().await.expect("0035");
    store.migrate().await.expect("second migrate");
    let after = memory_snapshot(&store).await;
    let mut expected = before.clone();
    for row in &mut expected {
        if row.1 == "stale" {
            row.1 = "active".into();
        }
    }
    assert_eq!(after, expected);
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM schema_version WHERE version = '0035_stale_label'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(receipts, 1);
    let index: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes
          WHERE schemaname = current_schema() AND indexname = 'memories_stale_label_idx'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert!(index.contains("status_changed_at"), "{index}");
    assert!(index.contains("stale_cause"), "{index}");
    let old_index: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_indexes
          WHERE schemaname = current_schema() AND indexname = 'memories_stale_idx'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(old_index, 1);
    drop_schema(store, &schema).await;
}

#[tokio::test]
async fn migration_0035_refuses_a_stale_row_with_no_cause() {
    let Some((store, schema)) = database_before_0035("guard").await else {
        return;
    };
    insert_labelled(&store, "m_null", "stale", None, "normal", "hash-null").await;
    let before = memory_snapshot(&store).await;
    let err = store.migrate().await.expect_err("null cause is refused");
    let text = err.to_string();
    assert!(text.contains(GUARD_0035), "{text}");
    assert_eq!(memory_snapshot(&store).await, before);
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM schema_version WHERE version = '0035_stale_label'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(receipts, 0);
    drop_schema(store, &schema).await;
}

/// D11-UP-3. A null stale cause refuses the whole migration, including a valid sibling.
/// Repairing that cause and migrating again relabels both rows.
#[tokio::test]
async fn migration_0035_retries_after_repairing_the_null_cause() {
    let Some((store, schema)) = database_before_0035("mix").await else {
        return;
    };
    insert_labelled(
        &store,
        "m_ok",
        "stale",
        Some("feedback"),
        "normal",
        "hash-ok",
    )
    .await;
    insert_labelled(&store, "m_null", "stale", None, "normal", "hash-null").await;
    let before = memory_snapshot(&store).await;
    let err = store
        .migrate()
        .await
        .expect_err("a null cause refuses the batch");
    assert!(err.to_string().contains(GUARD_0035), "{err}");
    assert_eq!(
        memory_snapshot(&store).await,
        before,
        "refusal relabeled nothing"
    );
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM schema_version WHERE version = '0035_stale_label'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(receipts, 0);
    sqlx::query(
        "UPDATE memories SET stale_cause = 'missing'
          WHERE memory_id = 'm_null' AND status = 'stale' AND stale_cause IS NULL",
    )
    .execute(store.pool())
    .await
    .unwrap();
    store.migrate().await.expect("retry after the cause is set");
    // Snapshot order is memory_id: m_null, then m_ok. Only status changes in the migration;
    // the repaired cause is the value this test wrote.
    let mut expected = before;
    expected[0].1 = "active".into();
    expected[0].2 = Some("missing".into());
    expected[1].1 = "active".into();
    assert_eq!(memory_snapshot(&store).await, expected);
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM schema_version WHERE version = '0035_stale_label'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(receipts, 1);
    drop_schema(store, &schema).await;
}

#[tokio::test]
async fn sequenced_lifecycle_migration_preserves_pre_upgrade_rows_and_legacy_inserts() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let schema = format!("{}_before", db.store.schema());
    let old = Store::connect(db.url(), &schema).await.unwrap();
    sqlx::raw_sql(&format!("CREATE SCHEMA {schema}"))
        .execute(old.pool())
        .await
        .unwrap();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let mut files: Vec<_> = std::fs::read_dir(path)
        .unwrap()
        .map(|item| item.unwrap().path())
        .collect();
    files.sort();
    for file in files {
        let version = file.file_stem().unwrap().to_str().unwrap();
        if file.extension().is_some_and(|ext| ext == "sql") && version < "0041" {
            sqlx::raw_sql(&std::fs::read_to_string(&file).unwrap())
                .execute(old.pool())
                .await
                .unwrap();
            sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
                .bind(version)
                .execute(old.pool())
                .await
                .unwrap();
        }
    }
    sqlx::raw_sql(
        "INSERT INTO accounts (person_id, email, password_hash, is_admin)
         VALUES ('old', 'old@example.test', 'test', true);
         INSERT INTO sessions (person_id, session_id, ended_at, nudge_asked, nudge_saved)
         VALUES ('old', 'open', NULL, NULL, NULL), ('old', 'ended', '2026-01-01 UTC', true, false);
         INSERT INTO observations (person_id, event_id, session_id, role, source, content, content_hash, expires_at)
         VALUES ('old', 'historic', 'ended', 'user', 'prompt', 'before', 'historic-hash', now() + interval '1 day');
         INSERT INTO jobs (job_id, kind, job_key) VALUES ('pre-upgrade-distill', 'distill', 'old:ended');",
    ).execute(old.pool()).await.unwrap();
    old.migrate().await.unwrap();
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT run_generation = 1 AND close_provenance IS NULL AND ended_at IS NULL FROM sessions WHERE session_id = 'open'"
    ).fetch_one(old.pool()).await.unwrap());
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT run_generation = 1 AND coalesce(close_provenance, 'unknown') = 'unknown'
                  AND ended_at = '2026-01-01 UTC' AND nudge_asked AND NOT nudge_saved
           FROM sessions WHERE session_id = 'ended'"
        )
        .fetch_one(old.pool())
        .await
        .unwrap()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM jobs WHERE job_id = 'pre-upgrade-distill'"
        )
        .fetch_one(old.pool())
        .await
        .unwrap(),
        1
    );
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT observation_order IS NULL FROM observations WHERE event_id = 'historic'"
        )
        .fetch_one(old.pool())
        .await
        .unwrap()
    );
    let assigned: i64 = sqlx::query_scalar(
        "INSERT INTO observations (person_id, event_id, session_id, role, source, content, content_hash, expires_at)
         VALUES ('old', 'legacy', 'open', 'user', 'prompt', 'after', 'legacy-hash', now() + interval '1 day')
         RETURNING observation_order"
    ).fetch_one(old.pool()).await.unwrap();
    assert!(assigned > 0);
    sqlx::raw_sql(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(old.pool())
        .await
        .unwrap();
    old.pool().close().await;
    db.finish().await;
}

/// 0.1.21 data keeps its meaning under 0044, and 0.1.21's own statements still run, so a
/// server can be rolled back after the upgrade.
#[tokio::test]
async fn rule_delivery_migration_keeps_0_1_21_data_and_statements_working() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let schema = format!("{}_before", db.store.schema());
    let old = Store::connect(db.url(), &schema).await.unwrap();
    sqlx::raw_sql(&format!("CREATE SCHEMA {schema}"))
        .execute(old.pool())
        .await
        .unwrap();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let mut files: Vec<_> = std::fs::read_dir(path)
        .unwrap()
        .map(|item| item.unwrap().path())
        .collect();
    files.sort();
    for file in files {
        let version = file.file_stem().unwrap().to_str().unwrap();
        // 0.1.21 ships migrations up to 0040.
        if file.extension().is_some_and(|ext| ext == "sql") && version < "0041" {
            sqlx::raw_sql(&std::fs::read_to_string(&file).unwrap())
                .execute(old.pool())
                .await
                .unwrap();
            sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
                .bind(version)
                .execute(old.pool())
                .await
                .unwrap();
        }
    }
    // 0.1.21's save statement.
    let save = |id: &str, title: &str| {
        format!(
            "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary, reason, fields,
                                   evidence, evidence_count, evidence_hash, identity_hash,
                                   repo, repo_branch, repo_worktree, repo_commit, expires_at, origin, device_id, rank, detail, chat_id_hash, applies_here, applies_when,
                                   status, held_supersedes, held_identity_hash, held_contradicts)
             VALUES ('{id}', 'old', NULL, 'personal', 'rule', '{title}', 'Summary of {id}', 'Reason', '{{}}',
                     '{{}}', 0, 'e-{id}', 'i-{id}', NULL, NULL, NULL, NULL, NULL, 'agent', NULL, 'normal', '', NULL, false, NULL,
                     'active', NULL, NULL, NULL)
             ON CONFLICT (owner_id, scope, (coalesce(project_id, '')), identity_hash) DO NOTHING
             RETURNING memory_id"
        )
    };
    sqlx::raw_sql(
        "INSERT INTO accounts (person_id, email, password_hash, is_admin)
         VALUES ('old', 'old@example.test', 'test', true);
         INSERT INTO sessions (person_id, session_id, rule_recall_after)
         VALUES ('old', 's', now() - interval '1 hour');",
    )
    .execute(old.pool())
    .await
    .unwrap();
    sqlx::raw_sql(&save("mem_before", "Rule saved before"))
        .execute(old.pool())
        .await
        .unwrap();
    old.migrate().await.unwrap();
    let publication = |id: &str| {
        sqlx::query_as::<_, (i64, bool)>(
            "SELECT rule_revision, rule_published_at IS NULL FROM memories WHERE memory_id = $1",
        )
        .bind(id.to_owned())
        .fetch_one(old.pool())
    };
    assert_eq!(publication("mem_before").await.unwrap(), (1, true));

    sqlx::raw_sql(&save("mem_after", "Rule saved after"))
        .execute(old.pool())
        .await
        .unwrap();
    // 0.1.21's poll: the probe, the ledger writes, the cursor and the sweep.
    sqlx::raw_sql(
        "SELECT EXISTS (SELECT 1 FROM sessions s
                         WHERE s.person_id = 'old' AND s.session_id = 's'
                           AND s.rule_recall_after IS NOT NULL
                           AND EXISTS (SELECT 1 FROM memories m
                                        WHERE m.kind = 'rule' AND m.status = 'active'
                                          AND m.created_at > s.rule_recall_after
                                          AND m.rank <> 'candidate' AND m.stale_cause IS NULL
                                          AND NOT EXISTS (SELECT 1 FROM session_shown sh
                                                           WHERE sh.person_id = 'old' AND sh.session_id = 's'
                                                             AND sh.memory_id = m.memory_id)));
         WITH shown AS (
             INSERT INTO session_shown (person_id, session_id, memory_id, source)
             SELECT 'old', 's', id, 'new-rules' FROM unnest(ARRAY['mem_after']) AS id ORDER BY id
             RETURNING memory_id
         )
         INSERT INTO push_usage (person_id, memory_id, pushed)
         SELECT 'old', memory_id, 1 FROM shown ORDER BY memory_id
         ON CONFLICT (person_id, memory_id) DO UPDATE SET pushed = push_usage.pushed + 1;
         INSERT INTO usage (memory_id, shown, last_shown_at) VALUES ('mem_after', 1, now())
         ON CONFLICT (memory_id) DO UPDATE SET shown = usage.shown + 1;
         UPDATE sessions SET rule_recall_after = now() - interval '10 seconds'
          WHERE person_id = 'old' AND session_id = 's';
         UPDATE memories SET status = 'superseded', updated_at = now() WHERE memory_id = 'mem_before';
         DELETE FROM session_shown WHERE shown_at < now() - interval '7 days';",
    )
    .execute(old.pool())
    .await
    .unwrap();
    // Metadata updates publish nothing.
    assert_eq!(publication("mem_before").await.unwrap(), (1, true));
    // An admin rewrite as 0.1.21 issues it publishes the new wording once.
    let rewrite = "UPDATE memories SET title=$2,summary=$3,reason=$4,fields=$5,embedding=NULL,updated_at=now()
                    WHERE memory_id=$1";
    for _same_text_again in 0..2 {
        sqlx::query(rewrite)
            .bind("mem_after")
            .bind("Rule reworded after")
            .bind("New summary")
            .bind("Reason")
            .bind(serde_json::json!({}))
            .execute(old.pool())
            .await
            .unwrap();
    }
    assert_eq!(publication("mem_after").await.unwrap(), (2, false));
    let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM rule_deliveries")
        .fetch_one(old.pool())
        .await
        .unwrap();
    assert_eq!(receipts, 0);
    sqlx::raw_sql(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(old.pool())
        .await
        .unwrap();
    old.pool().close().await;
    db.finish().await;
}

/// A store can already hold a token that is too long for an index key. 0048 must still run.
#[tokio::test]
async fn code_name_migration_runs_over_a_stored_long_token() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let schema = format!("{}_before", db.store.schema());
    let old = Store::connect(db.url(), &schema).await.unwrap();
    sqlx::raw_sql(&format!("CREATE SCHEMA {schema}"))
        .execute(old.pool())
        .await
        .unwrap();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let mut files: Vec<_> = std::fs::read_dir(path)
        .unwrap()
        .map(|item| item.unwrap().path())
        .collect();
    files.sort();
    for file in files {
        let version = file.file_stem().unwrap().to_str().unwrap();
        if file.extension().is_some_and(|ext| ext == "sql") && version < "0048" {
            sqlx::raw_sql(&std::fs::read_to_string(&file).unwrap())
                .execute(old.pool())
                .await
                .unwrap();
            sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
                .bind(version)
                .execute(old.pool())
                .await
                .unwrap();
        }
    }
    sqlx::raw_sql(
        "INSERT INTO accounts (person_id, email, password_hash)
         VALUES ('old', 'old@example.test', 'test')",
    )
    .execute(old.pool())
    .await
    .unwrap();
    // 4,000 characters of hashes in two cases: one token that does not compress.
    let token: String = (0..63)
        .map(|i| {
            let hex = cairn_core::id::sha256_hex(&[&i.to_string()]);
            let (low, high) = hex.split_at(32);
            format!("{low}{}", high.to_ascii_uppercase())
        })
        .collect();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, detail,
                               evidence_hash, identity_hash)
         VALUES ('long', 'old', 'personal', 'note', 'Long token', 'Stored before 0048', $1,
                 'long', 'long')",
    )
    .bind(&token)
    .execute(old.pool())
    .await
    .unwrap();

    old.migrate()
        .await
        .expect("0048 runs over the stored token");

    let stored: String = sqlx::query_scalar("SELECT detail FROM memories WHERE memory_id = 'long'")
        .fetch_one(old.pool())
        .await
        .unwrap();
    assert_eq!(stored, token);
    sqlx::raw_sql(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(db.store.pool())
        .await
        .unwrap();
    old.pool().close().await;
    db.finish().await;
}
