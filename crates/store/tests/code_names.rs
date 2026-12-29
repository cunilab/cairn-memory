use cairn_core::capture::WorkContext;
use cairn_core::retrieve::filter::Filter;
use cairn_store::console::{ConsoleFilter, ConsoleMatch};
use cairn_store::memory::Vote;
use cairn_store::testing::{TestDb, save_input};
use serde::Deserialize;
use serde_json::json;
use std::time::Instant;

#[derive(Deserialize)]
struct Fixture {
    memories: Vec<(String, String)>,
    queries: Vec<Question>,
}

#[derive(Deserialize)]
struct Question {
    query: String,
    expected: Option<String>,
    also: Vec<String>,
    /// Competing cards that hold the words apart or in part. Text search may return them, but
    /// they must not count as a match of the code name.
    #[serde(default)]
    apart: Vec<String>,
}

async fn time_eight_searches(
    store: &cairn_store::Store,
    filter: &Filter,
    questions: &[Question],
    times: &mut Vec<f64>,
) {
    for batch in questions.chunks(8) {
        let mut searches = tokio::task::JoinSet::new();
        for question in batch {
            let store = store.clone();
            let filter = filter.clone();
            let query = question.query.clone();
            searches.spawn(async move {
                let start = Instant::now();
                store
                    .search("reader", &query, None, 5, 1200, &filter)
                    .await
                    .unwrap();
                start.elapsed().as_secs_f64() * 1000.0
            });
        }
        while let Some(result) = searches.join_next().await {
            times.push(result.unwrap());
        }
    }
}

