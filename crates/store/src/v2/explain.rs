//! `cairn why`: what happened to one memory in the last 7 days, and what holds it back now.

use super::here::Here;
use super::memory::real_code;
use super::{Asker, V2, dress};
use crate::{Result, epoch};
use cairn_core::v2::explain::{Explained, Happened};
use cairn_core::v2::recall::{Left, Moment};
use sqlx::Row;

/// More lines than this say nothing new.
const LINES: i64 = 20;

/// Moment, shown, reason, command, how often, and the last time.
type Seen = (String, bool, Option<String>, Option<String>, i64, i64);

impl V2 {
    pub async fn why(&self, who: &Asker, code: &str) -> Result<Explained> {
        let mut tx = self.ask(who).await?;
        let db = &mut *tx;
        let here = Here::find(db, who).await?;
        let code = real_code(db, code).await?;
        let row = sqlx::query(
            "SELECT i.answer, i.state, i.replaced_by, i.on_branch,
                    i.on_branch IS NOT NULL AND i.on_branch IS DISTINCT FROM $2 AS other_branch,
                    (SELECT n.code FROM items n WHERE n.replaces_code = i.code AND n.on_branch = $2 AND n.state = 'current' LIMIT 1) AS replaced_here,
                    EXISTS (SELECT 1 FROM shaken(i.code)) AS shaken,
                    ARRAY(SELECT bad FROM unnest(i.instead_of) bad WHERE is_quiet(i.code, bad)) AS quiet_for,
                    i.general AND NOT coalesce(fits(i.about_version, (SELECT version FROM project_stack k WHERE k.project_id = $3 AND k.subject = i.about)), true)
                      AS other_version
               FROM items i WHERE i.code = $1",
        )
        .bind(&code)
        .bind(&here.branch)
        .bind(&here.project)
        .fetch_one(&mut *db)
        .await?;
        let mut now = Vec::new();
        let mut replaced_by: Option<String> = row.get("replaced_by");
        match row.get::<&str, _>("state") {
            "waiting" => now.push(Left::Waiting),
            "disputed" => now.push(Left::Disputed),
            "replaced" => now.push(Left::Replaced),
            "retired" => now.push(Left::Retired),
            _ => {
                let on_this_branch: Option<String> = row.get("replaced_here");
                if on_this_branch.is_some() {
                    now.push(Left::Replaced);
                    replaced_by = on_this_branch;
                }
            }
        }
        let quiet_for: Vec<String> = row.get("quiet_for");
        for (is, why) in [
            (row.get("other_branch"), Left::OtherBranch),
            (row.get("shaken"), Left::ReasonChanged),
            (!quiet_for.is_empty(), Left::Quiet),
            (row.get("other_version"), Left::OtherVersion),
        ] {
            if is {
                now.push(why);
            }
        }
        let moments: Vec<Seen> = sqlx::query_as(&format!(
            "SELECT moment, shown, CASE WHEN NOT shown THEN reason END, CASE WHEN moment = 'mistake' THEN command END, count(*), {} FROM deliveries
              WHERE code = $1 AND person_id = $2 AND at > now() - interval '7 days' GROUP BY 1, 2, 3, 4 ORDER BY max(at) DESC, 1, 3 LIMIT $3",
            epoch!("max(at)")
        ))
        .bind(&code)
        .bind(&who.account)
        .bind(LINES)
        .fetch_all(&mut *db)
        .await?;
        let checks = dress::checks(db, std::slice::from_ref(&code))
            .await?
            .remove(&code);
        let about = Explained {
            answer: row.get("answer"),
            now,
            replaced_by,
            on_branch: row.get("on_branch"),
            quiet_for,
            checks: checks.unwrap_or_default(),
            moments: moments
                .into_iter()
                .filter_map(|(moment, shown, why, command, times, last_at)| {
                    Some(Happened {
                        moment: Moment::parse(&moment)?,
                        shown,
                        why: why.as_deref().and_then(Left::parse),
                        command,
                        times,
                        last_at,
                    })
                })
                .collect(),
            code,
        };
        tx.commit().await?;
        Ok(about)
    }
}
