//! Who is in a project, and who isn't any more. People get in by working there (`at_work` in
//! `migrations/v2/0005_powers.sql`), and only an owner takes them out.

use crate::{Result, Store, StoreError};
use cairn_core::account::Account;
use serde::Serialize;
use serde_json::json;
use sqlx::{Postgres, Transaction};

/// Somebody who was in a project.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Left {
    pub person_id: String,
    pub email: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub at: i64,
}

/// Its owner, or the administrator, who can do what an owner could that left.
async fn manages(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Account,
    project_id: &str,
) -> Result<String> {
    let row: Option<(String, bool)> = sqlx::query_as(
        "SELECT owner_id, EXISTS (SELECT 1 FROM project_members m WHERE m.project_id = p.project_id AND m.person_id = $2)
           FROM projects p WHERE project_id = $1 FOR NO KEY UPDATE OF p",
    )
    .bind(project_id)
    .bind(&actor.person_id)
    .fetch_optional(&mut **tx)
    .await?;
    match row {
        Some((owner, _)) if owner == actor.person_id || actor.is_admin => Ok(owner),
        Some((_, true)) => Err(StoreError::Forbidden(
            "only the owner of the project can do this".into(),
        )),
        _ => Err(StoreError::NotFound("project".into())),
    }
}

impl Store {
    /// Ends with their next request. What they saved stays, and the project file doesn't let them in again.
    pub async fn take_out(&self, actor: &Account, project_id: &str, person_id: &str) -> Result<()> {
        let mut tx = self.pool().begin().await?;
        let owner = manages(&mut tx, actor, project_id).await?;
        if owner == person_id {
            return Err(StoreError::Forbidden(
                "this person owns the project: give it to somebody else first".into(),
            ));
        }
        // Also from an empty double that leads here.
        let gone = sqlx::query(
            "DELETE FROM project_members WHERE person_id = $2
                AND project_id IN (SELECT project_id FROM projects WHERE project_id = $1 OR same_as = $1)",
        )
        .bind(project_id)
        .bind(person_id)
        .execute(&mut *tx)
        .await?;
        if gone.rows_affected() == 0 {
            return Err(StoreError::NotFound("this person in the project".into()));
        }
        sqlx::query(
            "INSERT INTO project_removed (project_id, person_id, removed_by) VALUES ($1, $2, $3)
             ON CONFLICT (project_id, person_id) DO UPDATE SET removed_by = excluded.removed_by, at = now(), back_at = NULL",
        )
        .bind(project_id)
        .bind(person_id)
        .bind(&actor.person_id)
        .execute(&mut *tx)
        .await?;
        let about = json!({"person": person_id});
        crate::account::audit_tx(
            &mut tx,
            &actor.person_id,
            None,
            "project_member_removed",
            Some(project_id),
            about,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn add_back(&self, actor: &Account, project_id: &str, person_id: &str) -> Result<()> {
        let mut tx = self.pool().begin().await?;
        manages(&mut tx, actor, project_id).await?;
        let back = sqlx::query(
            "UPDATE project_removed SET back_at = now() WHERE project_id = $1 AND person_id = $2 AND back_at IS NULL",
        )
        .bind(project_id)
        .bind(person_id)
        .execute(&mut *tx)
        .await?;
        if back.rows_affected() == 0 {
            return Err(StoreError::NotFound(
                "this person among those who were taken out".into(),
            ));
        }
        crate::project::join_member(&mut tx, person_id, project_id).await?;
        let about = json!({"person": person_id});
        crate::account::audit_tx(
            &mut tx,
            &actor.person_id,
            None,
            "project_member_added_back",
            Some(project_id),
            about,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Who was taken out of a project, for those who could add them back.
    pub async fn taken_out(&self, actor: &Account, project_id: &str) -> Result<Vec<Left>> {
        let mut tx = self.pool().begin().await?;
        manages(&mut tx, actor, project_id).await?;
        Ok(sqlx::query_as(
            "SELECT person_id, email, extract(epoch FROM at)::bigint AS at FROM project_removed JOIN accounts USING (person_id)
              WHERE project_id = $1 AND back_at IS NULL ORDER BY at DESC",
        )
        .bind(project_id)
        .fetch_all(&mut *tx)
        .await?)
    }

    /// Their sign-in and all their computers stop. Shared memories stay, and their own stay closed for everybody.
    pub async fn close(&self, admin_id: &str, person_id: &str) -> Result<Account> {
        let account = self.close_account(admin_id, person_id).await?;
        sqlx::query("DELETE FROM person_days WHERE person_id = $1")
            .bind(person_id)
            .execute(self.pool())
            .await?;
        Ok(account)
    }
}