#[tokio::test]
async fn code_names_search() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let fixture: Fixture =
        serde_json::from_str(include_str!("../../../bench/fixtures/code-names.json")).unwrap();
    let benchmark = std::env::var_os("CAIRN_CODE_NAMES_BENCH");
    let parallel = std::env::var("CAIRN_CODE_NAMES_CONCURRENCY").as_deref() == Ok("8");
    sqlx::raw_sql(
        "INSERT INTO accounts (person_id,email,password_hash) VALUES
             ('reader','reader@example.test','fixture'), ('other','other@example.test','fixture');
         INSERT INTO projects(project_id,owner_id,repository,name) VALUES
             ('fixture','reader','example.test/bench/fixture','E2E Code names'),
             ('hidden','other','example.test/bench/hidden','E2E Hidden code names');
         INSERT INTO project_members(project_id,person_id) VALUES ('fixture','reader'), ('hidden','other');",
    )
    .execute(store.pool())
    .await
    .unwrap();
    for (id, title) in &fixture.memories {
        sqlx::query(
            "INSERT INTO memories (memory_id,owner_id,project_id,scope,kind,title,summary,
                                   evidence_hash,identity_hash)
             VALUES ($1,'reader','fixture','project','note',$2,'',$1,$1)",
        )
        .bind(id)
        .bind(title)
        .execute(store.pool())
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO memories (memory_id,owner_id,project_id,scope,kind,title,summary,
                               evidence_hash,identity_hash)
         VALUES ('hidden','other','hidden','project','note','nebulisticRenderer','','hidden','hidden')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    if benchmark.is_some() {
        sqlx::query(
            "INSERT INTO memories (memory_id,owner_id,project_id,scope,kind,title,summary,
                                   evidence_hash,identity_hash)
             SELECT 'fill-'||i,'reader','fixture','project','note',
                    CASE WHEN i % 3 <> 0 THEN
                        (ARRAY['rotate','decode','publish','review','trace'])[1+i%5]
                            || 'Module' || i || ' in lib/component_' || i || '/node_buffer.rs'
                    ELSE (ARRAY['bridge notes','indigo pigment','basil planting'])[1+(i/3)%3] END,
                    'Synthetic padding note ' || i, 'fill-'||i, 'fill-'||i
             FROM generate_series(1,10000) AS n(i)",
        )
        .execute(store.pool())
        .await
        .unwrap();
        sqlx::query("VACUUM ANALYZE memories")
            .execute(store.pool())
            .await
            .unwrap();
    }
    let filter = Filter {
        context: Some(WorkContext {
            project_id: Some("fixture".into()),
            ..WorkContext::default()
        }),
        ..Filter::default()
    };
    let mut results = Vec::new();
    let mut times = Vec::new();
    for round in 0..if benchmark.is_some() { 13 } else { 1 } {
        if round > 0 && parallel {
            time_eight_searches(store, &filter, &fixture.queries, &mut times).await;
            continue;
        }
        for question in &fixture.queries {
            let start = Instant::now();
            let cards = store
                .search("reader", &question.query, None, 5, 1200, &filter)
                .await
                .unwrap();
            if round > 0 {
                times.push(start.elapsed().as_secs_f64() * 1000.0);
                continue;
            }
            let ids: Vec<_> = cards.results.iter().map(|card| &card.id).collect();
            let rank = question
                .expected
                .as_ref()
                .and_then(|id| ids.iter().position(|seen| *seen == id))
                .map(|i| i + 1);
            let wrong: Vec<_> = ids
                .iter()
                .filter(|id| {
                    question.expected.as_ref() != Some(**id) && !question.also.contains(id)
                })
                .collect();
            assert!(!ids.iter().any(|id| id.as_str() == "hidden"));
            assert!(
                !cards
                    .results
                    .iter()
                    .any(|card| question.apart.contains(&card.id)
                        && card
                            .why
                            .as_deref()
                            .unwrap_or_default()
                            .contains("code name")),
                "a competing card matched {:?} as a code name",
                question.query
            );
            if benchmark.is_none() {
                if question.expected.is_some() {
                    assert!(rank.is_some(), "missing {:?} in {ids:?}", question.query);
                } else {
                    assert!(
                        ids.is_empty(),
                        "unexpected hits for {:?}: {ids:?}",
                        question.query
                    );
                }
                if ["HTTPServer", "user_id", "quartz_queue.rs"].contains(&question.query.as_str()) {
                    assert_eq!(rank, Some(1), "wrong first match for {:?}", question.query);
                }
                if question.query == "snapshot writer" {
                    // The file name may tie with a card that holds one of the words, so it need
                    // not be first.
                    let named = &cards.results[rank.unwrap() - 1];
                    assert_eq!(named.why.as_deref(), Some("lexical code name parts"));
                }
            }
            results.push(json!({
                "query": question.query,
                "expected": question.expected,
                "rank": rank,
                "ids": ids,
                "wrong": wrong,
                "why": cards.results.iter().map(|card| &card.why).collect::<Vec<_>>(),
            }));
        }
    }
    let prompt = store
        .prompt_recall(
            "reader",
            "code-names-prompt",
            filter.context.clone().unwrap(),
            "snapshot writer",
            None,
        )
        .await
        .unwrap()
        .0;
    assert!(prompt.is_empty(), "{prompt}");
    if let Some(path) = benchmark {
        times.sort_by(f64::total_cmp);
        let result = json!({
            "memories": 10_001 + fixture.memories.len(),
            "concurrency": if parallel { 8 } else { 1 },
            "timings": times.len(),
            "median_ms": (times[times.len() / 2 - 1] + times[times.len() / 2]) / 2.0,
            "p95_ms": times[times.len() * 95 / 100 - 1],
            "queries": results,
            "automatic_prompt": prompt,
        });
        std::fs::write(path, serde_json::to_string_pretty(&result).unwrap()).unwrap();
        if let Some(path) = std::env::var_os("CAIRN_CODE_NAMES_UPGRADE_SQL") {
            let bytes_before: i64 = sqlx::query_scalar("SELECT pg_total_relation_size('memories')")
                .fetch_one(store.pool())
                .await
                .unwrap();
            let ddl = std::fs::read_to_string(path).unwrap();
            let mut tx = store.pool().begin().await.unwrap();
            let start = Instant::now();
            sqlx::raw_sql(&ddl).execute(&mut *tx).await.unwrap();
            let lock: String = sqlx::query_scalar(
                "SELECT mode FROM pg_locks
                 WHERE relation = 'memories'::regclass AND pid = pg_backend_pid()",
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            let lock_ms = start.elapsed().as_secs_f64() * 1000.0;
            let bytes_after: i64 = sqlx::query_scalar("SELECT pg_total_relation_size('memories')")
                .fetch_one(store.pool())
                .await
                .unwrap();
            println!(
                "Migration {lock} held for at most {lock_ms:.2} ms. Added {} bytes.",
                bytes_after - bytes_before
            );

            let saved = store
                .save(
                    "reader",
                    save_input(json!({
                        "kind": "note",
                        "scope": "project",
                        "title": "Route with signalDispatcher",
                        "summary": "Connect the invented routing function to the signal bus.",
                        "reason": "Exercise a write from the old Store against the added index."
                    })),
                    filter.context.as_ref().unwrap(),
                )
                .await
                .unwrap();
            let cards = store
                .search("reader", "signalDispatcher", None, 5, 1200, &filter)
                .await
                .unwrap();
            assert!(cards.results.iter().any(|card| card.id == saved.id));
            println!("Pre-migration Store saved and found a new memory with the index installed.");
        }
    } else {
        let related = ConsoleFilter {
            project_id: Some("fixture".into()),
            scope: None,
            kind: None,
            statuses: Vec::new(),
            trust: None,
            branch: None,
            q: Some("quartz_queue.rs".into()),
            mode: ConsoleMatch::Related,
            pinned: false,
            used: None,
            grouped: false,
            page: 1,
            page_size: 25,
            see_forgotten: false,
            include_archived: false,
        };
        let page = store.console_memories("reader", &related).await.unwrap();
        assert_eq!(page.total, 2);
        assert_eq!(page.memories[0].id, "exact-filename");
        assert_eq!(page.memories[1].id, "quartz-path");
        let unrelated = ConsoleFilter {
            project_id: None,
            q: Some("nebulistic renderer".into()),
            ..related
        };
        let page = store.console_memories("reader", &unrelated).await.unwrap();
        assert_eq!(page.total, 0);

        sqlx::query(
            "UPDATE memories SET title = 'ghostBuffer shadowCache' WHERE memory_id = 'transfer'",
        )
        .execute(store.pool())
        .await
        .unwrap();
        let cards = store
            .search("reader", "ghost cache", None, 5, 1200, &filter)
            .await
            .unwrap();
        // Cards that hold "cache" in their text may come back; the one with a piece on each of
        // two names must not.
        assert!(
            cards.results.iter().all(|card| card.id != "transfer"),
            "{:?}",
            cards.results
        );

        let mut embedding = vec![0.0; 384];
        embedding[1] = 1.0;
        let encoded = serde_json::to_string(&embedding).unwrap();
        sqlx::query("UPDATE memories SET embedding = $1::vector WHERE memory_id = 'cache-path'")
            .bind(encoded)
            .execute(store.pool())
            .await
            .unwrap();
        let mut query = vec![0.0; 384];
        query[0] = 1.0;
        let cards = store
            .search("reader", "snapshot writer", Some(&query), 5, 1200, &filter)
            .await
            .unwrap();
        // The match by pieces is far in meaning from the query, so the gate drops it.
        assert!(
            cards.results.iter().all(|card| card.id != "cache-path"),
            "{:?}",
            cards.results
        );
        sqlx::query("UPDATE memories SET embedding = $1::vector WHERE memory_id = 'cache'")
            .bind(serde_json::to_string(&embedding).unwrap())
            .execute(store.pool())
            .await
            .unwrap();
        let cards = store
            .search("reader", "CacheWriter", Some(&query), 5, 1200, &filter)
            .await
            .unwrap();
        assert_eq!(
            cards.results.first().map(|card| card.id.as_str()),
            Some("cache")
        );
    }
    db.finish().await;
}

