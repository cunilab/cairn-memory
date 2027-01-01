//! What the server does when nobody asks. Each job looks for what is left to do, so a stopped one goes on
//! by itself, and two servers do no harm to each other.

use super::V2;
use crate::Result;

/// What one round did, for the log of the server.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Round {
    /// Memories whose last day is over.
    pub ended: u64,
    /// Lines of what was shown more than 7 days ago.
    pub cleaned: u64,
}

impl V2 {
    /// Each hour.
    pub async fn round(&self) -> Result<Round> {
        let ended = sqlx::query(
            "UPDATE items SET state = 'retired', state_reason = 'until', counts_to = now()
              WHERE until < current_date AND state IN ('current', 'waiting', 'disputed')",
        )
        .execute(self.jobs())
        .await?
        .rows_affected();
        let cleaned = sqlx::query("DELETE FROM deliveries WHERE at < now() - interval '7 days'")
            .execute(self.jobs())
            .await?
            .rows_affected();
        Ok(Round { ended, cleaned })
    }
}
