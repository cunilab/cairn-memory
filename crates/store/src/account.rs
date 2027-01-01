use crate::{Result, Store, StoreError, epoch};
use cairn_core::account::{
    AUTH_SESSION_SECONDS, Account, AccountStatus, AuditEvent, SYSTEM_ACTIONS, hash_password,
    hash_token, normalize_email, random_token, validate_password, verify_password,
};
use cairn_core::id::{new_id, now_seconds};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

/// Verified against when there is no account, so every login does one Argon2 verify.
static DUMMY_HASH: OnceLock<String> = OnceLock::new();

/// One Argon2 verify on every path; true only for a stored hash that matches.
fn check_password(stored: Option<&str>, given: &str) -> bool {
    let hash = stored.unwrap_or_else(|| {
        DUMMY_HASH.get_or_init(|| hash_password("cairn-timing-dummy").expect("argon2"))
    });
    verify_password(given, hash) && stored.is_some()
}

/// Which side of the audit log a reader wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditActor {
    /// What Cairn did on its own.
    System,
    /// What a person or their devices did.
    Person,
}

#[derive(Clone, Debug, Default)]
pub struct AuditQuery {
    /// 1..=200, default 50.
    pub limit: Option<i64>,
    /// Epoch seconds; with `before_id`, the row it names is the last one already seen.
    pub before: Option<i64>,
    pub before_id: Option<String>,
    /// Rows to skip, for numbered pages; `before` is the cursor alternative.
    pub offset: Option<i64>,
    pub actor: Option<AuditActor>,
    /// Exact action names; empty means all.
    pub types: Vec<String>,
    /// Case-insensitive text; keeps events whose action, subject or device name contains it.
    pub text: Option<String>,
    /// Actions that also match `text` (the console's labels for an action differ from its name).
    pub text_actions: Vec<String>,
}

/// A web console login: the bearer token is shown once and stored hashed.
#[derive(Clone, Debug)]
pub struct AuthSession {
    pub account: Account,
    pub token: String,
    pub expires_at: i64,
}

const ACCOUNT_COLUMNS: &str =
    "person_id, email, is_admin, status, EXTRACT(EPOCH FROM created_at)::bigint AS created_at";

pub(crate) fn account_from_row(row: &PgRow) -> Result<Account> {
    Ok(Account {
        person_id: row.try_get("person_id")?,
        email: row.try_get("email")?,
        is_admin: row.try_get("is_admin")?,
        status: if row.try_get::<String, _>("status")? == "disabled" {
            AccountStatus::Disabled
        } else {
            AccountStatus::Active
        },
        created_at: row.try_get("created_at")?,
    })
}

/// The `text` filter as a LIKE pattern, `%`, `_` and `\` taken literally.
fn like_pattern(query: &AuditQuery) -> Option<String> {
    let text = query.text.as_deref()?.trim();
    (!text.is_empty()).then(|| {
        let escaped = text
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        format!("%{escaped}%")
    })
}

/// The text condition over `a` and the joined device `d`; `pattern` and `actions` are placeholders.
fn text_clause(pattern: &str, actions: &str) -> String {
    format!(
        "AND ({pattern}::text IS NULL OR a.action = ANY({actions}) OR replace(a.action, '_', ' ') ILIKE {pattern}
              OR a.subject_id ILIKE {pattern} OR d.name ILIKE {pattern})"
    )
}

impl Store {
    /// The first account becomes the admin. A second bootstrap is refused.
    pub async fn bootstrap(&self, email: &str, password: &str) -> Result<AuthSession> {
        let mut tx = self.pool.begin().await?;
        let session = first_account(&mut tx, email, password).await?;
        tx.commit().await?;
        Ok(session)
    }