/// Random base64url, as in a signed URL or a data blob. It does not compress.
fn random_token(len: usize) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            ALPHABET[(state % 64) as usize] as char
        })
        .collect()
}

#[tokio::test]
async fn a_long_token_is_saved_and_the_rest_of_the_text_stays_findable() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("reader").await;
    let detail = format!(
        "Signed path lib/blob_reader.rs and {} end",
        random_token(4000)
    );
    let saved = db
        .store
        .save(
            &me,
            save_input(json!({
                "kind": "note",
                "scope": "personal",
                "title": "Signed download address",
                "summary": "The address of the invented download service.",
                "detail": detail,
            })),
            &WorkContext::default(),
        )
        .await
        .unwrap();
    let cards = db
        .store
        .search(&me, "blobReader", None, 5, 1200, &Filter::default())
        .await
        .unwrap();
    assert_eq!(cards.results.first().map(|card| &card.id), Some(&saved.id));
    db.finish().await;
}

/// Saves one note per title and returns a search that gives the card ids in order.
async fn notes(db: &TestDb, titles: &[&str]) -> (String, Vec<String>) {
    let me = db.person("reader").await;
    let mut ids = Vec::new();
    for title in titles {
        let saved = db
            .store
            .save(
                &me,
                save_input(json!({
                    "kind": "note",
                    "scope": "personal",
                    "title": title,
                    "summary": "An invented note about the lab."
                })),
                &WorkContext::default(),
            )
            .await
            .unwrap();
        ids.push(saved.id);
    }
    (me, ids)
}

