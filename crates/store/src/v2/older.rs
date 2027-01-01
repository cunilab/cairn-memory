//! What a program of 0.1 reads from the memories of 0.2.0. Saving, settling and the moments are the same as
//! for everybody (`cairn_core::v2::older` translates).

use super::{Asker, Meaning, V2, refused};
use crate::Result;
use cairn_core::v2::older::{Found, is_gone};
use cairn_core::v2::recall::Search;
use cairn_core::v2::{Reason, State};
use serde_json::Value;
use sqlx::{PgConnection, Row};
use std::collections::HashMap;

/// Memories that were saved between these two times, in epoch seconds. The replaced ones too.
pub type Between = (Option<i64>, Option<i64>);

impl V2 {
    /// The records that 0.1 had of these memories.
    pub async fn older_records(
        &self,
        who: &Asker,
        codes: &[String],
    ) -> Result<HashMap<String, Value>> {
        let mut tx = self.ask(who).await?;
        let rows: Vec<(String, Value)> =
            sqlx::query_as("SELECT code, record FROM item_origin WHERE code = ANY($1)")
                .bind(codes)
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(rows.into_iter().collect())
    }

    /// A search, or with times also what counted once.
    pub async fn search_older(
        &self,
        who: &Asker,
        search: &Search,
        between: Between,
        meaning: Option<&Meaning>,
    ) -> Result<Vec<Found>> {
        let codes: Vec<String> = match between {
            (None, None) => {
                let told = self.search(who, search, meaning).await?;
                told.items.into_iter().map(|item| item.code).collect()
            }
            _ => self.search_between(who, search, between, meaning).await?,
        };
        let mut tx = self.ask(who).await?;
        let mut found = found(&mut tx, &codes).await?;
        tx.commit().await?;
        // What took a place comes before what had it.
        found.sort_by_key(|it| it.state == State::Replaced);
        Ok(found)
    }

    /// When this session began, for the rules that somebody made since.
    pub async fn began(&self, who: &Asker) -> Result<Option<i64>> {
        let mut tx = self.ask(who).await?;
        let began = sqlx::query_scalar(
            "SELECT extract(epoch FROM started_at)::bigint FROM sessions WHERE session_id = ctx('session')",
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(refused)?;
        tx.commit().await?;
        Ok(began)
    }
}

async fn found(db: &mut PgConnection, codes: &[String]) -> Result<Vec<Found>> {
    let rows = sqlx::query(
        "SELECT i.code, i.answer, i.rule, cardinality(i.instead_of) > 0 AS warns, i.said_by IS NOT NULL AS by_person,
                i.state, i.state_reason, i.replaced_by, s.project_id, o.record
           FROM unnest($1::text[]) WITH ORDINALITY x (code, n) JOIN items i USING (code)
           LEFT JOIN spaces s USING (space_id) LEFT JOIN item_origin o ON o.code = i.code ORDER BY x.n",
    )
    .bind(codes)
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let state = State::parse(row.get("state"))?;
            let reason = row
                .get::<Option<&str>, _>("state_reason")
                .and_then(Reason::parse);
            (!is_gone(state, reason)).then(|| Found {
                code: row.get("code"),
                answer: row.get("answer"),
                rule: row.get("rule"),
                warns: row.get("warns"),
                by_person: row.get("by_person"),
                state,
                replaced_by: row.get("replaced_by"),
                project: row.get("project_id"),
                record: row.get("record"),
            })
        })
        .collect())
}