    /// False until the first account exists; the web console then offers first-account setup.
    pub async fn has_accounts(&self) -> Result<bool> {
        Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts)")
            .fetch_one(&self.pool)
            .await?)
    }

    /// A normal account. The caller (the server) decides that only an admin may call this.
    pub async fn register(&self, email: &str, password: &str) -> Result<Account> {
        self.register_account(email, password, false).await
    }

    /// Register from the admin console, where it is safe to explain a closed email conflict.
    pub async fn admin_register(&self, email: &str, password: &str) -> Result<Account> {
        self.register_account(email, password, true).await
    }

    async fn register_account(&self, email: &str, password: &str, admin: bool) -> Result<Account> {
        let email = normalize_email(email)?;
        validate_password(password)?;
        let hash = hash_password(password)?;
        let mut tx = self.pool.begin().await?;
        if !sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM accounts)")
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(StoreError::Validation(
                "account bootstrap has not completed".into(),
            ));
        }
        let account = match insert_account(&mut tx, &email, &hash, false).await? {
            Some(account) => account,
            None if admin => {
                let closed = sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS (SELECT 1 FROM accounts WHERE email = $1 AND status = 'disabled' AND person_id <> $2)",
                )
                .bind(&email)
                .bind(crate::consolidate::SYSTEM_OWNER)
                .fetch_one(&mut *tx)
                .await?;
                return Err(if closed {
                    StoreError::Conflict(
                        "an account with this email already exists and is closed".into(),
                    )
                } else {
                    email_registered()
                });
            }
            None => return Err(email_registered()),
        };
        tx.commit().await?;
        Ok(account)
    }

    /// The same work for an unknown email, a disabled account and a wrong password: one Argon2
    /// verify, then one error, so neither the answer nor its time says which it was.
    pub async fn login(&self, email: &str, password: &str) -> Result<AuthSession> {
        let invalid = || StoreError::Forbidden("invalid email or password".into());
        let Ok(email) = normalize_email(email) else {
            check_password(None, password);
            return Err(invalid());
        };
        let row = sqlx::query(&format!(
            "SELECT {ACCOUNT_COLUMNS}, password_hash FROM accounts WHERE email = $1"
        ))
        .bind(&email)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            check_password(None, password);
            return Err(invalid());
        };
        let account = account_from_row(&row)?;
        let stored: String = row.try_get("password_hash")?;
        if !check_password(Some(&stored), password) || account.status != AccountStatus::Active {
            return Err(invalid());
        }
        let mut tx = self.pool.begin().await?;
        // Serialize issuance with close and password reset, without holding a lock for Argon2.
        let current: Option<(String, String)> = sqlx::query_as(
            "SELECT status, password_hash FROM accounts WHERE person_id = $1 FOR NO KEY UPDATE",
        )
        .bind(&account.person_id)
        .fetch_optional(&mut *tx)
        .await?;
        if !current.is_some_and(|(status, hash)| status == "active" && hash == stored) {
            return Err(invalid());
        }
        let session = issue_session(&mut tx, account).await?;
        tx.commit().await?;
        Ok(session)
    }

    /// The account behind an unexpired, unrevoked web token.
    pub async fn session_account(&self, token: &str) -> Result<Account> {
        let row = sqlx::query(&format!(
            "SELECT a.person_id, a.email, a.is_admin, a.status, {} AS created_at
             FROM web_sessions s JOIN accounts a USING (person_id)
             WHERE s.token_hash = $1 AND s.revoked_at IS NULL AND s.expires_at > now()
               AND a.status = 'active'",
            epoch!("a.created_at")
        ))
        .bind(hash_token(token))
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(row) => account_from_row(&row),
            None => Err(StoreError::Forbidden("invalid or expired session".into())),
        }
    }

    pub async fn logout(&self, token: &str) -> Result<()> {
        sqlx::query("UPDATE web_sessions SET revoked_at = now() WHERE token_hash = $1 AND revoked_at IS NULL")
            .bind(hash_token(token))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Own password change. All web sessions are revoked, and the caller logs in again.
    pub async fn change_password(&self, person_id: &str, current: &str, new: &str) -> Result<()> {
        validate_password(new)?;
        let stored: Option<String> =
            sqlx::query_scalar("SELECT password_hash FROM accounts WHERE person_id = $1")
                .bind(person_id)
                .fetch_optional(&self.pool)
                .await?;
        if !check_password(stored.as_deref(), current) {
            return Err(StoreError::Forbidden("current password is wrong".into()));
        }
        self.set_password(person_id, new).await
    }

    /// Admin reset of another account's password.
    pub async fn admin_set_password(&self, person_id: &str, new: &str) -> Result<()> {
        validate_password(new)?;
        self.set_password(person_id, new).await
    }

    async fn set_password(&self, person_id: &str, new: &str) -> Result<()> {
        let hash = hash_password(new)?;
        let mut tx = self.pool.begin().await?;
        let updated = sqlx::query(
            "UPDATE accounts SET password_hash = $2 WHERE person_id = $1 AND person_id <> $3",
        )
        .bind(person_id)
        .bind(hash)
        .bind(crate::consolidate::SYSTEM_OWNER)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(StoreError::NotFound("account".into()));
        }
        revoke_sessions(&mut tx, person_id).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn close_account(&self, admin_id: &str, person_id: &str) -> Result<Account> {
        self.set_account_status(admin_id, person_id, AccountStatus::Disabled, false)
            .await
    }

    pub async fn open_account(
        &self,
        admin_id: &str,
        person_id: &str,
        disconnect_devices: bool,
    ) -> Result<Account> {
        self.set_account_status(
            admin_id,
            person_id,
            AccountStatus::Active,
            disconnect_devices,
        )
        .await
    }

    async fn set_account_status(
        &self,
        admin_id: &str,
        person_id: &str,
        status: AccountStatus,
        disconnect_devices: bool,
    ) -> Result<Account> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(&format!(
            "SELECT {ACCOUNT_COLUMNS} FROM accounts
             WHERE person_id = $1 AND person_id <> $2 FOR NO KEY UPDATE"
        ))
        .bind(person_id)
        .bind(crate::consolidate::SYSTEM_OWNER)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound("account".into()))?;
        let mut account = account_from_row(&row)?;
        if status == AccountStatus::Disabled && (account.is_admin || person_id == admin_id) {
            return Err(StoreError::Forbidden(
                "the admin account cannot be closed".into(),
            ));
        }
        // Done even when the account is already open: the dialog that asked for it may be older
        // than the account's state, and the admin must be able to rely on it.
        let disconnected = if disconnect_devices {
            sqlx::query(
                "UPDATE devices SET status = 'revoked' WHERE person_id = $1 AND status = 'active'",
            )
            .bind(person_id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
        } else {
            0
        };
        let changed = account.status != status;
        if changed {
            // Opening a previously disabled row must not restore any old web sessions.
            revoke_sessions(&mut tx, person_id).await?;
            sqlx::query("UPDATE accounts SET status = $2 WHERE person_id = $1")
                .bind(person_id)
                .bind(status.as_str())
                .execute(&mut *tx)
                .await?;
            account.status = status;
        }
        let action = match status {
            AccountStatus::Disabled if changed => Some("account_closed"),
            AccountStatus::Active if changed => Some("account_reopened"),
            AccountStatus::Active if disconnect_devices => Some("account_devices_disconnected"),
            _ => None,
        };
        if let Some(action) = action {
            let metadata = match status {
                AccountStatus::Disabled => serde_json::json!({}),
                AccountStatus::Active => serde_json::json!({
                    "disconnect_devices": disconnect_devices,
                    "disconnected_devices": disconnected,
                }),
            };
            audit_tx(&mut tx, admin_id, None, action, Some(person_id), metadata).await?;
        }
        tx.commit().await?;
        Ok(account)
    }

    pub async fn list_accounts(&self) -> Result<Vec<Account>> {
        let rows = sqlx::query(&format!(
            "SELECT {ACCOUNT_COLUMNS} FROM accounts WHERE person_id <> '{}' ORDER BY created_at, person_id",
            crate::consolidate::SYSTEM_OWNER
        ))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(account_from_row).collect()
    }

    pub async fn record_audit(
        &self,
        person_id: &str,
        device_id: Option<&str>,
        action: &str,
        subject_id: Option<&str>,
        metadata: serde_json::Value,
    ) -> Result<()> {
        let mut conn = self.pool.acquire().await?;
        audit_tx(
            &mut conn, person_id, device_id, action, subject_id, metadata,
        )
        .await
    }

    /// Newest first, `limit` rows. The next page is the rows before the last one returned
    /// (`before` and `before_id`). Titles are resolved for the memories the person may still see.
    pub async fn list_audit(&self, person_id: &str, query: &AuditQuery) -> Result<Vec<AuditEvent>> {
        let actor = match query.actor {
            None => "any",
            Some(AuditActor::System) => "system",
            Some(AuditActor::Person) => "person",
        };
        let system: Vec<&str> = SYSTEM_ACTIONS.to_vec();
        let rows = sqlx::query(&format!(
            "SELECT a.audit_id, a.device_id, a.action, a.subject_id, a.metadata,
                    {} AS created_at, d.name AS device_name,
                    COALESCE(sd.name, p.name, subject.email) AS subject_name
               FROM audit_events a
               LEFT JOIN devices d ON d.person_id = a.person_id
                                  AND d.device_id = COALESCE(a.device_id, a.metadata ->> 'device_id')
               LEFT JOIN devices sd ON sd.device_id = a.subject_id AND sd.person_id = a.person_id
               LEFT JOIN project_members pm ON pm.project_id = a.subject_id AND pm.person_id = a.person_id
               LEFT JOIN projects p ON p.project_id = pm.project_id
               LEFT JOIN accounts viewer ON viewer.person_id = a.person_id
               LEFT JOIN accounts subject ON subject.person_id = a.subject_id
                   AND subject.person_id <> '{system_owner}'
                   AND (subject.person_id = viewer.person_id OR viewer.is_admin)
              WHERE a.person_id = $1
                AND (cardinality($2::text[]) = 0 OR a.action = ANY($2))
                AND ($3 = 'any' OR ($3 = 'system') = (a.action = ANY($4)))
                AND ($5::bigint IS NULL OR {at} < $5
                     OR ($6::text IS NOT NULL AND {at} = $5 AND a.audit_id < $6))
                {text}
              ORDER BY {at} DESC, a.audit_id DESC LIMIT $7 OFFSET $8",
            epoch!("a.created_at"),
            at = epoch!("a.created_at"),
            text = text_clause("$9", "$10"),
            system_owner = crate::consolidate::SYSTEM_OWNER,
        ))
        .bind(person_id)
        .bind(&query.types)
        .bind(actor)
        .bind(&system)
        .bind(query.before)
        .bind(&query.before_id)
        .bind(query.limit.unwrap_or(50).clamp(1, 200))
        .bind(query.offset.unwrap_or(0).max(0))
        .bind(like_pattern(query))
        .bind(&query.text_actions)
        .fetch_all(&self.pool)
        .await?;
        let mut events = rows
            .iter()
            .map(|row| {
                Ok(AuditEvent {
                    audit_id: row.try_get("audit_id")?,
                    action: row.try_get("action")?,
                    subject_id: row.try_get("subject_id")?,
                    subject_name: row.try_get("subject_name")?,
                    device_id: row.try_get("device_id")?,
                    device_name: row.try_get("device_name")?,
                    metadata: row.try_get("metadata")?,
                    titles: BTreeMap::new(),
                    created_at: row.try_get("created_at")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        self.resolve_titles(person_id, &mut events).await?;
        Ok(events)
    }

    /// How many events match `actor`, `types` and `text`, ignoring the paging fields, for numbered pages.
    pub async fn count_audit(&self, person_id: &str, query: &AuditQuery) -> Result<i64> {
        let actor = match query.actor {
            None => "any",
            Some(AuditActor::System) => "system",
            Some(AuditActor::Person) => "person",
        };
        let system: Vec<&str> = SYSTEM_ACTIONS.to_vec();
        Ok(sqlx::query_scalar(&format!(
            "SELECT count(*) FROM audit_events a
               LEFT JOIN devices d ON d.person_id = a.person_id
                                  AND d.device_id = COALESCE(a.device_id, a.metadata ->> 'device_id')
              WHERE a.person_id = $1
                AND (cardinality($2::text[]) = 0 OR a.action = ANY($2))
                AND ($3 = 'any' OR ($3 = 'system') = (a.action = ANY($4)))
                {}",
            text_clause("$5", "$6"),
        ))
        .bind(person_id)
        .bind(&query.types)
        .bind(actor)
        .bind(&system)
        .bind(like_pattern(query))
        .bind(&query.text_actions)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Fills `titles` from the memory ids in each event's subject and metadata. A memory the
    /// person cannot see (another person's, forgotten) is left out, so an event never leaks one.
    async fn resolve_titles(&self, person_id: &str, events: &mut [AuditEvent]) -> Result<()> {
        let mut named: Vec<Vec<String>> = Vec::with_capacity(events.len());
        let mut all = HashSet::new();
        for event in events.iter() {
            let mut ids = Vec::new();
            if let Some(subject) = &event.subject_id {
                collect_memory_ids(&serde_json::Value::String(subject.clone()), &mut ids);
            }
            collect_memory_ids(&event.metadata, &mut ids);
            all.extend(ids.iter().cloned());
            named.push(ids);
        }
        if all.is_empty() {
            return Ok(());
        }
        let all: Vec<String> = all.into_iter().collect();
        let titles: BTreeMap<String, String> = sqlx::query(&format!(
            "SELECT m.memory_id, m.title FROM memories m WHERE m.memory_id = ANY($2) AND {}",
            crate::memory::visible_even_if_expired("m", "$1")
        ))
        .bind(person_id)
        .bind(&all)
        .fetch_all(&self.pool)
        .await?
        .iter()
        .map(|r| Ok((r.try_get("memory_id")?, r.try_get("title")?)))
        .collect::<Result<_>>()?;
        for (event, ids) in events.iter_mut().zip(named) {
            event.titles = ids
                .into_iter()
                .filter_map(|id| titles.get(&id).map(|t| (id, t.clone())))
                .collect();
        }
        Ok(())
    }
}

/// Every string in `value` that is a memory id (`mem_...`, or `hnd_...` for a handoff).
fn collect_memory_ids(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::String(text)
            if (text.starts_with("mem_") || text.starts_with("hnd_")) && text.len() <= 64 =>
        {
            out.push(text.clone());
        }
        serde_json::Value::Array(items) => items.iter().for_each(|v| collect_memory_ids(v, out)),
        serde_json::Value::Object(map) => map.values().for_each(|v| collect_memory_ids(v, out)),
        _ => {}
    }
}

/// `record_audit` inside a transaction or on a held connection.
pub(crate) async fn audit_tx(
    conn: &mut PgConnection,
    person_id: &str,
    device_id: Option<&str>,
    action: &str,
    subject_id: Option<&str>,
    metadata: serde_json::Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO audit_events (audit_id, person_id, device_id, action, subject_id, metadata)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(new_id("aud"))
    .bind(person_id)
    .bind(device_id)
    .bind(action)
    .bind(subject_id)
    .bind(metadata)
    .execute(conn)
    .await?;
    Ok(())
}

/// The first account becomes the administrator. A second one is refused.
pub(crate) async fn first_account(
    tx: &mut PgConnection,
    email: &str,
    password: &str,
) -> Result<AuthSession> {
    let email = normalize_email(email)?;
    validate_password(password)?;
    let hash = hash_password(password)?;
    sqlx::query("LOCK TABLE accounts IN EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM accounts)")
        .fetch_one(&mut *tx)
        .await?
    {
        return Err(StoreError::Validation(
            "account bootstrap has already completed".into(),
        ));
    }
    let account = insert_account(tx, &email, &hash, true)
        .await?
        .ok_or_else(email_registered)?;
    issue_session(tx, account).await
}

/// A new password for the administrator. Every browser has to sign in again.
pub(crate) async fn admin_password(tx: &mut PgConnection, password: &str) -> Result<AuthSession> {
    validate_password(password)?;
    let hash = hash_password(password)?;
    let row = sqlx::query(&format!(
        "UPDATE accounts SET password_hash = $1 WHERE is_admin AND status = 'active' RETURNING {ACCOUNT_COLUMNS}"
    ))
    .bind(hash)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| StoreError::NotFound("administrator".into()))?;
    let account = account_from_row(&row)?;
    revoke_sessions(tx, &account.person_id).await?;
    issue_session(tx, account).await
}

fn email_registered() -> StoreError {
    StoreError::Validation("account email is already registered".into())
}

async fn insert_account(
    tx: &mut sqlx::PgConnection,
    email: &str,
    password_hash: &str,
    is_admin: bool,
) -> Result<Option<Account>> {
    let row = sqlx::query(&format!(
        "INSERT INTO accounts (person_id, email, password_hash, is_admin) VALUES ($1, $2, $3, $4)
         ON CONFLICT (email) DO NOTHING RETURNING {ACCOUNT_COLUMNS}"
    ))
    .bind(new_id("person"))
    .bind(email)
    .bind(password_hash)
    .bind(is_admin)
    .fetch_optional(tx)
    .await?;
    row.as_ref().map(account_from_row).transpose()
}

async fn issue_session(tx: &mut sqlx::PgConnection, account: Account) -> Result<AuthSession> {
    let token = random_token("cairn-web");
    let expires_at = now_seconds() + AUTH_SESSION_SECONDS;
    sqlx::query(
        "INSERT INTO web_sessions (session_id, person_id, token_hash, expires_at)
         VALUES ($1, $2, $3, to_timestamp($4))",
    )
    .bind(new_id("ws"))
    .bind(&account.person_id)
    .bind(hash_token(&token))
    .bind(expires_at as f64)
    .execute(tx)
    .await?;
    Ok(AuthSession {
        account,
        token,
        expires_at,
    })
}

async fn revoke_sessions(tx: &mut PgConnection, person_id: &str) -> Result<()> {
    sqlx::query(
        "UPDATE web_sessions SET revoked_at = now() WHERE person_id = $1 AND revoked_at IS NULL",
    )
    .bind(person_id)
    .execute(tx)
    .await?;
    Ok(())
}