async fn found(db: &TestDb, me: &str, query: &str) -> Vec<String> {
    db.store
        .search(me, query, None, 5, 1200, &Filter::default())
        .await
        .unwrap()
        .results
        .into_iter()
        .map(|card| card.id)
        .collect()
}

#[tokio::test]
async fn hyphenated_file_names_are_code_names() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (me, ids) = notes(
        &db,
        &[
            "Edit deploy/docker-compose.yml",
            "Layout in src/ui/user-card.tsx",
            "A well-known limit applies",
        ],
    )
    .await;
    assert_eq!(
        found(&db, &me, "docker-compose.yml").await,
        [ids[0].clone()]
    );
    assert_eq!(found(&db, &me, "user-card.tsx").await, [ids[1].clone()]);
    // A hyphenated word with no extension stays a plain word.
    let cards = db
        .store
        .search(&me, "well-known", None, 5, 1200, &Filter::default())
        .await
        .unwrap();
    assert_eq!(cards.results[0].id, ids[2]);
    assert!(!cards.results[0].why.as_deref().unwrap().contains("code"));
    db.finish().await;
}

#[tokio::test]
async fn one_letter_and_empty_pieces_do_not_block_a_match() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (me, ids) = notes(
        &db,
        &[
            "Call cache_key first",
            "Module init_hook runs",
            "Use OAuthClientPool here",
        ],
    )
    .await;
    assert_eq!(found(&db, &me, "_cache_key").await, [ids[0].clone()]);
    assert_eq!(found(&db, &me, "__init__").await, [ids[1].clone()]);
    // `O` is dropped, so `auth` and `client` must be on one name.
    assert_eq!(found(&db, &me, "OAuthClient").await, [ids[2].clone()]);
    // No piece is left: only the exact name is looked up.
    assert!(found(&db, &me, "_a_b").await.is_empty());
    db.finish().await;
}

#[tokio::test]
async fn pieces_do_not_push_out_a_card_with_half_the_words() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (me, ids) = notes(
        &db,
        &[
            "Retry is capped at three attempts",
            "Job one lives in lib/one/retry_limit.rs",
            "Job two lives in lib/two/retry_limit.rs",
            "Job three lives in lib/three/retry_limit.rs",
            "Job four lives in lib/four/retry_limit.rs",
            "Job five lives in lib/five/retry_limit.rs",
        ],
    )
    .await;
    let cards = found(&db, &me, "retry limit").await;
    assert_eq!(cards.len(), 5);
    assert_eq!(cards[0], ids[0]);
    db.finish().await;
}

