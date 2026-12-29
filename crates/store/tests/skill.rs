use cairn_store::StoreError;
use cairn_store::skill::{SkillDraft, SkillSearchResults, SkillVote};
use cairn_store::testing::TestDb;
use cairn_store::text_review::Writer;

fn draft(body: &str) -> SkillDraft {
    SkillDraft {
        name: "e2e-postgres-cutover".into(),
        title: "E2E Postgres cutover".into(),
        description: "Rehearse a database migration".into(),
        body: body.into(),
        change_note: "E2E change".into(),
    }
}

/// A person voting in the console.
fn by(person_id: &str) -> Writer<'_> {
    Writer {
        person_id,
        ..Writer::default()
    }
}

fn names(found: &SkillSearchResults) -> Vec<&str> {
    found
        .results
        .iter()
        .map(|card| card.name.as_str())
        .collect()
}

#[tokio::test]
async fn skill_search_falls_back_only_for_plain_queries_without_strict_matches() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let person = db.person("e2e-search").await;
    let store = &db.store;
    for (name, title, body) in [
        (
            "count-demo-stock",
            "Count the demo stock",
            "Record the tally.",
        ),
        ("inventory-a", "Stock inventory", "Check the ledger."),
        ("inventory-b", "Stock inventory", "Check the ledger."),
        ("register", "Stock register", "Review the inventory."),
        ("stocktake-guide", "Balance the till", "Reconcile the cash."),
        (
            "archived",
            "Count stock demo shop inventory stocktake",
            "Keep for records.",
        ),
    ] {
        store
            .save_skill(
                &person,
                SkillDraft {
                    name: name.into(),
                    title: title.into(),
                    description: "Follow these steps.".into(),
                    body: body.into(),
                    change_note: "E2E first version".into(),
                },
                true,
            )
            .await
            .unwrap();
    }
    store
        .set_skill_archive(&person, "archived", true)
        .await
        .unwrap();

    let search = |query, limit, offset| store.search_skills(query, limit, offset, false);
    let query = "count stock demo shop inventory stocktake";
    assert_eq!(
        names(&search(query, 10, 0).await.unwrap()),
        ["count-demo-stock"]
    );
    let archived = store.search_skills(query, 10, 0, true).await.unwrap();
    assert_eq!(names(&archived), ["archived"]);
    let archived_partial = store
        .search_skills("stocktake phantom", 10, 0, true)
        .await
        .unwrap();
    assert_eq!(names(&archived_partial), ["archived"]);

    let fallback = "stock inventory phantom";
    let first = search(fallback, 1, 0).await.unwrap();
    assert_eq!(names(&first), ["inventory-a"]);
    assert_eq!((first.total, first.next_offset), (3, Some(1)));
    let second = search(fallback, 2, 1).await.unwrap();
    assert_eq!(names(&second), ["inventory-b", "register"]);
    assert_eq!((second.total, second.next_offset), (3, None));
    let coverage = search("stock inventory register phantom", 10, 0)
        .await
        .unwrap();
    assert_eq!(names(&coverage), ["register", "inventory-a", "inventory-b"]);
    let end = search(fallback, 2, 10).await.unwrap();
    assert!(end.results.is_empty());
    assert_eq!((end.total, end.next_offset), (3, None));
    assert_eq!(
        names(&search("count phantom", 10, 0).await.unwrap()),
        ["count-demo-stock"]
    );
    assert_eq!(
        names(&search("count phantom the", 10, 0).await.unwrap()),
        ["count-demo-stock"]
    );
    assert_eq!(
        names(
            &search("count count counted phantom phantom", 10, 0)
                .await
                .unwrap()
        ),
        ["count-demo-stock"]
    );
    assert_eq!(
        names(&search("demo-stock phantom", 10, 0).await.unwrap()),
        ["count-demo-stock"]
    );
    assert!(
        search("count count phantom quartz", 10, 0)
            .await
            .unwrap()
            .results
            .is_empty()
    );

    let strict = search("stock inventory", 2, 0).await.unwrap();
    assert_eq!(names(&strict), ["inventory-a", "inventory-b"]);
    assert_eq!((strict.total, strict.next_offset), (3, Some(2)));
    let strict_end = search("stock inventory", 2, 3).await.unwrap();
    assert!(strict_end.results.is_empty());
    assert_eq!((strict_end.total, strict_end.next_offset), (3, None));
    let exact_name = search("INVENTORY-A", 10, 0).await.unwrap();
    assert_eq!(names(&exact_name), ["inventory-a"]);
    assert_eq!(exact_name.total, 1);
    assert_eq!(exact_name.results[0].score, 1.0);

    for query in [
        "the",
        "count demo phantom -quartz",
        "count demo phantom OR quartz",
        "\"count phantom\"",
    ] {
        assert_eq!(search(query, 10, 0).await.unwrap().total, 0, "{query}");
    }
    for query in ["\"demo stock\"", "stock -inventory", "count or till"] {
        let found = search(query, 10, 0).await.unwrap();
        let mut found = names(&found);
        found.sort_unstable();
        let expected = if query == "count or till" {
            &["count-demo-stock", "stocktake-guide"][..]
        } else {
            &["count-demo-stock"][..]
        };
        assert_eq!(found, expected, "{query}");
    }
    assert_eq!(search("", 10, 0).await.unwrap().total, 5);
    db.finish().await;
}

