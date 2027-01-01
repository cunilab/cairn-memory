//! What a project uses, as its lock files say.

use super::{Asker, V2};
use crate::{Result, StoreError};
use cairn_core::v2::shelf::Shelf;
use cairn_core::v2::stack::Stack;

impl V2 {
    /// How many names are on the list now. A branch may use something that the default one never gets, so it
    /// only counts while nothing else is known.
    pub async fn uses(&self, who: &Asker, project: &str, stack: &Stack) -> Result<i32> {
        stack.checked()?;
        // The header may name a double of it, and `who` has the real one.
        let here = who.at.project.as_deref().unwrap_or(project);
        let mut tx = self.ask(who).await?;
        if who.at.branch.is_some() && who.at.branch != who.at.main {
            let known: i64 =
                sqlx::query_scalar("SELECT count(*) FROM project_stack WHERE project_id = $1")
                    .bind(here)
                    .fetch_one(&mut *tx)
                    .await?;
            if known > 0 {
                return Ok(i32::try_from(known).unwrap_or(i32::MAX));
            }
        }
        let names: Vec<&str> = stack.uses.iter().map(|it| it.name.as_str()).collect();
        let versions: Vec<Option<&str>> =
            stack.uses.iter().map(|it| it.version.as_deref()).collect();
        let shelves: Vec<&str> = stack
            .uses
            .iter()
            .map(|it| Shelf::as_str(it.shelf))
            .collect();
        let now: Option<i32> = sqlx::query_scalar("SELECT now_uses($1, $2, $3, $4)")
            .bind(here)
            .bind(&names)
            .bind(&versions)
            .bind(&shelves)
            .fetch_one(&mut *tx)
            .await?;
        tx.commit().await?;
        now.ok_or_else(|| StoreError::NotFound("project".into()))
    }
}