#[tokio::test]
async fn the_current_project_stays_first_except_for_an_exact_name() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("reader").await;
    let mut contexts = Vec::new();
    for name in ["here", "there"] {
        let (project, _) = db
            .store
            .init_project(&me, &format!("local:{name}"), Some(&format!("E2E {name}")))
            .await
            .unwrap();
        contexts.push(WorkContext {
            project_id: Some(project.project_id),
            ..WorkContext::default()
        });
    }
    let mut ids = Vec::new();
    for (context, title) in [
        (&contexts[0], "Retry is capped at three attempts"),
        (&contexts[1], "The job lives in lib/job/retry_limit.rs"),
        (&contexts[1], "Change retry_limit with care"),
    ] {
        let saved = db
            .store
            .save(
                &me,
                save_input(json!({
                    "kind": "note",
                    "scope": "project",
                    "title": title,
                    "summary": "An invented note about the lab."
                })),
                context,
            )
            .await
            .unwrap();
        ids.push(saved.id);
    }
    let filter = Filter {
        context: Some(contexts[0].clone()),
        projects: vec![contexts[1].project_id.clone().unwrap()],
        ..Filter::default()
    };
    let order = async |query: &str| {
        db.store
            .search(&me, query, None, 5, 1200, &filter)
            .await
            .unwrap()
            .results
            .into_iter()
            .map(|card| card.id)
            .collect::<Vec<_>>()
    };
    let words = order("retry limit").await;
    assert_eq!(words[0], ids[0], "{words:?}");
    let name = order("retry_limit").await;
    assert_eq!(name[..2], [ids[2].clone(), ids[0].clone()], "{name:?}");
    db.finish().await;
}

