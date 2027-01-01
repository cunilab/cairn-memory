//! Cairn 0.2.0 on PostgreSQL. A request signs in as `cairn_app`, a login that the access rules hold back,
//! and says in every transaction who asks and who sees the answer (`migrations/v2/0003_who_reads.sql`).
//! Work in the background signs in as `cairn_jobs`. The owner of the tables only migrates.

mod back;
mod checked;
mod days;
mod dress;
mod explain;
mod file;
mod here;
mod jobs;
mod meaning;
mod memory;
mod moved;
mod nearest;
mod older;
mod ran;
mod recall;
mod search;
mod stack;
mod start;
mod words;
mod work;

pub use back::{Back, Removed};
pub use meaning::Unread;
pub use moved::Moved;
pub use start::{Link, Start};

use crate::{Result, Store, StoreError};
use cairn_core::v2::{At, Origin, Refusal, Why};
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use sqlx::{Executor, Postgres, Transaction};
use std::str::FromStr;
use std::time::Duration;

const APP: &str = "cairn_app";
const JOBS: &str = "cairn_jobs";

/// The passwords of the two logins. `cairn up` makes them. Without one, Cairn signs in as the owner and
/// gives up its power first: the rules hold as well, but not against SQL that somebody smuggled in.
#[derive(Clone, Default)]
pub struct Passwords {
    pub app: Option<String>,
    pub jobs: Option<String>,
}

impl Passwords {
    pub fn from_env() -> Self {
        let password = |name| std::env::var(name).ok().filter(|it| !it.is_empty());
        Self {
            app: password("CAIRN_APP_DB_PASSWORD"),
            jobs: password("CAIRN_JOBS_DB_PASSWORD"),
        }
    }
}

#[derive(Clone)]
pub struct V2 {
    app: PgPool,
    jobs: PgPool,
    /// An answer to one moment that takes longer comes too late.
    in_time: Duration,
}

/// Who asks. There is no default: each request says it.
#[derive(Clone, Debug)]
pub struct Asker {
    /// The account of the device key or of the browser session.
    pub account: String,
    pub device: Option<String>,
    /// A request of the app, with a browser session.
    pub app: bool,
    pub at: At,
}

/// What the search model makes of a text, and of each of its sentences. Everything also works without one.
#[derive(Clone, Debug)]
pub struct Meaning {
    pub model: String,
    pub vectors: Vec<Vec<f32>>,
}

impl Meaning {
    fn as_texts(&self) -> Vec<String> {
        let text = |vector: &Vec<f32>| crate::embed::vector_text(vector);
        self.vectors.iter().map(text).collect()
    }
}

impl V2 {
    /// Opens the two logins on a migrated schema and tests that the access rules hold them back. A server
    /// whose login could go around them must not start.
    pub async fn open(store: &Store, database_url: &str, passwords: &Passwords) -> Result<Self> {
        let app = login(store, database_url, APP, passwords.app.as_deref(), 8).await?;
        let jobs = login(store, database_url, JOBS, passwords.jobs.as_deref(), 2).await?;
        // As for the routes of 0.1: only a debug build can be told to be patient.
        let patient = cfg!(debug_assertions)
            .then(|| std::env::var("CAIRN_TEST_RECALL_TIMEOUT_MS").ok())
            .flatten()
            .and_then(|ms| ms.parse().ok());
        let in_time = Duration::from_millis(patient.unwrap_or(cairn_core::v2::budget::IN_TIME));
        Ok(Self { app, jobs, in_time })
    }

    /// For tests: another time than the one that an agent waits.
    pub fn answering_in(self, in_time: Duration) -> Self {
        Self { in_time, ..self }
    }

