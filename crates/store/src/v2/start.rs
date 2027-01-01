//! The start link. Only who ran the install line on the server has it, so no stranger can make the first
//! account. Everything here runs as the owner of the tables: nobody is signed in yet.

use crate::account::{AuthSession, admin_password, first_account};
use crate::{Result, Store, StoreError};
use cairn_core::account::auth::{hash_token, random_token};
use serde_json::Value;
use sqlx::PgConnection;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    FirstAccount,
    NewPassword,
}

impl Link {
    fn as_str(self) -> &'static str {
        match self {
            Self::FirstAccount => "first_account",
            Self::NewPassword => "new_password",
        }
    }
}

/// What the page behind the link shows.
#[derive(Clone, Debug)]
pub struct Start {
    pub link: Link,
    pub used: bool,
    /// What the install line did since then.
    pub told: Option<Value>,
}

const OPEN: &str = "token_hash = $1 AND used_at IS NULL AND expires_at > now()";

impl Store {
    /// A new link. The older ones end with it. None when there is nothing to start: the first account is there
    /// already, or there is no administrator yet.
    pub async fn start_link(&self, link: Link) -> Result<Option<String>> {
        if self.has_accounts().await? == (link == Link::FirstAccount) {
            return Ok(None);
        }
        let secret = random_token("start");
        let mut tx = self.pool().begin().await?;
        sqlx::query("UPDATE start_links SET expires_at = now() WHERE used_at IS NULL AND expires_at > now()")
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO start_links (token_hash, kind, expires_at) VALUES ($1, $2, now() + interval '24 hours')")
            .bind(hash_token(&secret))
            .bind(link.as_str())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Some(secret))
    }

    /// Who used the link still sees its page for a day.
    pub async fn start_state(&self, secret: &str) -> Result<Start> {
        let row: Option<(String, bool, Option<Value>)> = sqlx::query_as(
            "SELECT kind, used_at IS NOT NULL, told FROM start_links
              WHERE token_hash = $1 AND CASE WHEN used_at IS NULL THEN expires_at > now() ELSE used_at > now() - interval '24 hours' END",
        )
        .bind(hash_token(secret))
        .fetch_optional(self.pool())
        .await?;
        let (kind, used, told) = row.ok_or_else(worthless)?;
        Ok(Start {
            link: match kind.as_str() {
                "new_password" => Link::NewPassword,
                _ => Link::FirstAccount,
            },
            used,
            told,
        })
    }

    /// The first account of this server, or a new password for its administrator.
    pub async fn start(
        &self,
        secret: &str,
        email: Option<&str>,
        password: &str,
    ) -> Result<AuthSession> {
        let mut tx = self.pool().begin().await?;
        let link = self::used(&mut tx, secret).await?;
        let session = match (link, email) {
            (Link::FirstAccount, Some(email)) => first_account(&mut tx, email, password).await?,
            (Link::FirstAccount, None) => {
                return Err(StoreError::Validation("an email is needed".into()));
            }
            (Link::NewPassword, _) => admin_password(&mut tx, password).await?,
        };
        tx.commit().await?;
        Ok(session)
    }

    /// Spends the link without an account: a backup brings its own.
    pub async fn start_from_backup(&self, secret: &str) -> Result<()> {
        if self.has_accounts().await? {
            return Err(StoreError::Conflict("this server isn't empty".into()));
        }
        match self.start_state(secret).await? {
            Start {
                link: Link::FirstAccount,
                used: false,
                ..
            } => Ok(()),
            _ => Err(worthless()),
        }
    }

    /// The install line says which agents it connected, and if a memory came back.
    pub async fn start_told(&self, secret: &str, told: &Value) -> Result<()> {
        let done = sqlx::query(
            "UPDATE start_links SET told = $2 WHERE token_hash = $1 AND used_at > now() - interval '24 hours'",
        )
        .bind(hash_token(secret))
        .bind(told)
        .execute(self.pool())
        .await?;
        if done.rows_affected() == 1 {
            Ok(())
        } else {
            Err(worthless())
        }
    }

    pub async fn administrator(&self) -> Result<Option<String>> {
        let sql = "SELECT person_id FROM accounts WHERE is_admin AND status = 'active'";
        Ok(sqlx::query_scalar(sql).fetch_optional(self.pool()).await?)
    }

    /// A key for the computer that runs the server, in the name of the administrator. Who can start programs
    /// of the server there owns it anyway.
    pub async fn key_of_this_computer(&self, name: &str) -> Result<Option<String>> {
        let Some(admin) = self.administrator().await? else {
            return Ok(None);
        };
        Ok(Some(
            self.register_device(&admin, None, name, None).await?.token,
        ))
    }
}

async fn used(tx: &mut PgConnection, secret: &str) -> Result<Link> {
    let kind: Option<String> = sqlx::query_scalar(&format!(
        "UPDATE start_links SET used_at = now() WHERE {OPEN} RETURNING kind"
    ))
    .bind(hash_token(secret))
    .fetch_optional(tx)
    .await?;
    match kind.as_deref() {
        Some("new_password") => Ok(Link::NewPassword),
        Some(_) => Ok(Link::FirstAccount),
        None => Err(worthless()),
    }
}

fn worthless() -> StoreError {
    StoreError::NotFound("start link".into())
}

impl super::V2 {
    /// Saves a memory as this agent, finds it by its words, and takes it back before anybody can see it.
    pub async fn try_it(&self, who: &super::Asker) -> Result<bool> {
        let mut tx = self.ask(who).await?;
        sqlx::query(
            "INSERT INTO items (code, space_id, answer, topic, state, saved_by, device_id, agent, answer_hash)
             VALUES ('try22', 'me_' || me(), 'Cairn saves this sentence and finds it again.', 'Cairn', 'current', me(), ctx('device'), ctx('agent'), 'try')",
        )
        .execute(&mut *tx)
        .await
        .map_err(super::refused)?;
        let found: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM items WHERE code = 'try22' AND words @@ plainto_tsquery('english', 'finding sentences'))",
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.rollback().await?;
        Ok(found)
    }
}
