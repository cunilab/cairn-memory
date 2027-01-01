//! What the search model adds. Everything works without it.

use super::here::Here;
use super::{Meaning, V2};
use crate::{Result, StoreError};
use cairn_core::process::embed::validate_vector;
use cairn_core::v2::budget::{NEAR, NEAR_ALSO, NEAREST};
use sqlx::PgConnection;

/// What a vector is made of. The search words have none of their own.
const TEXT: &str = "i.topic || E'\\n' || i.answer";
const HASH: &str = "encode(sha256(convert_to(i.topic || E'\\n' || i.answer, 'UTF8')), 'hex')";

/// Memories near to a text, the nearest first.
#[derive(Default)]
pub(super) struct NearTo {
    /// Near enough to come by themselves.
    pub enough: Vec<(String, f64)>,
}

pub(super) async fn near(
    db: &mut PgConnection,
    here: &Here,
    meaning: Option<&Meaning>,
) -> Result<NearTo> {
    let Some(meaning) = meaning else {
        return Ok(NearTo::default());
    };
    let enough = sqlx::query_as(&format!(
        "SELECT i.code, max(1 - (v.embedding <=> asked::vector)) AS near
           FROM items i JOIN item_vectors v USING (code), unnest($3::text[]) asked
          WHERE {} AND v.model = $4 AND v.source_hash <> ''
          GROUP BY i.code HAVING max(1 - (v.embedding <=> asked::vector)) >= $5 ORDER BY near DESC, i.code LIMIT $6",
        Here::COUNTS
    ))
    .bind(&here.spaces)
    .bind(&here.project)
    .bind(meaning.as_texts())
    .bind(&meaning.model)
    .bind(NEAR)
    .bind(NEAREST as i64)
    .fetch_all(db)
    .await?;
    Ok(NearTo { enough })
}

/// The nearest of these memories, as one more list for a search.
pub(super) async fn nearest(
    db: &mut PgConnection,
    codes: &[&str],
    meaning: Option<&Meaning>,
) -> Result<Option<Vec<String>>> {
    let Some(meaning) = meaning else {
        return Ok(None);
    };
    let rows: Vec<(String, f64)> = sqlx::query_as(
        "SELECT v.code, max(1 - (v.embedding <=> asked::vector)) AS near FROM item_vectors v, unnest($2::text[]) asked
          WHERE v.code = ANY($1) AND v.model = $3 AND v.source_hash <> ''
          GROUP BY v.code HAVING max(1 - (v.embedding <=> asked::vector)) >= $4 ORDER BY near DESC, v.code LIMIT $5",
    )
    .bind(codes)
    .bind(meaning.as_texts())
    .bind(&meaning.model)
    .bind(NEAR_ALSO)
    .bind(NEAREST as i64)
    .fetch_all(db)
    .await?;
    Ok(Some(rows.into_iter().map(|(code, _)| code).collect()))
}

/// A memory without a vector of the model that runs now.
#[derive(Clone, Debug, PartialEq)]
pub struct Unread {
    pub code: String,
    pub text: String,
    pub hash: String,
    /// It is an hour old, so this is no first vector on its way.
    pub late: bool,
}

impl V2 {
    /// Found by looking, so none is forgotten: a new memory, a blanked one, and all of them with a new model.
    pub async fn without_vector(&self, model: &str, most: usize) -> Result<Vec<Unread>> {
        let rows: Vec<(String, String, String, bool)> = sqlx::query_as(&format!(
            "SELECT i.code, {TEXT}, {HASH}, i.created_at < now() - interval '1 hour'
                    AND NOT EXISTS (SELECT 1 FROM item_vectors v WHERE v.code = i.code AND v.model = $1) FROM items i WHERE i.state IN ('current', 'waiting', 'disputed')
                AND NOT EXISTS (SELECT 1 FROM item_vectors v WHERE v.code = i.code AND v.model = $1 AND v.source_hash = {HASH})
              ORDER BY i.code LIMIT $2"
        ))
        .bind(model)
        .bind(most as i64)
        .fetch_all(self.jobs())
        .await?;
        Ok(rows
            .into_iter()
            .map(|(code, text, hash, late)| Unread {
                code,
                text,
                hash,
                late,
            })
            .collect())
    }

    /// Kept only while the memory still says what the vector was made of.
    pub async fn keep_vector(&self, of: &Unread, model: &str, vector: &[f32]) -> Result<()> {
        validate_vector(vector).map_err(|error| StoreError::Validation(error.to_string()))?;
        sqlx::query(&format!(
            "INSERT INTO item_vectors (code, model, source_hash, embedding)
             SELECT i.code, $2, $3, $4::text::vector FROM items i WHERE i.code = $1 AND {HASH} = $3
                 ON CONFLICT (code, model) DO UPDATE SET source_hash = excluded.source_hash, embedding = excluded.embedding"
        ))
        .bind(&of.code)
        .bind(model)
        .bind(&of.hash)
        .bind(crate::embed::vector_text(vector))
        .execute(self.jobs())
        .await?;
        Ok(())
    }
}