#[tokio::test]
async fn versions_are_immutable_and_votes_are_per_person_and_version() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let alice = db.person("e2e-alice").await;
    let bob = db.person("e2e-bob").await;
    let store = &db.store;
    let first = store
        .save_skill(&alice, draft("Run the snapshot drill. token=abc123"), true)
        .await
        .unwrap();
    let id = &first.card.id;
    assert_eq!(first.card.version, 1);
    assert_eq!(first.author_id, alice);
    assert!(!first.body.contains("abc123"));
    assert!(matches!(
        store.save_skill(&bob, draft("Duplicate"), true).await,
        Err(StoreError::Conflict(_))
    ));

    // Only the creator, or an admin, publishes over a skill.
    assert!(matches!(
        store.save_skill(&bob, draft("Not mine"), false).await,
        Err(StoreError::Forbidden(_))
    ));
    let (second, third) = tokio::join!(
        store.save_skill(&alice, draft("New calibration"), false),
        store.save_skill(&alice, draft("Revised seeding"), false)
    );
    let mut versions = [second.unwrap(), third.unwrap()];
    versions.sort_by_key(|skill| skill.card.version);
    assert_eq!([versions[0].card.version, versions[1].card.version], [2, 3]);
    assert!(versions.iter().all(|skill| skill.author_id == alice));
    assert_eq!(
        store
            .get_skill(&bob, id, Some(1), false)
            .await
            .unwrap()
            .body,
        first.body
    );
    assert!(
        store
            .search_skills("snapshot", 5, 0, false)
            .await
            .unwrap()
            .results
            .is_empty()
    );
    let ranked = store.search_skills("migration", 1, 0, false).await.unwrap();
    assert_eq!(ranked.next_offset, None);
    let ranked = ranked.results;
    assert_eq!(ranked[0].id, *id);
    assert!(ranked[0].score > 0.0);
    assert!(
        store
            .search_skills("", 1, 1, false)
            .await
            .unwrap()
            .results
            .is_empty()
    );

    store
        .vote_for_skill(&by(&alice), id, Some(1), SkillVote::Wrong, None)
        .await
        .unwrap();
    store
        .vote_for_skill(&by(&bob), id, Some(1), SkillVote::Helpful, None)
        .await
        .unwrap();
    let vote = store
        .vote_for_skill(
            &by(&alice),
            id,
            Some(1),
            SkillVote::Helpful,
            Some("token=abc123"),
        )
        .await
        .unwrap();
    assert_eq!((vote.card.votes.helpful, vote.card.votes.wrong), (2, 0));
    assert!(!vote.my_note.unwrap().contains("abc123"));
    assert_eq!(
        store
            .get_skill(&alice, id, None, false)
            .await
            .unwrap()
            .card
            .votes
            .helpful,
        0
    );

    let rolled_back = store
        .roll_back_skill(&alice, id, 1, "E2E restore old steps", None)
        .await
        .unwrap();
    assert_eq!(rolled_back.card.version, 4);
    assert_eq!(rolled_back.body, first.body);
    assert_eq!(rolled_back.author_id, alice);
    assert_eq!(rolled_back.card.votes.helpful, 0);
    assert_eq!(
        store
            .skill_versions(id)
            .await
            .unwrap()
            .iter()
            .map(|v| v.version)
            .collect::<Vec<_>>(),
        [4, 3, 2, 1]
    );

    let valid_body = "é".repeat(16_000);
    assert_eq!(
        store
            .save_skill(&alice, draft(&valid_body), false)
            .await
            .unwrap()
            .body,
        valid_body
    );
    assert!(matches!(
        store
            .save_skill(&alice, draft(&(valid_body + "x")), false)
            .await,
        Err(StoreError::Validation(_))
    ));
    db.finish().await;
}
