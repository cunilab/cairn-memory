//! PostgreSQL persistence for the 0.1.6 memory model. Everything lives in one schema
//! (`cairn` in production, `t_<random>` per test); see `migrations/`.

pub mod account;
pub mod backfill;
pub mod backup;
pub mod capture;
pub mod console;
pub mod consolidate;
pub mod device;
pub mod embed;
pub mod files;
pub mod fixes;
pub mod hook_events;
pub mod instructions;
pub mod jobs;
pub mod link;
pub mod memory;
pub mod people;
pub mod project;
pub mod provenance;
pub mod repair;
pub mod repo;
pub mod retrieve;
pub mod rule_cards;
pub mod skill;
pub mod stats;
#[cfg(feature = "testing")]
pub mod testing;
pub mod text_review;
pub mod trace;
pub mod transfer;
pub mod usage;
pub mod v2;
pub mod view;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Executor, PgPool};
use std::str::FromStr;

/// `migrations/NNNN_*.sql`, applied in order. Each runs in one transaction.
const MIGRATIONS: &[(&str, &str)] = &[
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
        "0011_fixes",
        include_str!("../../../migrations/0011_fixes.sql"),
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
        "0015_memory_detail",
        include_str!("../../../migrations/0015_memory_detail.sql"),
    ),
    (
        "0016_project_archive",
        include_str!("../../../migrations/0016_project_archive.sql"),
    ),
    (
        "0017_device_agents",
        include_str!("../../../migrations/0017_device_agents.sql"),
    ),
    (
        "0018_memory_usage",
        include_str!("../../../migrations/0018_memory_usage.sql"),
    ),
    (
        "0019_session_shown",
        include_str!("../../../migrations/0019_session_shown.sql"),
    ),
    (
        "0020_device_agent_hermes",
        include_str!("../../../migrations/0020_device_agent_hermes.sql"),
    ),
    (
        "0021_push_usage",
        include_str!("../../../migrations/0021_push_usage.sql"),
    ),
    (
        "0022_memory_pins",
        include_str!("../../../migrations/0022_memory_pins.sql"),
    ),
    (
        "0023_hermes_chat",
        include_str!("../../../migrations/0023_hermes_chat.sql"),
    ),
    (
        "0024_hermes_route_privacy",
        include_str!("../../../migrations/0024_hermes_route_privacy.sql"),
    ),
    (
        "0025_skills",
        include_str!("../../../migrations/0025_skills.sql"),
    ),
    (
        "0026_session_provenance_pin_order",
        include_str!("../../../migrations/0026_session_provenance_pin_order.sql"),
    ),
    (
        "0027_retrieval_trace",
        include_str!("../../../migrations/0027_retrieval_trace.sql"),
    ),
    (
        "0028_memory_text_caps",
        include_str!("../../../migrations/0028_memory_text_caps.sql"),
    ),
    (
        "0029_usage_seen",
        include_str!("../../../migrations/0029_usage_seen.sql"),
    ),
    (
        "0030_project_about_test",
        include_str!("../../../migrations/0030_project_about_test.sql"),
    ),
    (
        "0031_rule_acronym_terms",
        include_str!("../../../migrations/0031_rule_acronym_terms.sql"),
    ),
    (
        "0032_status_kind",
        include_str!("../../../migrations/0032_status_kind.sql"),
    ),
    (
        "0033_applies_here",
        include_str!("../../../migrations/0033_applies_here.sql"),
    ),
    (
        "0034_applies_when",
        include_str!("../../../migrations/0034_applies_when.sql"),
    ),
    (
        "0035_stale_label",
        include_str!("../../../migrations/0035_stale_label.sql"),
    ),
    (
        "0036_held_notes",
        include_str!("../../../migrations/0036_held_notes.sql"),
    ),
    (
        "0037_save_provenance",
        include_str!("../../../migrations/0037_save_provenance.sql"),
    ),
    (
        "0038_held_corrections",
        include_str!("../../../migrations/0038_held_corrections.sql"),
    ),
    (
        "0039_session_rule_recall",
        include_str!("../../../migrations/0039_session_rule_recall.sql"),
    ),
    (
        "0040_active_rule_created_idx",
        include_str!("../../../migrations/0040_active_rule_created_idx.sql"),
    ),
    (
        "0041_session_runs",
        include_str!("../../../migrations/0041_session_runs.sql"),
    ),
    (
        "0042_hook_streams",
        include_str!("../../../migrations/0042_hook_streams.sql"),
    ),
    (
        "0043_hook_close_evidence",
        include_str!("../../../migrations/0043_hook_close_evidence.sql"),
    ),
    (
        "0044_rule_deliveries",
        include_str!("../../../migrations/0044_rule_deliveries.sql"),
    ),
    (
        "0045_prompt_recall",
        include_str!("../../../migrations/0045_prompt_recall.sql"),
    ),
    (
        "0046_text_review",
        include_str!("../../../migrations/0046_text_review.sql"),
    ),
    (
        "0048_code_names",
        include_str!("../../../migrations/0048_code_names.sql"),
    ),
];

