use super::*;
use crate::testing::TestDb;

#[tokio::test]
async fn essential_order_ranks_kind_then_trust_then_recency() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    // Fetched counts must not move a row. Helpful votes still count as proven.
    let ids: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT m.memory_id FROM (VALUES
            ('rule-proven-old'::text, 'rule'::text, 3::int, 2::int),
            ('rule-proven-new', 'rule', 3, 10),
            ('rule-normal-new', 'rule', 1, 9),
            ('rule-normal-old', 'rule', 1, 1),
            ('preference-proven', 'preference', 1, 1),
            ('preference-fetched', 'preference', 1, 8),
            ('decision-proven', 'decision', 3, 4),
            ('decision-fetched', 'decision', 1, 7)
         ) AS m(memory_id, kind, proof_count, updated_at)
         LEFT JOIN (VALUES
            ('rule-normal-old'::text, 40::int, 0::int),
            ('preference-fetched', 99, 0),
            ('preference-proven', 0, 2),
            ('decision-fetched', 99, 0)
         ) AS u(memory_id, fetched, helpful) USING (memory_id)
         {}",
        essential_order()
    ))
    .fetch_all(db.store.pool())
    .await
    .unwrap();
    assert_eq!(
        ids,
        [
            "rule-proven-new",
            "rule-proven-old",
            "rule-normal-new",
            "rule-normal-old",
            "preference-proven",
            "preference-fetched",
            "decision-proven",
            "decision-fetched",
        ]
    );
    db.finish().await;
}
