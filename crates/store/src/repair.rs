//! What Cairn repaired by itself, for the page Fixes. The list of faults is complete:
//! `apps/docs/content/v0.2.0/technical/operations.mdx#repairs`.

use crate::{Result, Store};
use cairn_core::id::new_id;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Transaction};

/// A project that nobody used for so long, and that has no memory, leaves the lists.
const QUIET_DAYS: i32 = 30;
/// The newest ones that the page shows.
const SHOWN: i64 = 200;
const LONGEST: usize = 200;

/// The faults that Cairn repairs. Nothing else.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "text", rename_all = "snake_case")]
pub enum Fault {
    /// Hooks, tools or the text of an agent were missing or old.
    Agent,
    /// Others on the computer could read the settings.
    Settings,
    /// Events waited in the outbox of a computer.
    Outbox,
    Vectors,
    /// A job of the server stopped in the middle.
    Job,
    Backup,
    File,
    /// Without a memory, and quiet for a month.
    EmptyProject,
    DoubleProject,
}

impl Fault {
    /// Seen by `cairn doctor` on a computer, and not by the server.
    pub fn is_of_a_computer(self) -> bool {
        matches!(self, Self::Agent | Self::Settings | Self::Outbox)
    }
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Repair {
    pub fault: Fault,
    /// The computer, or `server`.
    pub place: String,
    /// What was wrong and what Cairn did. Never the text of a memory.
    pub did: String,
    pub worked: bool,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub at: i64,
}

/// One that fails again and again is written down once a day.
const ADD: &str = "INSERT INTO repairs (repair_id, fault, place, did, worked) SELECT $1, $2, $3, left($4, 200), $5
    WHERE $5 OR NOT EXISTS (SELECT 1 FROM repairs WHERE fault = $2 AND place = $3 AND did = left($4, 200) AND NOT worked AND at > now() - interval '1 day')";

pub(crate) async fn note(
    db: &PgPool,
    fault: Fault,
    place: &str,
    did: &str,
    worked: bool,
) -> sqlx::Result<()> {
    sqlx::query(ADD)
        .bind(new_id("repair"))
        .bind(fault)
        .bind(place)
        .bind(did)
        .bind(worked)
        .execute(db)
        .await
        .map(drop)
}

/// `Shop, Blog and 3 more`, so that it fits on one line.
fn named(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        [one, two, rest @ ..] => format!("{one}, {two} and {} more", rest.len()),
    }
}

impl Store {
    pub async fn note_repair(
        &self,
        fault: Fault,
        place: &str,
        did: &str,
        worked: bool,
    ) -> Result<()> {
        let did: String = did.chars().take(LONGEST).collect();
        Ok(note(self.pool(), fault, place, &did, worked).await?)
    }

    /// The newest first.
    pub async fn repairs(&self) -> Result<Vec<Repair>> {
        Ok(sqlx::query_as(
            "SELECT fault, place, did, coalesce(worked, false) AS worked, extract(epoch FROM at)::bigint AS at
               FROM repairs ORDER BY repairs.at DESC, repair_id LIMIT $1",
        )
        .bind(SHOWN)
        .fetch_all(self.pool())
        .await?)
    }

    /// Empty and double projects. Nothing is deleted, and both come back by themselves.
    pub async fn repair_projects(&self) -> Result<()> {
        let mut tx = self.pool().begin().await?;
        let doubles = lead_doubles(&mut tx).await?;
        let quiet: Vec<String> = sqlx::query_scalar(
            "UPDATE projects p SET rests_since = now()
              WHERE rests_since IS NULL AND archived_at IS NULL AND same_as IS NULL AND created_at < now() - make_interval(days => $1)
                AND NOT EXISTS (SELECT 1 FROM items WHERE space_id = 'in_' || p.project_id)
                AND NOT EXISTS (SELECT 1 FROM projects WHERE same_as = p.project_id)
                AND NOT EXISTS (SELECT 1 FROM sessions s WHERE s.project_id = p.project_id
                                   AND greatest(s.started_at, s.ended_at, s.pending_since) > now() - make_interval(days => $1))
              RETURNING name",
        )
        .bind(QUIET_DAYS)
        .fetch_all(&mut *tx)
        .await?;
        let mut done = Vec::new();
        if !doubles.is_empty() {
            done.push((
                Fault::DoubleProject,
                format!(
                    "{}: an empty double. Agents there now use the one with the memories",
                    named(&doubles)
                ),
            ));
        }
        if !quiet.is_empty() {
            done.push((
                Fault::EmptyProject,
                format!(
                    "{}: no memory, and no session for {QUIET_DAYS} days. Off the lists until the next session",
                    named(&quiet)
                ),
            ));
        }
        for (fault, did) in done {
            sqlx::query(ADD)
                .bind(new_id("repair"))
                .bind(fault)
                .bind("server")
                .bind(did)
                .bind(true)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

/// Only to one of the same owner, name and repository, and only when nobody gets into a project by it. Names them.
pub(crate) async fn lead_doubles(tx: &mut Transaction<'_, Postgres>) -> sqlx::Result<Vec<String>> {
    // A memory that was on its way while its project became a double.
    sqlx::query(
        "UPDATE projects e SET same_as = NULL
          WHERE same_as IS NOT NULL AND EXISTS (SELECT 1 FROM items WHERE space_id = 'in_' || e.project_id)",
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query_scalar(
        "UPDATE projects e SET same_as = f.project_id FROM projects f
          WHERE f.project_id <> e.project_id AND f.owner_id = e.owner_id AND f.repository = e.repository
            AND lower(f.name) = lower(e.name) AND e.same_as IS NULL AND f.same_as IS NULL
            AND e.archived_at IS NULL AND f.archived_at IS NULL AND e.closed = f.closed
            AND (e.team_id IS NULL OR e.team_id = f.team_id)
            AND NOT EXISTS (SELECT 1 FROM projects WHERE same_as = e.project_id)
            AND NOT EXISTS (SELECT 1 FROM memories WHERE project_id = e.project_id)
            AND NOT EXISTS (SELECT 1 FROM items WHERE space_id = 'in_' || e.project_id)
            AND (EXISTS (SELECT 1 FROM memories WHERE project_id = f.project_id)
                 OR EXISTS (SELECT 1 FROM items WHERE space_id = 'in_' || f.project_id))
            AND NOT EXISTS (SELECT person_id FROM project_members WHERE project_id = e.project_id
                            EXCEPT SELECT person_id FROM project_members WHERE project_id = f.project_id)
          RETURNING e.name",
    )
    .fetch_all(&mut **tx)
    .await
}

#[cfg(test)]
mod tests {
    use super::named;

    #[test]
    fn many_names_fit_on_a_line() {
        let names = |n: usize| (1..=n).map(|i| format!("P{i}")).collect::<Vec<_>>();
        assert_eq!(named(&names(1)), "P1");
        assert_eq!(named(&names(2)), "P1 and P2");
        assert_eq!(named(&names(5)), "P1, P2 and 3 more");
    }
}
