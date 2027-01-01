//! What Cairn counts for a person's own report. Never used to order or hide a memory.

use crate::Result;
use sqlx::PgConnection;

/// Adds one to a count of today. `what` is a column of `person_days`, never text of a request.
pub(super) async fn count(db: &mut PgConnection, person: &str, what: &'static str) -> Result<()> {
    sqlx::query(&format!(
        "INSERT INTO person_days (person_id, day, {what}) VALUES ($1, current_date, 1)
         ON CONFLICT (person_id, day) DO UPDATE SET {what} = person_days.{what} + 1"
    ))
    .bind(person)
    .execute(db)
    .await?;
    Ok(())
}