/// Rows written directly, so each has exactly the state under test.
async fn row(db: &TestDb, id: &str, owner: &str, scope: &str, status: &str, title: &str) {
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary,
                               status, evidence_hash, identity_hash)
         VALUES ($1, $2, CASE WHEN $3 = 'project' THEN 'shared' END, $3, 'note', $5, '', $4, $1, $1)",
    )
    .bind(id)
    .bind(owner)
    .bind(scope)
    .bind(status)
    .bind(title)
    .execute(db.store.pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn the_code_lookup_keeps_the_access_rules() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("reader").await;
    let other = db.person("other").await;
    sqlx::query(
        "INSERT INTO projects (project_id, owner_id, repository, name)
         VALUES ('shared', $1, 'example.test/shared', 'E2E Shared')",
    )
    .bind(&me)
    .execute(db.store.pool())
    .await
    .unwrap();
    sqlx::query("INSERT INTO project_members (project_id, person_id) VALUES ('shared', $1)")
        .bind(&me)
        .execute(db.store.pool())
        .await
        .unwrap();
    for (id, owner, scope, status, title) in [
        ("forgot", &me, "personal", "forgotten", "forgottenLedger"),
        ("held", &me, "personal", "held", "heldLedger"),
        ("old", &me, "personal", "superseded", "replacedLedger"),
        ("new", &me, "personal", "active", "The ledger moved"),
        ("kept", &me, "personal", "superseded", "keptAwayLedger"),
        ("gone", &me, "personal", "forgotten", "The newer ledger"),
        ("mine", &me, "personal", "active", "ownLedger"),
        ("theirs", &other, "personal", "active", "privateLedger"),
        ("library", &other, "global", "active", "libraryLedger"),
        ("team", &me, "project", "active", "teamLedger"),
        ("chat", &me, "personal", "active", "chatLedger"),
    ] {
        row(&db, id, owner, scope, status, title).await;
    }
    sqlx::query(
        "INSERT INTO links (source_id, target_id, relation, origin)
         VALUES ('new', 'old', 'supersedes', 'agent'), ('gone', 'kept', 'supersedes', 'agent')",
    )
    .execute(db.store.pool())
    .await
    .unwrap();
    let chat = "c".repeat(64);
    sqlx::query("UPDATE memories SET chat_id_hash = $1 WHERE memory_id = 'chat'")
        .bind(&chat)
        .execute(db.store.pool())
        .await
        .unwrap();

    for hidden in [
        "forgottenLedger",
        "heldLedger",
        "keptAwayLedger",
        "privateLedger",
        "chatLedger",
    ] {
        // By the whole name and by its pieces.
        assert!(found(&db, &me, hidden).await.is_empty(), "{hidden}");
        let pieces = hidden.replace("Ledger", " ledger").to_lowercase();
        let cards = found(&db, &me, &pieces).await;
        assert!(
            !cards
                .iter()
                .any(|id| ["forgot", "held", "kept", "theirs", "chat"].contains(&id.as_str())),
            "{pieces}: {cards:?}"
        );
    }
    // The same names cut another way follow the same rules.
    for (cut, id) in [
        ("forgotten_ledger", "forgot"),
        ("held_ledger", "held"),
        ("kept-away-ledger", "kept"),
        ("private_ledger", "theirs"),
        ("chat_ledger", "chat"),
    ] {
        let cards = found(&db, &me, cut).await;
        assert!(!cards.iter().any(|card| card == id), "{cut}: {cards:?}");
    }
    assert!(found(&db, &me, "own-ledger").await.contains(&"mine".into()));
    assert!(
        !found(&db, &other, "team_ledger")
            .await
            .contains(&"team".into())
    );
    assert_eq!(found(&db, &me, "replacedLedger").await, ["new"]);
    assert_eq!(found(&db, &me, "ownLedger").await, ["mine"]);
    assert_eq!(found(&db, &me, "libraryLedger").await, ["library"]);
    // Not a member: the project card is the reader's own project only.
    assert!(found(&db, &other, "teamLedger").await.is_empty());
    assert!(found(&db, &other, "ownLedger").await.is_empty());

    let in_chat = Filter {
        context: Some(WorkContext {
            chat: Some(
                serde_json::from_value(
                    json!({"platform": "telegram", "kind": "dm", "chat_id_hash": chat}),
                )
                .unwrap(),
            ),
            ..WorkContext::default()
        }),
        ..Filter::default()
    };
    let cards = db
        .store
        .search(&me, "chatLedger", None, 5, 1200, &in_chat)
        .await
        .unwrap();
    assert_eq!(cards.results[0].id, "chat");
    db.finish().await;
}

#[tokio::test]
async fn votes_and_meaning_order_a_match_by_pieces() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (me, ids) = notes(
        &db,
        &[
            "Retry is capped at three attempts",
            "The job lives in lib/job/retry_limit.rs",
        ],
    )
    .await;
    let (half, pieces) = (&ids[0], &ids[1]);
    db.store.feedback(&me, half, Vote::Helpful).await.unwrap();
    db.store.feedback(&me, pieces, Vote::Wrong).await.unwrap();
    let cards = found(&db, &me, "retry limit").await;
    assert_eq!(cards, [half.clone(), pieces.clone()]);
    db.store.feedback(&me, half, Vote::Wrong).await.unwrap();
    db.store.feedback(&me, pieces, Vote::Helpful).await.unwrap();
    let cards = found(&db, &me, "retry limit").await;
    assert_eq!(cards, [pieces.clone(), half.clone()]);

    // A card close in meaning, with no word in common, stays above the match by pieces.
    let meaning = db
        .store
        .save(
            &me,
            save_input(json!({
                "kind": "note",
                "scope": "personal",
                "title": "Give up after repeated failures",
                "summary": "An invented note about the lab."
            })),
            &WorkContext::default(),
        )
        .await
        .unwrap()
        .id;
    let axis = |x: f32| {
        let mut vector = vec![0.0; 384];
        vector[0] = x;
        vector[1] = (1.0 - x * x).sqrt();
        vector
    };
    for (id, x) in [(&meaning, 1.0), (pieces, 0.4)] {
        sqlx::query("UPDATE memories SET embedding = $1::vector WHERE memory_id = $2")
            .bind(serde_json::to_string(&axis(x)).unwrap())
            .bind(id)
            .execute(db.store.pool())
            .await
            .unwrap();
    }
    let cards = db
        .store
        .search(
            &me,
            "retry limit",
            Some(&axis(1.0)),
            5,
            1200,
            &Filter::default(),
        )
        .await
        .unwrap();
    let order: Vec<_> = cards.results.iter().map(|card| card.id.clone()).collect();
    let place = |id: &String| order.iter().position(|seen| seen == id).unwrap();
    assert!(place(&meaning) < place(pieces), "{order:?}");
    db.finish().await;
}

