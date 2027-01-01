//! What the search model adds. Everything works without it.

use super::Meaning;
use super::here::Here;
use crate::Result;
use sqlx::PgConnection;

/// Memories near to a text, the nearest first.
#[derive(Default)]
pub(super) struct NearTo {
    /// Near enough to come by themselves.
    pub enough: Vec<(String, f64)>,
}

pub(super) async fn near(
    _db: &mut PgConnection,
    _here: &Here,
    meaning: Option<&Meaning>,
) -> Result<NearTo> {
    // The limit depends on the model. It comes with the row that puts vectors on the new memories.
    let _ = meaning;
    Ok(NearTo::default())
}

/// The nearest of these memories, as one more list for a search.
pub(super) async fn nearest(
    _db: &mut PgConnection,
    _codes: &[&str],
    meaning: Option<&Meaning>,
) -> Result<Option<Vec<String>>> {
    let _ = meaning;
    Ok(None)
}