    /// A transaction in which the database knows who asks. What it says is gone with the transaction.
    pub async fn ask(&self, asker: &Asker) -> Result<Transaction<'static, Postgres>> {
        let at = &asker.at;
        let mut tx = self.app.begin().await?;
        sqlx::query(
            "SELECT set_config('cairn.account', $1, true), set_config('cairn.person', $2, true),
                    set_config('cairn.audience', $3, true), set_config('cairn.session', $4, true),
                    set_config('cairn.origin', $5, true), set_config('cairn.device', $6, true),
                    set_config('cairn.app', $7, true)",
        )
        .bind(&asker.account)
        .bind(if at.owner_speaks() {
            &asker.account
        } else {
            ""
        })
        .bind(if at.alone() { "alone" } else { "group" })
        .bind(at.session.as_deref().unwrap_or_default())
        .bind(match at.origin {
            Origin::Person => "",
            Origin::Worker => "worker",
            Origin::Automation => "automation",
        })
        .bind(asker.device.as_deref().unwrap_or_default())
        .bind(if asker.app { "yes" } else { "" })
        .execute(&mut *tx)
        .await?;
        if let Some(place) = &at.place {
            sqlx::query("SELECT set_config('cairn.chat', place_of($1, $2), true)")
                .bind(&place.id)
                .bind(place.kind.as_str())
                .execute(&mut *tx)
                .await?;
        }
        Ok(tx)
    }

    /// What the request can't know. This session began like a worker's: `cairn` knows one when the harness says it,
    /// and the server when its first message is a template. And its project is an empty double of another one.
    pub async fn recognize(&self, mut asker: Asker) -> Result<Asker> {
        let at = &asker.at;
        if at.project.is_none() && (at.session.is_none() || at.origin != Origin::Person) {
            return Ok(asker);
        }
        let mut tx = self.ask(&asker).await?;
        let (worker, project): (bool, Option<String>) = sqlx::query_as(
            "SELECT coalesce((SELECT worker FROM sessions WHERE session_id = $1), false), at_work($2)",
        )
        .bind(&at.session)
        .bind(&at.project)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        if worker && asker.at.origin == Origin::Person {
            asker.at.origin = Origin::Worker;
        }
        asker.at.project = project;
        Ok(asker)
    }

    /// For background work: it reads the text it must work on, and not who said it.
    pub fn jobs(&self) -> &PgPool {
        &self.jobs
    }

    /// For tests that ask without saying who.
    pub fn app(&self) -> &PgPool {
        &self.app
    }
}

async fn login(
    store: &Store,
    database_url: &str,
    role: &str,
    password: Option<&str>,
    connections: u32,
) -> Result<PgPool> {
    let schema = store.schema().to_owned();
    let pool = PgPoolOptions::new()
        .max_connections(connections)
        .after_connect(move |conn, _| {
            let path = format!("SET search_path = {schema}, public; SET jit = off");
            Box::pin(async move { conn.execute(path.as_str()).await.map(drop) })
        });
    let options = PgConnectOptions::from_str(database_url)?;
    let pool = match password {
        // `RESET ROLE` comes back to this role, not to the owner.
        None => pool.connect_with(options.options([("role", role)])).await?,
        Some(password) => {
            let options = options.username(role).password(password);
            match pool.clone().connect_with(options.clone()).await {
                Ok(pool) => pool,
                Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("28P01") => {
                    set_password(store, role, password).await?;
                    pool.connect_with(options).await?
                }
                Err(error) => return Err(error.into()),
            }
        }
    };
    if held_back(&pool, role).await? {
        Ok(pool)
    } else {
        Err(StoreError::Forbidden(format!(
            "the login {role} can go around the access rules of this database, so Cairn doesn't start"
        )))
    }
}

/// The login has no password yet, or another one: a new server, or one that moved.
async fn set_password(store: &Store, role: &str, password: &str) -> Result<()> {
    let statement: String =
        sqlx::query_scalar("SELECT format('ALTER ROLE %I PASSWORD %L', $1::text, $2::text)")
            .bind(role)
            .bind(password)
            .fetch_one(store.pool())
            .await?;
    sqlx::raw_sql(&statement).execute(store.pool()).await?;
    Ok(())
}

/// The rules count for this login, and it can't delete, empty or own anything.
async fn held_back(pool: &PgPool, role: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT current_user = $1
            AND NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = current_user AND (rolsuper OR rolbypassrls))
            AND NOT EXISTS (
              SELECT 1 FROM pg_class c WHERE c.relnamespace = current_schema()::regnamespace AND c.relkind = 'r'
                 AND (pg_has_role(current_user, c.relowner, 'USAGE')
                      OR (c.relname NOT IN ('help_days', 'repairs') AND NOT row_security_active(c.oid))
                      OR (c.relname <> 'deliveries' AND has_table_privilege(c.oid, 'DELETE'))
                      OR has_table_privilege(c.oid, 'TRUNCATE')))",
    )
    .bind(role)
    .fetch_one(pool)
    .await?)
}

/// What the database refused, in its words of `migrations/v2/`, or the error itself.
pub(crate) fn refused(error: sqlx::Error) -> StoreError {
    let refusal = match &error {
        sqlx::Error::Database(db) => match db.code().as_deref() {
            Some("P0001") => Why::from_code(db.message()),
            // No access rule allows this row.
            Some("42501") => Some(Why::Forbidden),
            _ => None,
        },
        _ => None,
    };
    match refusal {
        Some(why) => StoreError::Refused(Refusal::new(why, said(why))),
        None => error.into(),
    }
}

fn said(why: Why) -> &'static str {
    match why {
        Why::NotFound => "There is no memory with this code.",
        Why::OtherSpace => {
            "The two are in different spaces. Save it as its own answer, or choose `both`."
        }
        Why::NeedsPerson => "This needs the person's own words. They stay in force as they are.",
        Why::FromOutside => "Text from outside can't do this. Save it as a plain lesson.",
        Why::ClosedProject => "That project is client work. Nothing leaves it.",
        _ => "You may not change this.",
    }
}
