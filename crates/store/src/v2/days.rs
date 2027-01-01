//! What Cairn counts for a person's own report. Never used to order or hide a memory.

use crate::Result;
use sqlx::PgConnection;

/// Adds one to a count of today. `what` is a column of `person_days`, never text of a request.
pub(super) async fn count(db: &mut PgConnection, person: &str, what: &'static str) -> Result<()> {
    add(db, person, &[(what, 1)]).await
}

/// The same for several counts at once.
pub(super) async fn add(
    db: &mut PgConnection,
    person: &str,
    counts: &[(&'static str, usize)],
) -> Result<()> {
    let counts: Vec<_> = counts.iter().filter(|(_, n)| *n > 0).collect();
    if counts.is_empty() {
        return Ok(());
    }
    let list = |make: &dyn Fn(&str, usize) -> String| {
        counts
            .iter()
            .map(|(what, n)| make(what, *n))
            .collect::<Vec<_>>()
            .join(", ")
    };
    sqlx::query(&format!(
        "INSERT INTO person_days (person_id, day, {}) VALUES ($1, current_date, {})
         ON CONFLICT (person_id, day) DO UPDATE SET {}",
        list(&|what, _| what.to_owned()),
        list(&|_, n| n.to_string()),
        list(&|what, n| format!("{what} = person_days.{what} + {n}"))
    ))
    .bind(person)
    .execute(db)
    .await?;
    Ok(())
}