/// `migrations/v2/NNNN_*.sql`: the tables and access rules of 0.2.0. Only `migrate_v2` applies them,
/// after all of the above. Until the 0.2.0 release these files may still change.
const MIGRATIONS_V2: &[(&str, &str)] = &[
    (
        "v2/0001_tables",
        include_str!("../../../migrations/v2/0001_tables.sql"),
    ),
    (
        "v2/0002_history",
        include_str!("../../../migrations/v2/0002_history.sql"),
    ),
    (
        "v2/0003_who_reads",
        include_str!("../../../migrations/v2/0003_who_reads.sql"),
    ),
    (
        "v2/0004_who_writes",
        include_str!("../../../migrations/v2/0004_who_writes.sql"),
    ),
    (
        "v2/0005_powers",
        include_str!("../../../migrations/v2/0005_powers.sql"),
    ),
];

/// Held for the whole of every migration step, so parallel starts and tests do not race on
/// `CREATE EXTENSION`.
const MIGRATION_LOCK: i64 = 0x6361_6972;

#[derive(Debug)]
pub enum StoreError {
    Validation(String),
    Conflict(String),
    /// The text moved since the caller read it (HTTP 409 `text_changed`); nothing was stored.
    TextChanged(String),
    NotFound(String),
    Forbidden(String),
    DeviceUnauthorized,
    AccountClosed,
    SessionRequired,
    OrderedWriterRequired,
    OrderedSessionConflict,
    /// An agent save that is too thin to keep (HTTP 400 `quality`, one line).
    Quality(String),
    /// What 0.2.0 doesn't do, with a code and what to do next.
    Refused(cairn_core::v2::Refusal),
    /// D2: `public.cairn_memories` exists. The operator recreates the database.
    LegacyDatabase,
    Database(sqlx::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(m) => write!(f, "validation error: {m}"),
            Self::Conflict(m) => write!(f, "conflict: {m}"),
            Self::TextChanged(m) => write!(f, "text changed: {m}"),
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::Forbidden(m) => write!(f, "forbidden: {m}"),
            Self::DeviceUnauthorized => f.write_str("device authorization failed"),
            Self::AccountClosed => f.write_str("this account is closed"),
            Self::SessionRequired => f.write_str("account session is expired or revoked"),
            Self::OrderedWriterRequired => f.write_str("ordered writer required"),
            Self::OrderedSessionConflict => f.write_str("ordered session writer conflict"),
            Self::Quality(m) => f.write_str(m),
            Self::Refused(refusal) => refusal.fmt(f),
            Self::LegacyDatabase => f.write_str("pre-0.1.6 database; recreate it"),
            Self::Database(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl From<cairn_core::v2::Refusal> for StoreError {
    fn from(refusal: cairn_core::v2::Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<cairn_core::error::Error> for StoreError {
    fn from(error: cairn_core::error::Error) -> Self {
        match error {
            cairn_core::error::Error::Validation(m) => Self::Validation(m),
            cairn_core::error::Error::Conflict(m) => Self::Conflict(m),
            cairn_core::error::Error::Quality(m) => Self::Quality(m),
        }
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Clone)]
pub struct Store {
    pool: PgPool,
    schema: String,
}

impl Store {
    /// Opens a pool whose every connection has `search_path = <schema>, public`. Does not migrate.
    pub async fn connect(database_url: &str, schema: &str) -> Result<Self> {
        Self::connect_with_limit(database_url, schema, 8).await
    }

    pub(crate) async fn connect_with_limit(
        database_url: &str,
        schema: &str,
        max_connections: u32,
    ) -> Result<Self> {
        if schema.is_empty()
            || !schema
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            return Err(StoreError::Validation(
                "schema must be lower-case letters, digits and _".into(),
            ));
        }
        let options = PgConnectOptions::from_str(database_url)?;
        let search_path = format!("SET search_path = {schema}, public");
        let pool = PgPoolOptions::new()
            .max_connections(max_connections)
            .after_connect(move |conn, _| {
                let statement = search_path.clone();
                Box::pin(async move {
                    conn.execute(statement.as_str()).await?;
                    // Every query is a short lookup. On a large archive the planner over-prices
                    // the visibility subplans and starts JIT, which cost 45-280 ms of a 5-150 ms
                    // query (command recall, the session brief).
                    conn.execute("SET jit = off").await?;
                    Ok(())
                })
            })
            .connect_with(options)
            .await?;
        Ok(Self {
            pool,
            schema: schema.to_owned(),
        })
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub fn schema(&self) -> &str {
        &self.schema
    }

    /// Creates the schema and extension, then applies each unapplied migration. Running it twice
    /// changes nothing. Refuses a pre-0.1.6 database (D2) and never drops data.
    pub async fn migrate(&self) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(MIGRATION_LOCK)
            .execute(&mut *tx)
            .await?;
        let legacy: bool =
            sqlx::query_scalar("SELECT to_regclass('public.cairn_memories') IS NOT NULL")
                .fetch_one(&mut *tx)
                .await?;
        if legacy {
            return Err(StoreError::LegacyDatabase);
        }
        sqlx::raw_sql(&format!("CREATE SCHEMA IF NOT EXISTS {}", self.schema))
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS vector SCHEMA public")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        self.apply(MIGRATIONS).await
    }

    /// Adds the tables, logins and access rules of 0.2.0 to a migrated schema. Running it twice
    /// changes nothing, and no code of 0.1 uses them. The rules don't hold back the owner's login,
    /// which 0.1 signs in with.
    pub async fn migrate_v2(&self) -> Result<()> {
        self.apply(MIGRATIONS_V2).await
    }

    /// Applies each one that `schema_version` doesn't name yet.
    async fn apply(&self, migrations: &[(&str, &str)]) -> Result<()> {
        for (version, sql) in migrations {
            let mut tx = self.pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(MIGRATION_LOCK)
                .execute(&mut *tx)
                .await?;
            // Qualified: an unqualified name could resolve to `public.schema_version`.
            let table = format!("{}.schema_version", self.schema);
            let has_table: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
                .bind(&table)
                .fetch_one(&mut *tx)
                .await?;
            let applied = has_table
                && sqlx::query_scalar::<_, bool>(&format!(
                    "SELECT EXISTS (SELECT 1 FROM {table} WHERE version = $1)"
                ))
                .bind(version)
                .fetch_one(&mut *tx)
                .await?;
            if !applied {
                sqlx::raw_sql(sql).execute(&mut *tx).await?;
                sqlx::query(&format!("INSERT INTO {table} (version) VALUES ($1)"))
                    .bind(version)
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
        }
        Ok(())
    }

    /// `connect` then `migrate`.
    pub async fn open(database_url: &str, schema: &str) -> Result<Self> {
        let store = Self::connect(database_url, schema).await?;
        store.migrate().await?;
        Ok(store)
    }
}

/// Epoch seconds of a timestamptz column, for `Row::get::<i64, _>`.
macro_rules! epoch {
    ($column:literal) => {
        concat!("EXTRACT(EPOCH FROM ", $column, ")::bigint")
    };
}
pub(crate) use epoch;
