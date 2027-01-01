//! Results of checks from a checkout. Most of them are only noted. From the default branch they count for
//! everyone: a memory becomes disputed or comes back, a check follows its line, a merged answer takes over.

use super::memory::{change, known, lead_to};
use super::{Asker, V2, dress, here::Here, refused};
use crate::{Result, epoch};
use cairn_core::v2::checked::{CheckResult, Checks, Look, MovedCheck};
use cairn_core::v2::{Reason, Refusal, State, Why};
use sqlx::PgConnection;

/// One report holds at most this many of each kind.
const MOST: usize = 200;
/// Memories that one session looks at in the background.
const LOOKS: i64 = 50;

impl V2 {
    pub async fn checked(&self, who: &Asker, checks: &Checks) -> Result<()> {
        if checks.results.len() > MOST || checks.moved.len() > MOST || checks.merged.len() > MOST {
            return Err(
                Refusal::new(Why::TooLong, "At most 200 results fit in one report.").into(),
            );
        }
        let commit = checks.commit.as_deref().filter(|commit| is_commit(commit));
        let on_main = commit.filter(|_| who.at.side_branch().is_none());
        let mut tx = self.ask(who).await?;
        let db = &mut *tx;
        for result in &checks.results {
            one(db, who, result, on_main.filter(|_| result.everyone)).await?;
        }
        if let Some(commit) = on_main {
            for moved in &checks.moved {
                follow(db, moved, commit).await?;
            }
            for code in &checks.merged {
                merged(db, code).await?;
                super::work::over(db, code).await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }
}

fn is_commit(text: &str) -> bool {
    (7..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A memory of somebody else, or one that is gone, is left alone: the report is about a whole checkout.
async fn one(
    db: &mut PgConnection,
    who: &Asker,
    result: &CheckResult,
    everyone: Option<&str>,
) -> Result<()> {
    let noted = sqlx::query(
        "UPDATE item_checks SET last_result = $3, last_branch = $4, last_at = now(),
                held_commit = CASE WHEN $3 = 'holds' AND $5::text IS NOT NULL THEN $5 ELSE held_commit END
          WHERE code = $1 AND n = $2 AND ($5::text IS NULL OR held_commit IS NOT DISTINCT FROM $6 OR held_commit IS NULL)",
    )
    .bind(&result.code)
    .bind(result.n)
    .bind(if result.holds { "holds" } else { "broken" })
    .bind(&who.at.branch)
    .bind(everyone)
    .bind(&result.held)
    .execute(&mut *db)
    .await?;
    if noted.rows_affected() == 0 || everyone.is_none() {
        return Ok(());
    }
    let memory = known(db, &result.code).await?;
    if result.holds {
        return comes_back(db, &result.code).await;
    }
    // Before the first good result there is nothing to compare with. Words that stop a command stay in force.
    if memory.state == State::Current && result.held.is_some() && !memory.stop {
        change(db, &result.code, State::Disputed, Some(Reason::Check)).await?;
    }
    Ok(())
}

/// All its checks hold again.
async fn comes_back(db: &mut PgConnection, code: &str) -> Result<()> {
    let broken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM item_checks WHERE code = $1 AND last_result = 'broken')",
    )
    .bind(code)
    .fetch_one(&mut *db)
    .await?;
    let memory = known(db, code).await?;
    if memory.state == State::Disputed && memory.reason == Some(Reason::Check) && !broken {
        change(db, code, State::Current, None).await?;
    }
    Ok(())
}

async fn follow(db: &mut PgConnection, moved: &MovedCheck, commit: &str) -> Result<()> {
    let path = cairn_core::v2::Check {
        path: moved.to.clone(),
        has: None,
    };
    let Ok(path) = path.checked() else {
        return Ok(());
    };
    let done: bool = sqlx::query_scalar("SELECT move_check($1, $2, $3, $4, $5)")
        .bind(&moved.code)
        .bind(i32::from(moved.n))
        .bind(&moved.from)
        .bind(&path.path)
        .bind(commit)
        .fetch_one(&mut *db)
        .await
        .map_err(refused)?;
    if done {
        comes_back(db, &moved.code).await?;
    }
    Ok(())
}

/// The new answer of a side branch counts everywhere now, and the old one leads to it.
pub(super) async fn merged(db: &mut PgConnection, code: &str) -> Result<()> {
    let old: Option<String> = sqlx::query_scalar(
        "SELECT replaces_code FROM items WHERE code = $1 AND on_branch IS NOT NULL AND replaces_code IS NOT NULL AND state = 'current'",
    )
    .bind(code)
    .fetch_optional(&mut *db)
    .await?
    .flatten();
    let Some(old) = old else { return Ok(()) };
    let replaced = known(db, &old).await?;
    sqlx::query("UPDATE items SET on_branch = NULL, replaces_code = NULL WHERE code = $1")
        .bind(code)
        .execute(&mut *db)
        .await
        .map_err(refused)?;
    if replaced.state != State::Replaced {
        lead_to(db, &old, code).await?;
    }
    Ok(())
}

/// What may change once this checkout is looked at. Only the default branch can change it for everyone.
pub(super) async fn looks(db: &mut PgConnection, who: &Asker, here: &Here) -> Result<Vec<Look>> {
    if who.at.branch.is_none() || who.at.side_branch().is_some() {
        return Ok(Vec::new());
    }
    let rows: Vec<(String, Option<String>, i64)> = sqlx::query_as(&format!(
        "SELECT i.code, i.on_branch, {} FROM items i WHERE i.space_id = ANY($1) AND (i.only_project IS NULL OR i.only_project = $2)
            AND ((i.state = 'current' AND i.on_branch IS NOT NULL) OR (i.state = 'disputed' AND i.state_reason = 'check'))
          ORDER BY i.created_at DESC, i.code LIMIT $3",
        epoch!("i.created_at")
    ))
    .bind(&here.spaces)
    .bind(&here.project)
    .bind(LOOKS)
    .fetch_all(&mut *db)
    .await?;
    let codes: Vec<String> = rows.iter().map(|(code, ..)| code.clone()).collect();
    let mut checks = dress::checks(db, &codes).await?;
    let mut works = super::work::looks(db, who, here).await?;
    works.extend(rows.into_iter().map(|(code, branch, since)| Look {
        checks: checks.remove(&code).unwrap_or_default(),
        code,
        branch,
        since,
        from_here: false,
    }));
    Ok(works)
}
