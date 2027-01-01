//! Open work.

use super::Asker;
use super::here::Here;
use crate::Result;
use cairn_core::v2::recall::Opening;
use sqlx::PgConnection;

pub(super) async fn opening(
    _db: &mut PgConnection,
    _who: &Asker,
    _here: &Here,
    _opening: &mut Opening,
) -> Result<()> {
    Ok(())
}