#[tokio::test]
async fn long_and_odd_input_is_safe() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let many = "ab_".repeat(600);
    let odd = [
        "_".to_owned(),
        "__".to_owned(),
        "...".to_owned(),
        ".env".to_owned(),
        "-".to_owned(),
        "a.b.c.d.e".to_owned(),
        "x_y_z".to_owned(),
        "naïve_parser".to_owned(),
        "'; DROP TABLE memories; --".to_owned(),
        "((( [a-z]+ \\ %_% )))".to_owned(),
        "a/b/c".to_owned(),
        format!("{}end", "part_".repeat(46)),
        many.clone(),
        "word ".repeat(300),
    ];
    let me = db.person("reader").await;
    let saved = db
        .store
        .save(
            &me,
            save_input(json!({
                "kind": "note",
                "scope": "personal",
                "title": "Odd names in one note",
                "summary": "An invented note about the lab.",
                "detail": format!("{} {many}", odd[..12].join(" "))
            })),
            &WorkContext::default(),
        )
        .await
        .unwrap();
    for query in &odd {
        db.store
            .search(&me, query, None, 5, 1200, &Filter::default())
            .await
            .unwrap_or_else(|error| panic!("{query:?}: {error}"));
    }
    assert_eq!(
        found(&db, &me, "naïve_parser").await,
        std::slice::from_ref(&saved.id)
    );
    db.finish().await;
}

#[tokio::test]
async fn names_cut_another_way_find_each_other() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (me, ids) = notes(
        &db,
        &[
            "The OAuthClient refreshes sessions",
            "Build oauth_client from settings",
            "Read it in lib/auth/github_token.rs",
            "Ask api.GitHubToken for a new one",
            "Pick the database with PostgreSQL",
            "Open a tcp_serversocket",
            "Set reserve_rate for uploads",
            "Start server.rs first",
        ],
    )
    .await;
    let mut related = ConsoleFilter {
        project_id: None,
        scope: None,
        kind: None,
        statuses: Vec::new(),
        trust: None,
        branch: None,
        q: None,
        mode: ConsoleMatch::Related,
        pinned: false,
        used: None,
        grouped: false,
        page: 1,
        page_size: 25,
        see_forgotten: false,
        include_archived: false,
    };
    for (query, expected) in [
        ("OAuthClient", &ids[0..2]),
        ("oauth_client", &ids[0..2]),
        ("oauth-client", &ids[0..2]),
        ("oauth client", &ids[0..2]),
        ("oauth\tclient", &ids[0..2]),
        ("GitHubToken", &ids[2..4]),
        ("github_token", &ids[2..4]),
        ("github token", &ids[2..4]),
        ("git hub token", &ids[2..4]),
        ("postgre_sql", &ids[4..5]),
        ("git hub needle", &ids[0..0]),
        // A plain word gets nothing that only holds it inside a longer word.
        ("server", &ids[7..8]),
    ] {
        let mut expected = expected.to_vec();
        expected.sort();
        let mut cards = found(&db, &me, query).await;
        cards.sort();
        assert_eq!(cards, expected, "{query}");

        related.q = Some(query.into());
        let page = db.store.console_memories(&me, &related).await.unwrap();
        let mut memories: Vec<_> = page.memories.into_iter().map(|memory| memory.id).collect();
        memories.sort();
        assert_eq!(memories, expected, "Related: {query}");
    }
    db.finish().await;
}
