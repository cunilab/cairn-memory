use cairn_core::capture::WorkContext;
use cairn_core::memory::{EntityKind, Relation, Scope, Status};
use cairn_core::process::jobs::JobKind;
use cairn_core::retrieve::brief::{BriefBudget, PROMPT_MAX_BYTES};
use cairn_core::retrieve::filter::Filter;
use cairn_core::retrieve::graph::GraphFilter;
use cairn_core::retrieve::hybrid::fuse;
use cairn_store::retrieve::{ALIASES_IN_SEARCH, Narrow, RecallFacts};
use cairn_store::testing::{TestDb, rule, save_input};

/// A unit vector with `weight` on axis 0 and the rest on axis `axis`, so cosine to axis 0 is `weight`.
fn tilted(weight: f32, axis: usize) -> Vec<f32> {
    let mut v = vec![0.0; 384];
    v[0] = weight;
    v[axis] = (1.0 - weight * weight).sqrt();
    v
}

async fn current_embedding_hash(store: &cairn_store::Store, id: &str) -> String {
    store
        .embed_items(&[id.to_owned()])
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.alias_ord.is_none())
        .unwrap()
        .source_hash
}

#[tokio::test]
async fn code_name_searches_share_a_single_connection() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("reader").await;
    let (project, _) = db
        .store
        .init_project(&me, "local:code-pool", Some("E2E Code pool"))
        .await
        .unwrap();
    let context = WorkContext {
        project_id: Some(project.project_id),
        ..WorkContext::default()
    };
    let saved = db
        .store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "note",
                "scope": "project",
                "title": "Use amberReader",
                "summary": "Read events through the project input adapter."
            })),
            &context,
        )
        .await
        .unwrap();
    let store = db.limited_store(1).await;
    let filter = Filter {
        context: Some(context),
        ..Filter::default()
    };
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let search = || store.search(&me, "amber reader", None, 5, 1200, &filter);
        let (first, second, third, fourth) = tokio::join!(search(), search(), search(), search());
        for result in [first, second, third, fourth] {
            let cards = result.unwrap();
            assert_eq!(cards.results.first().map(|card| &card.id), Some(&saved.id));
        }
    })
    .await
    .expect("searches completed through the single connection");
    store.pool().close().await;
    db.finish().await;
}

#[tokio::test]
async fn embeddings_upsert_by_source_hash() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let id = store
        .save(&me, rule("Embed me"), &WorkContext::default())
        .await
        .unwrap()
        .id;

    let pending = store.pending_embeddings(10).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert!(
        pending[0]
            .text
            .starts_with("Embed me\nEmbed me\nEmbed me\n")
    );

    assert!(
        store
            .upsert_embedding(&id, &pending[0].source_hash, &tilted(1.0, 1))
            .await
            .unwrap()
    );
    assert!(
        !store
            .upsert_embedding(&id, &pending[0].source_hash, &tilted(1.0, 2))
            .await
            .unwrap(),
        "same hash is a no-op"
    );
    assert_eq!(
        store.embedding_source_hash(&id).await.unwrap().as_deref(),
        Some(pending[0].source_hash.as_str())
    );
    assert!(
        !store
            .upsert_embedding(&id, "other-hash", &tilted(1.0, 2))
            .await
            .unwrap(),
        "a stale hash cannot replace the vector"
    );
    sqlx::query(
        "UPDATE memories SET summary='An updated summary for embedding' WHERE memory_id=$1",
    )
    .bind(&id)
    .execute(store.pool())
    .await
    .unwrap();
    let new_hash = current_embedding_hash(&db.store, &id).await;
    assert!(
        store
            .upsert_embedding(&id, &new_hash, &tilted(1.0, 2))
            .await
            .unwrap()
    );
    assert!(store.pending_embeddings(10).await.unwrap().is_empty());
    assert!(
        store.upsert_embedding(&id, "h", &[1.0, 0.0]).await.is_err(),
        "wrong dimensions"
    );
    assert!(
        store
            .upsert_embedding("mem_missing", "h", &tilted(1.0, 1))
            .await
            .is_ok_and(|written| !written)
    );

    // Saving enqueued the embed job; a written vector enqueued consolidate.
    assert_eq!(store.claim_jobs(JobKind::Embed, 5).await.unwrap().len(), 1);
    assert_eq!(
        store
            .claim_jobs(JobKind::Consolidate, 5)
            .await
            .unwrap()
            .len(),
        1
    );
    db.finish().await;
}

#[tokio::test]
async fn candidate_channels_respect_visibility_and_fuse() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let other = db.person("other").await;
    let work = WorkContext {
        files: vec!["crates/store/src/lib.rs".into()],
        ..WorkContext::default()
    };
    let pool = store
        .save(&me, save_input(serde_json::json!({"kind":"fact","title":"Connection pool","summary":"The pool sets search_path on connect.","reason":"r and the test says why"})), &work)
        .await
        .unwrap()
        .id;
    let unrelated = store
        .save(&me, rule("Naming"), &WorkContext::default())
        .await
        .unwrap()
        .id;
    for (id, vector) in [(&pool, tilted(1.0, 1)), (&unrelated, tilted(0.2, 2))] {
        store
            .upsert_embedding(id, &current_embedding_hash(&db.store, id).await, &vector)
            .await
            .unwrap();
    }

    let mine = store.member_projects(&me).await.unwrap();
    let theirs = store.member_projects(&other).await.unwrap();
    let lexical = store
        .lexical_candidates(&me, &mine, "pool search_path", 10, &Narrow::NONE)
        .await
        .unwrap();
    assert_eq!(
        lexical
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        [pool.as_str()]
    );
    let by_entity = store
        .entity_candidates(
            &me,
            &mine,
            &["crates/store/src/lib.rs".to_owned()],
            10,
            &Narrow::NONE,
        )
        .await
        .unwrap();
    assert_eq!(by_entity, [(pool.clone(), 1.0)]);
    let semantic = store
        .vector_candidates(&me, &mine, &tilted(1.0, 1), 10, &Narrow::NONE)
        .await
        .unwrap();
    assert_eq!(semantic[0].0, pool);
    assert!(semantic[0].1 > 0.99 && semantic[1].1 < 0.5);

    for channel in [
        store
            .lexical_candidates(&other, &theirs, "pool", 10, &Narrow::NONE)
            .await
            .unwrap(),
        store
            .entity_candidates(
                &other,
                &theirs,
                &["crates/store/src/lib.rs".to_owned()],
                10,
                &Narrow::NONE,
            )
            .await
            .unwrap(),
        store
            .vector_candidates(&other, &theirs, &tilted(1.0, 1), 10, &Narrow::NONE)
            .await
            .unwrap(),
    ] {
        assert!(channel.is_empty(), "another person's memories never appear");
    }
    let fused = fuse(vec![lexical, by_entity, semantic]);
    assert_eq!(fused[0].0, pool);
    assert!(
        store
            .lexical_candidates(&me, &mine, "   ", 10, &Narrow::NONE)
            .await
            .unwrap()
            .is_empty(),
        "blank query matches nothing"
    );
    db.finish().await;
}

/// A deterministic 384-dimension vector with no structure, from a seed.
fn noise(seed: u64) -> Vec<f32> {
    let raw = raw_noise(seed);
    let norm = raw.iter().map(|x| x * x).sum::<f32>().sqrt();
    raw.into_iter().map(|x| x / norm).collect()
}

fn raw_noise(seed: u64) -> Vec<f32> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..384)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % 2001) as f32 / 1000.0 - 1.0
        })
        .collect()
}

/// `(owner, scope, rows)` groups of synthetic memories `m1..` with deterministic noise vectors and
/// a file entity each, then the HNSW index built over them (faster than row by row) and ANALYZE.
async fn synthetic(db: &TestDb, groups: &[(&str, &str, i32)]) {
    sqlx::raw_sql("DROP INDEX memories_embedding_hnsw")
        .execute(db.store.pool())
        .await
        .unwrap();
    let mut first = 1;
    for (owner, scope, rows) in groups {
        sqlx::query(
            "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, reason, fields,
                                   evidence, evidence_hash, identity_hash, embedding, embedding_model,
                                   embedding_source)
             SELECT 'm' || n, $1, $2, 'fact', 'topic zeta' || n || 'x',
                    repeat('summary words and some filler text ', 6),
                    repeat('a reason that explains why this was saved ', 12),
                    jsonb_build_object('source', repeat('where the fact came from ', 8)),
                    ARRAY['crates/store/src/lib.rs'], 'e', 'i' || n,
                    (SELECT array_agg(((hashtext(n::text || ':' || d::text) % 2001) / 1000.0)::float4 ORDER BY d)
                       FROM generate_series(1, 384) d)::vector, 'm', 'h'
               FROM generate_series($3, $4) n",
        )
        .bind(owner)
        .bind(scope)
        .bind(first)
        .bind(first + rows - 1)
        .execute(db.store.pool())
        .await
        .unwrap();
        first += rows;
    }
    sqlx::query(
        "INSERT INTO entities (memory_id, kind, name) SELECT memory_id, 'file', 'src/file' || substr(memory_id, 2) || '.rs' FROM memories",
    )
    .execute(db.store.pool())
    .await
    .unwrap();
    sqlx::raw_sql(
        "CREATE INDEX memories_embedding_hnsw ON memories USING hnsw (embedding vector_cosine_ops)
             WHERE embedding IS NOT NULL AND status IN ('active','stale')",
    )
    .execute(db.store.pool())
    .await
    .unwrap();
    // VACUUM empties the GIN pending list, which the planner would otherwise charge to the index.
    for statement in ["VACUUM ANALYZE memories", "ANALYZE entities"] {
        sqlx::raw_sql(statement)
            .execute(db.store.pool())
            .await
            .unwrap();
    }
}

/// The plan of `sql` with binds `$1 person`, `$2 text`, `$3 projects`, `$4 limit`.
/// Lexical SQL also binds `$5` extra terms.
async fn explain(store: &cairn_store::Store, sql: &str, person: &str, text: &str) -> String {
    let statement = format!("EXPLAIN (FORMAT TEXT) {sql}");
    let mut query = sqlx::query_scalar::<_, String>(&statement)
        .bind(person)
        .bind(text)
        .bind(Vec::<String>::new())
        .bind(64_i64);
    if sql.contains("$5") {
        query = query.bind("");
    }
    let plan: Vec<String> = query.fetch_all(store.pool()).await.unwrap();
    plan.join("\n")
}

#[tokio::test]
async fn vector_filter_inside_scan() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let p = db.person("p").await;
    let mut others = Vec::new();
    for name in ["q", "r", "s", "t"] {
        others.push(db.person(name).await);
    }
    // P owns 200 of 10,000 rows (2 %); everything else belongs to four other people.
    synthetic(
        &db,
        &[
            (&p, "personal", 200),
            (&others[0], "personal", 3000),
            (&others[1], "personal", 3000),
            (&others[2], "personal", 2000),
            (&others[3], "personal", 1800),
        ],
    )
    .await;
    // The owner btree would answer this selective filter exactly; take it away so the HNSW
    // index is the only ordered path, and keep the planner off a sequential scan.
    sqlx::raw_sql("DROP INDEX memories_owner_idx, memories_project_idx, memories_global_idx, memories_identity_idx, memories_expiry_idx")
        .execute(store.pool())
        .await
        .unwrap();
    let url = format!("{}?options=-c%20enable_seqscan%3Doff", db.url());
    let indexed = cairn_store::Store::connect(&url, store.schema())
        .await
        .unwrap();
    let query = noise(999_999);
    let projects = indexed.member_projects(&p).await.unwrap();

    let plan = explain(
        &indexed,
        &cairn_store::retrieve::vector_sql(&Narrow::NONE),
        &p,
        &vector_literal(&query),
    )
    .await;
    assert!(plan.contains("memories_embedding_hnsw"), "{plan}");

    let found = indexed
        .vector_candidates(&p, &projects, &query, 64, &Narrow::NONE)
        .await
        .unwrap();
    assert_eq!(found.len(), 64, "a 2 % owner still gets K rows");
    assert!(
        found.windows(2).all(|w| w[0].1 >= w[1].1),
        "ordered by cosine"
    );
    let owners: Vec<String> =
        sqlx::query_scalar("SELECT owner_id FROM memories WHERE memory_id = ANY($1)")
            .bind(found.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>())
            .fetch_all(store.pool())
            .await
            .unwrap();
    assert!(
        owners.iter().all(|owner| owner == &p),
        "another person's memories never come from the vector channel"
    );

    // The exact answer, by a sequential scan and sort.
    let mut tx = store.pool().begin().await.unwrap();
    sqlx::raw_sql("SET LOCAL enable_indexscan = off; SET LOCAL enable_bitmapscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    let exact: Vec<String> = sqlx::query_scalar::<_, String>(&format!(
        "SELECT memory_id FROM ({}) r",
        cairn_store::retrieve::vector_sql(&Narrow::NONE)
    ))
    .bind(&p)
    .bind(vector_literal(&query))
    .bind(&projects)
    .bind(64_i64)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    let ids: Vec<&str> = found.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, exact.iter().map(String::as_str).collect::<Vec<_>>());
    indexed.pool().close().await;
    db.finish().await;
}

#[tokio::test]
async fn plans_use_the_hnsw_gin_and_entity_indexes() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let heavy = db.person("heavy").await;
    // `heavy` owns nothing but sees the 5,000 global rows: half the table.
    synthetic(&db, &[(&me, "global", 5000), (&me, "personal", 5000)]).await;
    let vector = vector_literal(&noise(7));
    let plan = explain(
        store,
        &cairn_store::retrieve::vector_sql(&Narrow::NONE),
        &heavy,
        &vector,
    )
    .await;
    assert!(plan.contains("memories_embedding_hnsw"), "{plan}");
    let plan = explain(
        store,
        &cairn_store::retrieve::lexical_sql(&Narrow::NONE),
        &heavy,
        "zeta77x",
    )
    .await;
    assert!(plan.contains("memories_search_idx"), "{plan}");
    let plan: Vec<String> = sqlx::query_scalar("EXPLAIN SELECT memory_id FROM entities WHERE name = ANY(ARRAY['src/file77.rs','src/file1.rs'])")
        .fetch_all(store.pool())
        .await
        .unwrap();
    assert!(plan.join("\n").contains("entities_lookup_idx"), "{plan:?}");

    // The real channels run on the same data.
    let projects = store.member_projects(&heavy).await.unwrap();
    assert_eq!(
        store
            .entity_candidates(
                &me,
                &projects,
                &["src/file77.rs".to_owned()],
                5,
                &Narrow::NONE
            )
            .await
            .unwrap(),
        [("m77".to_owned(), 1.0)]
    );
    assert_eq!(
        store
            .lexical_candidates(&heavy, &projects, "zeta77x", 5, &Narrow::NONE)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .vector_candidates(&heavy, &projects, &noise(7), 64, &Narrow::NONE)
            .await
            .unwrap()
            .len(),
        64
    );
    db.finish().await;
}

#[tokio::test]
async fn lexical_reads_and_as_or_with_coverage_unless_negated() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let work = WorkContext::default();
    let only_drop = store
        .save(&me, save_input(serde_json::json!({"kind":"fact","title":"Drop table policy","summary":"Dropping a table needs two approvals.","reason":"r and the test says why"})), &work)
        .await
        .unwrap()
        .id;
    let guitar = store
        .save(&me, save_input(serde_json::json!({"kind":"fact","title":"Guitar tuning for drop D","summary":"Tune the low string down a whole step.","reason":"r and the test says why"})), &work)
        .await
        .unwrap()
        .id;
    let projects = store.member_projects(&me).await.unwrap();

    let query = "guitar tuning for drop D";
    let found = store
        .lexical_candidates(&me, &projects, query, 10, &Narrow::NONE)
        .await
        .unwrap();
    let ids: Vec<&str> = found.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(
        ids.first(),
        Some(&guitar.as_str()),
        "the full match ranks first"
    );
    assert!(
        ids.contains(&only_drop.as_str()),
        "one shared word is a candidate: {ids:?}"
    );

    let loaded = store
        .load_candidates(
            &me,
            &projects,
            &[only_drop.clone(), guitar.clone()],
            query,
            None,
        )
        .await
        .unwrap();
    let coverage = |id: &str| loaded.iter().find(|c| c.memory.id == id).unwrap().coverage;
    // The query's lexemes are guitar, tune, drop and d: one of four. (The spec's 0.33 counted three.)
    assert!(
        (coverage(&only_drop) - 0.25).abs() < 1e-6,
        "{}",
        coverage(&only_drop)
    );
    assert!((coverage(&guitar) - 1.0).abs() < 1e-6);
    assert!(
        loaded.iter().all(|c| c.cosine.is_none()),
        "no query vector, no cosine"
    );

    // A negation keeps AND semantics: both words are required and the excluded one forbidden.
    let negated = store
        .lexical_candidates(&me, &projects, "drop table -guitar", 10, &Narrow::NONE)
        .await
        .unwrap();
    assert_eq!(
        negated
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        [only_drop.as_str()]
    );
    let strict = store
        .lexical_candidates(&me, &projects, "guitar table -tuning", 10, &Narrow::NONE)
        .await
        .unwrap();
    assert!(
        strict.is_empty(),
        "AND of guitar and table matches no memory: {strict:?}"
    );
    db.finish().await;
}

#[tokio::test]
async fn candidate_load_reports_cosine_and_skips_unsearchable() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let work = WorkContext::default();
    let near = store.save(&me, rule("near"), &work).await.unwrap().id;
    let far = store.save(&me, rule("far"), &work).await.unwrap().id;
    let no_vector = store.save(&me, rule("none"), &work).await.unwrap().id;
    let gone = store.save(&me, rule("gone"), &work).await.unwrap().id;
    store
        .upsert_embedding(
            &near,
            &current_embedding_hash(&db.store, &near).await,
            &tilted(0.9, 1),
        )
        .await
        .unwrap();
    store
        .upsert_embedding(
            &far,
            &current_embedding_hash(&db.store, &far).await,
            &tilted(0.2, 2),
        )
        .await
        .unwrap();
    store.forget(&me, &gone).await.unwrap();
    let projects = store.member_projects(&me).await.unwrap();
    let ids = [
        near.clone(),
        far.clone(),
        no_vector.clone(),
        gone.clone(),
        "mem_missing".to_owned(),
    ];
    let probe = tilted(1.0, 1);
    let loaded = store
        .load_candidates(&me, &projects, &ids, "unrelated words", Some(&probe))
        .await
        .unwrap();
    let cosine = |id: &str| loaded.iter().find(|c| c.memory.id == id).map(|c| c.cosine);
    assert!((cosine(&near).unwrap().unwrap() - 0.9).abs() < 1e-4);
    assert!((cosine(&far).unwrap().unwrap() - 0.2).abs() < 1e-4);
    assert_eq!(cosine(&no_vector), Some(None));
    assert_eq!(cosine(&gone), None, "forgotten is not loaded");
    assert_eq!(loaded.len(), 3);
    assert!(loaded.iter().all(|c| c.coverage == 0.0));
    assert!(
        loaded
            .iter()
            .all(|c| (c.memory.created_us - c.memory.created_at * 1_000_000).abs() <= 500_000),
        "created_us is created_at in microseconds (created_at rounds to the nearest second)"
    );
    db.finish().await;
}

#[tokio::test]
async fn forgotten_superseded_and_expired_are_never_searchable() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let work = WorkContext {
        files: vec!["src/gone.rs".into()],
        ..WorkContext::default()
    };
    let mut ids = Vec::new();
    for title in [
        "alpha marker",
        "beta marker",
        "gamma marker",
        "delta marker",
    ] {
        ids.push(
            store
                .save(&me, save_input(serde_json::json!({"kind":"fact","title":title,"summary":"marker text is a summary of the test","reason":"r and the test says why"})), &work)
                .await
                .unwrap()
                .id,
        );
        store
            .upsert_embedding(
                ids.last().unwrap(),
                &current_embedding_hash(&db.store, ids.last().unwrap()).await,
                &tilted(1.0, ids.len()),
            )
            .await
            .unwrap();
    }
    let projects = store.member_projects(&me).await.unwrap();
    let channels = || async {
        (
            store
                .lexical_candidates(&me, &projects, "marker", 10, &Narrow::NONE)
                .await
                .unwrap()
                .len(),
            store
                .entity_candidates(
                    &me,
                    &projects,
                    &["src/gone.rs".to_owned()],
                    10,
                    &Narrow::NONE,
                )
                .await
                .unwrap()
                .len(),
            store
                .vector_candidates(&me, &projects, &tilted(1.0, 1), 10, &Narrow::NONE)
                .await
                .unwrap()
                .len(),
        )
    };
    assert_eq!(channels().await, (4, 4, 4));
    store.forget(&me, &ids[0]).await.unwrap();
    sqlx::query("UPDATE memories SET status = 'superseded' WHERE memory_id = $1")
        .bind(&ids[1])
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE memories SET expires_at = now() - interval '1 second' WHERE memory_id = $1",
    )
    .bind(&ids[2])
    .execute(store.pool())
    .await
    .unwrap();
    assert_eq!(
        channels().await,
        (3, 3, 3),
        "superseded and old rows stay searchable; forgotten does not"
    );
    sqlx::query(
        "UPDATE memories SET status = 'active', stale_cause = 'missing' WHERE memory_id = $1",
    )
    .bind(&ids[3])
    .execute(store.pool())
    .await
    .unwrap();
    assert_eq!(channels().await, (3, 3, 3), "stale stays searchable");
    db.finish().await;
}

/// Owner, project member, non-member and a global memory, through lexical, entity, vector and
/// neighbour channels.
#[tokio::test]
async fn visibility_matrix_for_all_four_channels() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let owner = db.person("owner").await;
    let member = db.person("member").await;
    let outsider = db.person("outsider").await;
    let (project, _) = store
        .init_project(&owner, "github.com/acme/matrix", None)
        .await
        .unwrap();
    store
        .join_project(&member, &project.project_id, None)
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project.project_id.clone()),
        files: vec!["src/matrix.rs".into()],
        ..WorkContext::default()
    };
    let (owner_ref, work_ref) = (&owner, &work);
    let save = |scope: &'static str, title: &'static str| async move {
        store
            .save(
                owner_ref,
                save_input(serde_json::json!({"kind":"fact","scope":scope,"title":title,"summary":"matrix probe is a summary of the test","reason":"r and the test says why"})),
                work_ref,
            )
            .await
            .unwrap()
            .id
    };
    let personal = save("personal", "personal matrix").await;
    let shared = save("project", "project matrix").await;
    let global = save("global", "global matrix").await;
    let seed = save("global", "link seed").await;
    for id in [&personal, &shared, &global, &seed] {
        store
            .upsert_embedding(
                id,
                &current_embedding_hash(&db.store, id).await,
                &tilted(1.0, 1),
            )
            .await
            .unwrap();
    }
    for target in [&personal, &shared, &global] {
        sqlx::query("INSERT INTO links (source_id, target_id, relation, origin) VALUES ($1, $2, 'relates', 'agent')")
            .bind(&seed)
            .bind(target)
            .execute(store.pool())
            .await
            .unwrap();
    }
    let seeds = [(seed.clone(), 1.0_f32)];
    let sorted = |mut ids: Vec<String>| {
        ids.sort();
        ids
    };
    let ids = |rows: Vec<(String, f32)>| sorted(rows.into_iter().map(|(id, _)| id).collect());
    for (person, visible) in [
        (&owner, vec![&personal, &shared, &global]),
        (&member, vec![&shared, &global]),
        (&outsider, vec![&global]),
    ] {
        let projects = store.member_projects(person).await.unwrap();
        // The seed is global, so lexical and vector also find it; the neighbour channel skips it.
        let neighbours_want = sorted(visible.iter().map(|id| (*id).clone()).collect());
        let channel_want = sorted(
            visible
                .iter()
                .map(|id| (*id).clone())
                .chain([seed.clone()])
                .collect(),
        );
        // Library entries carry no checkout and name no repo files, so the file entity
        // channel never finds them.
        let entity_want = sorted(
            visible
                .iter()
                .map(|id| (*id).clone())
                .filter(|id| id != &global)
                .collect(),
        );
        let lexical = ids(store
            .lexical_candidates(person, &projects, "matrix", 10, &Narrow::NONE)
            .await
            .unwrap());
        let entity = ids(store
            .entity_candidates(
                person,
                &projects,
                &["src/matrix.rs".to_owned()],
                10,
                &Narrow::NONE,
            )
            .await
            .unwrap());
        let vector = ids(store
            .vector_candidates(person, &projects, &tilted(1.0, 1), 10, &Narrow::NONE)
            .await
            .unwrap());
        let neighbours = ids(store
            .neighbours(person, &projects, &seeds, &Narrow::NONE)
            .await
            .unwrap());
        assert_eq!(lexical, channel_want, "lexical for {person}");
        assert_eq!(entity, entity_want, "entity for {person}");
        assert_eq!(vector, channel_want, "vector for {person}");
        assert_eq!(neighbours, neighbours_want, "neighbours for {person}");
    }
    db.finish().await;
}

/// Neighbour search skips an automatic relates link and keeps every other edge.
#[tokio::test]
async fn neighbour_search_skips_automatic_relates_links() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let owner = db.person("owner").await;
    let (project, _) = store
        .init_project(&owner, "local:e2e-auto-relates", Some("E2E Auto relates"))
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project.project_id.clone()),
        ..WorkContext::default()
    };
    let save = |title: &'static str| {
        let work = work.clone();
        let owner = owner.clone();
        async move {
            store
                .save(
                    &owner,
                    save_input(serde_json::json!({
                        "kind": "fact",
                        "scope": "project",
                        "title": title,
                        "summary": format!("{title} stands apart from the other facts"),
                        "reason": "the test stores a fact so a link has two ends",
                    })),
                    &work,
                )
                .await
                .unwrap()
                .id
        }
    };
    let seed = save("Quartz seed for links").await;
    let off_topic = save("Astronomy stays off topic").await;
    let manual = save("Manual relates stays linked").await;
    let fixed = save("Fixes link stays in search").await;
    for (target, relation, origin) in [
        (&off_topic, "relates", "auto"),
        (&manual, "relates", "agent"),
        (&fixed, "fixes", "auto"),
    ] {
        sqlx::query(
            "INSERT INTO links (source_id, target_id, relation, origin) VALUES ($1, $2, $3, $4)",
        )
        .bind(&seed)
        .bind(target)
        .bind(relation)
        .bind(origin)
        .execute(store.pool())
        .await
        .unwrap();
    }
    let projects = store.member_projects(&owner).await.unwrap();
    let neighbours: Vec<String> = store
        .neighbours(&owner, &projects, &[(seed.clone(), 1.0)], &Narrow::NONE)
        .await
        .unwrap()
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    // An auto relates link to an off-topic memory is not a neighbour.
    assert!(!neighbours.contains(&off_topic));
    // A manual relates link is still a neighbour.
    assert!(neighbours.contains(&manual));
    // An automatic fixes link is still a neighbour.
    assert!(neighbours.contains(&fixed));
    let graph = store
        .graph(&owner, &GraphFilter::default(), None, false)
        .await
        .unwrap();
    // The graph endpoint still lists the automatic relates link.
    assert!(graph.edges.iter().any(|edge| {
        edge.relation == Relation::Relates && edge.source_id == seed && edge.target_id == off_topic
    }));
    db.finish().await;
}

#[tokio::test]
async fn hook_context_counts_shown_and_search_counts_seen() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let work = WorkContext {
        files: vec!["src/usage.rs".into()],
        ..WorkContext::default()
    };
    let id = store
        .save(&me, save_input(serde_json::json!({"kind":"preference","scope":"personal","title":"Usage probe words","summary":"ledger audit trail is a summary of the test","reason":"r and the test says why"})), &work)
        .await
        .unwrap()
        .id;
    let usage = || async {
        sqlx::query_as::<_, (i32, i32, bool, bool)>(
            "SELECT shown, fetched, last_shown_at IS NOT NULL, last_used_at IS NOT NULL
             FROM usage WHERE memory_id = $1",
        )
        .bind(&id)
        .fetch_one(store.pool())
        .await
        .unwrap()
    };
    assert_eq!(usage().await, (0, 0, false, false));
    let brief = store
        .brief(&me, &work, Some("s1"), BriefBudget::Extended)
        .await
        .unwrap();
    assert_eq!(brief.memory_ids, std::slice::from_ref(&id));
    assert!(
        brief
            .text
            .contains(&format!(r#"{{"id":"{id}","title":"Usage probe words"}}"#)),
        "{}",
        brief.text
    );
    assert_eq!(usage().await, (1, 0, true, false));
    let repeat = store
        .brief(&me, &work, Some("s1"), BriefBudget::Extended)
        .await
        .unwrap();
    assert!(repeat.text.is_empty());
    let topic = store
        .topic(&me, "src/usage.rs", &work, Some("s1"))
        .await
        .unwrap();
    assert!(topic.notes.is_empty() && topic.card.is_none());
    assert_eq!(usage().await, (1, 0, true, false));

    let topic = store
        .topic(&me, "src/usage.rs", &work, Some("s2"))
        .await
        .unwrap();
    assert_eq!(topic.memory_ids, std::slice::from_ref(&id));
    assert_eq!(topic.notes[0].why, "file src/usage.rs");
    let repeat = store
        .topic(&me, "src/usage.rs", &work, Some("s2"))
        .await
        .unwrap();
    assert!(repeat.notes.is_empty() && repeat.card.is_none());
    assert_eq!(usage().await, (2, 0, true, false));
    let cards = store
        .search(
            &me,
            "ledger audit",
            None,
            5,
            1200,
            &cairn_core::retrieve::filter::Filter::default(),
        )
        .await
        .unwrap();
    assert_eq!(cards.results.first().map(|c| &c.id), Some(&id));
    assert_eq!(usage().await, (2, 0, true, false));
    let seen: i32 = sqlx::query_scalar("SELECT seen FROM usage WHERE memory_id = $1")
        .bind(&id)
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(seen, 1);
    sqlx::query(
        "UPDATE session_shown SET shown_at = now() - interval '8 days' WHERE session_id = 's1'",
    )
    .execute(store.pool())
    .await
    .unwrap();
    store.sweep().await.unwrap();
    let retained: Vec<String> =
        sqlx::query_scalar("SELECT session_id FROM session_shown WHERE person_id = $1")
            .bind(&me)
            .fetch_all(store.pool())
            .await
            .unwrap();
    assert_eq!(retained, ["s2"]);
    assert_eq!(usage().await, (2, 0, true, false));
    db.finish().await;
}

#[tokio::test]
async fn migration_requires_pgvector_0_8() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let version: String =
        sqlx::query_scalar("SELECT extversion FROM pg_extension WHERE extname = 'vector'")
            .fetch_one(db.store.pool())
            .await
            .unwrap();
    let parts: Vec<u32> = version.split('.').map(|p| p.parse().unwrap()).collect();
    assert!(
        parts >= vec![0, 8, 0],
        "pgvector {version} is older than the migration requires"
    );
    // The guard raises for an older version: run its test with a lowered bound.
    let guard = include_str!("../../../migrations/0003_retrieval.sql");
    let block = &guard[guard.find("DO $$").unwrap()..guard.find("END $$;").unwrap() + 7];
    let refused = sqlx::raw_sql(&block.replace("'{0,8,0}'", "'{99,0,0}'"))
        .execute(db.store.pool())
        .await;
    assert!(refused.is_err_and(|e| e.to_string().contains("pgvector >= 0.8.0 required")));
    db.finish().await;
}

#[tokio::test]
async fn consolidate_supersedes_in_cohort_and_relates_in_band() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let other = db.person("other").await;
    let work = WorkContext::default();
    let mut ids = Vec::new();
    for title in ["alpha", "beta", "gamma", "delta"] {
        let mut input = rule(title);
        input.evidence = vec![format!("evidence-{title}")];
        ids.push(store.save(&me, input, &work).await.unwrap().id);
    }
    let (alpha, beta, gamma, delta) = (
        ids[0].clone(),
        ids[1].clone(),
        ids[2].clone(),
        ids[3].clone(),
    );
    // A fact with the same vector as alpha: other kind, so no cohort.
    let fact = store
        .save(
            &me,
            save_input(
                serde_json::json!({"kind":"fact","title":"same text","summary":"s is a summary of the test","reason":"r and the test says why"}),
            ),
            &work,
        )
        .await
        .unwrap()
        .id;
    // The same vector under another owner.
    let theirs = store.save(&other, rule("theirs"), &work).await.unwrap().id;
    // A global rule of mine: other scope.
    let mut global = rule("global");
    global.scope = Some(Scope::Global);
    let global = store.save(&me, global, &work).await.unwrap().id;

    store
        .upsert_embedding(
            &alpha,
            &current_embedding_hash(&db.store, &alpha).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    store
        .upsert_embedding(
            &beta,
            &current_embedding_hash(&db.store, &beta).await,
            &tilted(0.95, 1),
        )
        .await
        .unwrap(); // cos 0.95 to alpha: supersede
    store
        .upsert_embedding(
            &gamma,
            &current_embedding_hash(&db.store, &gamma).await,
            &tilted(0.80, 2),
        )
        .await
        .unwrap(); // 0.80: relates only
    store
        .upsert_embedding(
            &delta,
            &current_embedding_hash(&db.store, &delta).await,
            &tilted(0.30, 3),
        )
        .await
        .unwrap(); // 0.30: left alone
    for id in [&fact, &theirs, &global] {
        store
            .upsert_embedding(
                id,
                &current_embedding_hash(&db.store, id).await,
                &tilted(1.0, 1),
            )
            .await
            .unwrap();
    }

    // beta is newer and close, so it relates to alpha. Save-time merge, not consolidate, absorbs it.
    let outcome = store.consolidate_memory(&beta).await.unwrap();
    assert!(outcome.superseded.is_empty(), "{outcome:?}");
    assert!(outcome.related.contains(&alpha), "{outcome:?}");
    let alpha_memory = store.get(&me, &alpha).await.unwrap();
    assert_eq!(alpha_memory.status, Status::Active);
    let beta_memory = store.get(&me, &beta).await.unwrap();
    assert_eq!(beta_memory.status, Status::Active);
    assert_eq!(beta_memory.evidence, ["evidence-beta"]);
    assert_eq!(beta_memory.evidence_count, 1);
    assert!(
        beta_memory
            .links
            .iter()
            .any(|l| l.auto && l.source == beta && l.target == alpha)
    );
    for untouched in [&fact, &theirs, &global] {
        let m = store.visible_memories(&me, false).await.unwrap();
        assert!(
            m.iter()
                .filter(|m| &m.id == untouched)
                .all(|m| m.status == Status::Active)
        );
    }
    assert_eq!(
        store.get(&other, &theirs).await.unwrap().status,
        Status::Active
    );

    // gamma (0.80 to alpha) relates. Both alpha and beta are still active.
    let gamma_outcome = store.consolidate_memory(&gamma).await.unwrap();
    assert!(gamma_outcome.superseded.is_empty());
    let delta_outcome = store.consolidate_memory(&delta).await.unwrap();
    assert!(delta_outcome.superseded.is_empty() && delta_outcome.related.is_empty());

    // Running it again changes nothing.
    assert_eq!(
        store.consolidate_memory(&beta).await.unwrap(),
        Default::default()
    );

    // A declared contradiction is never overridden.
    let mut disputing = rule("epsilon");
    disputing.contradicts = Some(beta.clone());
    let epsilon = store.save(&me, disputing, &work).await.unwrap().id;
    store
        .upsert_embedding(
            &epsilon,
            &current_embedding_hash(&db.store, &epsilon).await,
            &tilted(0.97, 1),
        )
        .await
        .unwrap();
    let disputed = store.consolidate_memory(&epsilon).await.unwrap();
    assert!(
        disputed.superseded.is_empty() && !disputed.related.contains(&beta),
        "{disputed:?}"
    );
    assert_eq!(store.get(&me, &beta).await.unwrap().status, Status::Active);
    db.finish().await;
}

#[tokio::test]
async fn relates_band_adds_one_auto_link() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let a = store
        .save(&me, rule("first"), &WorkContext::default())
        .await
        .unwrap()
        .id;
    let b = store
        .save(&me, rule("second"), &WorkContext::default())
        .await
        .unwrap()
        .id;
    store
        .upsert_embedding(
            &a,
            &current_embedding_hash(&db.store, &a).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    store
        .upsert_embedding(
            &b,
            &current_embedding_hash(&db.store, &b).await,
            &tilted(0.80, 2),
        )
        .await
        .unwrap();
    let outcome = store.consolidate_memory(&b).await.unwrap();
    assert_eq!(outcome.related, std::slice::from_ref(&a));
    assert!(outcome.superseded.is_empty());
    assert_eq!(
        store.consolidate_memory(&a).await.unwrap().related.len(),
        0,
        "the pair is linked once"
    );
    let memory = store.get(&me, &a).await.unwrap();
    assert_eq!(memory.status, Status::Active);
    assert_eq!(memory.links.len(), 1);
    assert!(memory.links[0].auto);
    db.finish().await;
}

fn vector_literal(vector: &[f32]) -> String {
    let items: Vec<String> = vector.iter().map(f32::to_string).collect();
    format!("[{}]", items.join(","))
}

/// `count` bare memories written by SQL, `newer_by` seconds ahead of now so they sort first.
async fn bulk_memories(
    db: &TestDb,
    owner: &str,
    scope: (&str, Option<&str>),
    kind: &str,
    count: i32,
    newer_by: i32,
) {
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary, evidence_hash,
                               identity_hash, fields, updated_at)
         SELECT 'bulk_' || $1 || '_' || $3 || '_' || i, $1, $4, $2, $3, 'bulk ' || i, 's', 'e',
                'bulk_' || $1 || '_' || $3 || '_' || i,
                CASE WHEN $3 = 'handoff' THEN '{\"next_steps\":[\"x\"]}'::jsonb ELSE '{}'::jsonb END,
                now() + make_interval(secs => $6)
           FROM generate_series(1, $5) i",
    )
    .bind(owner)
    .bind(scope.0)
    .bind(kind)
    .bind(scope.1)
    .bind(count)
    .bind(f64::from(newer_by))
    .execute(db.store.pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn consolidate_finds_a_duplicate_among_many_other_peoples_vectors() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let other = db.person("other").await;
    let work = WorkContext::default();
    let a = db.store.save(&me, rule("alpha"), &work).await.unwrap().id;
    let b = db.store.save(&me, rule("beta"), &work).await.unwrap().id;
    db.store
        .upsert_embedding(
            &a,
            &current_embedding_hash(&db.store, &a).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    db.store
        .upsert_embedding(
            &b,
            &current_embedding_hash(&db.store, &b).await,
            &tilted(0.95, 1),
        )
        .await
        .unwrap();
    // 200 rows of another person, all closer to beta than alpha is: more than hnsw's ef_search
    // window of 40, so an index scan that filters afterwards never reaches alpha.
    bulk_memories(&db, &other, ("personal", None), "rule", 200, 0).await;
    bulk_memories(&db, &me, ("personal", None), "rule", 200, 0).await;
    // Distinct vectors, since pgvector stores identical ones once. Others sit closer to beta than
    // alpha does; mine sit far away.
    sqlx::query(
        "UPDATE memories m SET embedding_model = 'm', embedding_source = 'h',
                embedding = (SELECT array_agg(CASE d WHEN 1 THEN 0.97::float4 WHEN 2 THEN 0.243::float4
                                         ELSE (abs(hashtext(m.memory_id || d::text)) % 1000 / 100000.0)::float4 END ORDER BY d)
                   FROM generate_series(1, 384) d)::vector
          WHERE m.owner_id = $1 AND m.memory_id LIKE 'bulk%'",
    )
    .bind(&other)
    .execute(db.store.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE memories SET embedding_model = 'm', embedding_source = 'h', embedding = $1::vector
          WHERE owner_id = $2 AND memory_id LIKE 'bulk%'",
    )
    .bind(vector_literal(&tilted(0.1, 2)))
    .bind(&me)
    .execute(db.store.pool())
    .await
    .unwrap();
    sqlx::query("ANALYZE memories")
        .execute(db.store.pool())
        .await
        .unwrap();
    // On a large table the planner takes the hnsw index for this query. Force that plan here:
    // no other index on memories, and a pool of its own that avoids seq, merge and hash joins.
    sqlx::raw_sql("DROP INDEX memories_owner_idx, memories_project_idx, memories_branch_idx, memories_identity_idx")
        .execute(db.store.pool())
        .await
        .unwrap();
    let url = format!(
        "{}?options=-c%20enable_seqscan%3Doff%20-c%20enable_mergejoin%3Doff%20-c%20enable_hashjoin%3Doff",
        db.url()
    );
    let indexed = cairn_store::Store::connect(&url, db.store.schema())
        .await
        .unwrap();
    let outcome = indexed.consolidate_memory(&b).await.unwrap();
    assert!(outcome.superseded.is_empty(), "{outcome:?}");
    assert_eq!(outcome.related, std::slice::from_ref(&a), "{outcome:?}");
    indexed.pool().close().await;
    db.finish().await;
}

#[tokio::test]
async fn consolidate_does_not_merge_across_projects() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let (one, _) = store
        .init_project(&me, "github.com/acme/one", None)
        .await
        .unwrap();
    let (two, _) = store
        .init_project(&me, "github.com/acme/two", None)
        .await
        .unwrap();
    let in_project = |id: &str| WorkContext {
        project_id: Some(id.into()),
        ..WorkContext::default()
    };
    let a = store
        .save(&me, rule("alpha"), &in_project(&one.project_id))
        .await
        .unwrap()
        .id;
    let b = store
        .save(&me, rule("beta"), &in_project(&two.project_id))
        .await
        .unwrap()
        .id;
    let c = store
        .save(&me, rule("gamma"), &in_project(&one.project_id))
        .await
        .unwrap()
        .id;
    for (id, weight) in [(&a, 1.0), (&b, 0.95), (&c, 0.96)] {
        store
            .upsert_embedding(
                id,
                &current_embedding_hash(&db.store, id).await,
                &tilted(weight, 1),
            )
            .await
            .unwrap();
    }
    // Same owner, scope and kind; only the project differs. Beta may not touch alpha or gamma.
    let outcome = store.consolidate_memory(&b).await.unwrap();
    assert!(
        outcome.superseded.is_empty() && outcome.related.is_empty(),
        "{outcome:?}"
    );
    assert_eq!(store.get(&me, &a).await.unwrap().status, Status::Active);
    // Within one project the same pair relates, and is not superseded.
    let outcome = store.consolidate_memory(&c).await.unwrap();
    assert!(outcome.superseded.is_empty(), "{outcome:?}");
    assert_eq!(outcome.related, std::slice::from_ref(&a), "{outcome:?}");
    db.finish().await;
}

#[tokio::test]
async fn brief_keeps_project_rules_among_many_global_rules() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let other = db.person("other").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/cairn", None)
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project.project_id.clone()),
        ..WorkContext::default()
    };
    store.save(&me, rule("keep me"), &work).await.unwrap();
    bulk_memories(&db, &other, ("global", None), "rule", 520, 60).await;
    let brief = store
        .brief(&me, &work, None, BriefBudget::Extended)
        .await
        .unwrap()
        .text;
    assert!(brief.contains("keep me"), "{brief}");
    db.finish().await;
}

#[tokio::test]
async fn job_counts_only_my_jobs() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let other = db.person("other").await;
    store
        .save(&me, rule("mine"), &WorkContext::default())
        .await
        .unwrap();
    store
        .save(&other, rule("theirs one"), &WorkContext::default())
        .await
        .unwrap();
    store
        .save(&other, rule("theirs two"), &WorkContext::default())
        .await
        .unwrap();
    store
        .enqueue_job(
            JobKind::Distill,
            &cairn_core::process::jobs::distill_key(&other, "s1"),
        )
        .await
        .unwrap();
    assert_eq!(store.person_job_counts(&me).await.unwrap().0, 2);
    assert_eq!(store.person_job_counts(&other).await.unwrap().0, 5);
    db.finish().await;
}

#[tokio::test]
async fn enqueue_missing_embeddings_covers_every_batch() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    bulk_memories(&db, &me, ("personal", None), "rule", 8, 0).await;
    assert_eq!(store.enqueue_missing_embeddings(3).await.unwrap(), 8);
    assert_eq!(
        store.enqueue_missing_embeddings(3).await.unwrap(),
        0,
        "already queued"
    );
    assert_eq!(store.job_snapshot().await.unwrap().pending, 8);
    db.finish().await;
}

#[tokio::test]
async fn concurrent_consolidation_of_a_mutual_pair_never_fails() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    for round in 0..12 {
        let a = store
            .save(&me, rule(&format!("a{round}")), &WorkContext::default())
            .await
            .unwrap()
            .id;
        let b = store
            .save(&me, rule(&format!("b{round}")), &WorkContext::default())
            .await
            .unwrap()
            .id;
        store
            .upsert_embedding(
                &a,
                &current_embedding_hash(&db.store, &a).await,
                &tilted(1.0, 1),
            )
            .await
            .unwrap();
        store
            .upsert_embedding(
                &b,
                &current_embedding_hash(&db.store, &b).await,
                &tilted(0.95, 1),
            )
            .await
            .unwrap();
        let (left, right) =
            tokio::join!(store.consolidate_memory(&a), store.consolidate_memory(&b));
        left.unwrap();
        right.unwrap();
        // Keep the next round's pair out of this one's cohort.
        sqlx::query("UPDATE memories SET kind = 'fact' WHERE memory_id = ANY($1)")
            .bind([&a, &b])
            .execute(store.pool())
            .await
            .unwrap();
    }
    db.finish().await;
}

#[tokio::test]
async fn topic_notes_match_the_file_entity_exactly_and_prefer_the_project() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let stranger = db.person("stranger").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/cairn", None)
        .await
        .unwrap();
    let project_id = project.project_id.clone();
    let on = |file: &str, in_project: bool| WorkContext {
        files: vec![file.to_owned()],
        project_id: in_project.then(|| project_id.clone()),
        ..WorkContext::default()
    };
    let note = |title: &str, scope: &str, kind: &str| {
        save_input(
            serde_json::json!({"kind": kind, "scope": scope, "title": title, "summary": format!("{title} summary for the test"), "reason": "r and the test says why"}),
        )
    };
    let ours = store
        .save(
            &me,
            note("Project rule", "project", "rule"),
            &on("src/a.rs", true),
        )
        .await
        .unwrap()
        .id;
    store
        .save(
            &me,
            note("Personal one", "personal", "fact"),
            &on("src/a.rs", false),
        )
        .await
        .unwrap();
    store
        .save(
            &me,
            note("Personal two", "personal", "fact"),
            &on("src/a.rs", false),
        )
        .await
        .unwrap();
    let newest = store
        .save(
            &me,
            note("Personal three", "personal", "fact"),
            &on("src/a.rs", false),
        )
        .await
        .unwrap()
        .id;
    store
        .save(
            &me,
            note("Other file", "personal", "fact"),
            &on("src/ab.rs", false),
        )
        .await
        .unwrap();

    let context = WorkContext {
        project_id: Some(project.project_id.clone()),
        ..WorkContext::default()
    };
    // Four memories name the file, so one card names the first two: project first, newest next.
    let topic = store.topic(&me, "src/a.rs", &context, None).await.unwrap();
    assert!(topic.notes.is_empty());
    let card = topic.card.expect("card");
    assert!(
        card.contains(&format!("2/4 shown \u{2014} rule Project rule (id {ours}) [0d]; fact Personal three (id {newest}) [0d]")),
        "{card}"
    );
    for (who, path) in [(&me, "src/a"), (&stranger, "src/a.rs")] {
        let topic = store.topic(who, path, &context, None).await.unwrap();
        assert!(topic.notes.is_empty() && topic.card.is_none());
    }

    // Handoffs and inactive notes are never topic notes; asking never counts as a fetch.
    sqlx::query("UPDATE memories SET kind = 'handoff' WHERE memory_id = $1")
        .bind(&newest)
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE memories SET status = 'superseded' WHERE memory_id = $1")
        .bind(&ours)
        .execute(store.pool())
        .await
        .unwrap();
    let topic = store
        .topic(&me, "src/a.rs", &WorkContext::default(), None)
        .await
        .unwrap();
    assert!(topic.card.is_none() && topic.notes.len() == 2);
    assert!(topic.notes.iter().all(|n| n.id != newest && n.id != ours));
    let fetched: i64 = sqlx::query_scalar("SELECT coalesce(sum(fetched), 0)::bigint FROM usage")
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(fetched, 0);
    db.finish().await;
}

#[tokio::test]
async fn topic_ranks_kind_then_votes_then_recency_and_matches_symbols() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("topic-ranking").await;
    let work = WorkContext {
        symbols: vec!["queue::take_lock".into()],
        ..WorkContext::default()
    };
    let mut ids = Vec::new();
    for (title, kind) in [
        ("Helpful queue rule", "rule"),
        ("Older queue rule", "rule"),
        ("Newest queue rule", "rule"),
        ("Queue decision", "decision"),
        ("Queue fact", "fact"),
    ] {
        ids.push(store.save(&me, save_input(serde_json::json!({
            "kind":kind, "scope":"personal", "title":title, "summary":"Hold the state lock before claiming a job.",
            "reason":"Concurrent claims share one queue.",
            "fields": if kind == "decision" { serde_json::json!({"context": "Worker lock ordering"}) } else { serde_json::json!({}) }
        })), &work).await.unwrap().id);
    }
    for id in [&ids[0], &ids[4]] {
        store
            .feedback(&me, id, cairn_store::memory::Vote::Helpful)
            .await
            .unwrap();
    }
    let session = Some("symbols");
    let first = store
        .topic(&me, "src/unrelated.rs", &work, session)
        .await
        .unwrap();
    assert_eq!(first.memory_ids, [ids[0].clone(), ids[2].clone()]);
    assert!(!first.card.unwrap().contains("(why:"));
    let second = store
        .topic(&me, "src/unrelated.rs", &work, session)
        .await
        .unwrap();
    assert_eq!(second.memory_ids, [ids[1].clone(), ids[3].clone()]);
    let third = store
        .topic(&me, "src/unrelated.rs", &work, session)
        .await
        .unwrap();
    assert_eq!(third.memory_ids, [ids[4].clone()]);
    assert_eq!(third.notes[0].why, "symbol queue::take_lock");
    assert!(
        store
            .topic(&me, "src/unrelated.rs", &WorkContext::default(), None)
            .await
            .unwrap()
            .notes
            .is_empty()
    );
    db.finish().await;
}

fn topic_save(kind: &str, scope: &str, title: &str) -> cairn_core::memory::SaveInput {
    let fields = match kind {
        "gotcha" => serde_json::json!({
            "symptom": "the folder note fills the slot",
            "cause": "the opened file ranks after kind",
            "fix": "rank the opened file first"
        }),
        "decision" => serde_json::json!({"context": "which note the opened file shows"}),
        _ => serde_json::json!({}),
    };
    save_input(serde_json::json!({
        "kind": kind,
        "scope": scope,
        "title": title,
        "summary": format!("{title} is stored so the topic order can be checked."),
        "reason": "the opened file should outrank a note about its folder",
        "fields": fields
    }))
}

fn on_file(project: Option<&str>, file: &str) -> WorkContext {
    WorkContext {
        files: vec![file.to_owned()],
        project_id: project.map(str::to_owned),
        ..WorkContext::default()
    }
}

async fn e2e_project(store: &cairn_store::Store, person: &str, slug: &str) -> String {
    store
        .init_project(
            person,
            &format!("github.com/acme/{slug}"),
            Some(&format!("E2E {slug}")),
        )
        .await
        .unwrap()
        .0
        .project_id
}

async fn topic_ids(
    store: &cairn_store::Store,
    person: &str,
    path: &str,
    context: &WorkContext,
) -> Vec<String> {
    let topic = store.topic(person, path, context, None).await.unwrap();
    assert!(topic.card.is_none(), "two matches stay notes: {topic:?}");
    topic.notes.into_iter().map(|note| note.id).collect()
}

/// A folder gotcha is newer and a higher kind. The opened file's own decision still comes first.
#[tokio::test]
async fn topic_ranks_an_exact_file_ahead_of_a_folder_gotcha() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("file-tier").await;
    let project = e2e_project(store, &me, "topic-file").await;
    let exact = store
        .save(
            &me,
            topic_save("decision", "project", "Exact file decision"),
            &on_file(Some(&project), "src/jobs/claim_batch.rs"),
        )
        .await
        .unwrap()
        .id;
    let folder = store
        .save(
            &me,
            topic_save("gotcha", "project", "Folder gotcha for jobs"),
            &on_file(Some(&project), "src/jobs/retry.rs"),
        )
        .await
        .unwrap()
        .id;
    let ids = topic_ids(
        store,
        &me,
        "src/jobs/claim_batch.rs",
        &on_file(Some(&project), "src/jobs/claim_batch.rs"),
    )
    .await;
    assert_eq!(ids, [exact, folder]);
    db.finish().await;
}

/// A symbol match outranks a newer folder gotcha on the same read.
#[tokio::test]
async fn topic_ranks_a_symbol_ahead_of_a_folder_match() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("symbol-tier").await;
    let project = e2e_project(store, &me, "topic-symbol").await;
    let symbol_work = WorkContext {
        project_id: Some(project.clone()),
        symbols: vec!["quartz_claim".into()],
        ..WorkContext::default()
    };
    let symbol = store
        .save(
            &me,
            topic_save("decision", "project", "Symbol claim decision"),
            &symbol_work,
        )
        .await
        .unwrap()
        .id;
    let folder = store
        .save(
            &me,
            topic_save("gotcha", "project", "Folder gotcha beside symbol"),
            &on_file(Some(&project), "src/jobs/retry.rs"),
        )
        .await
        .unwrap()
        .id;
    let ids = topic_ids(store, &me, "src/jobs/claim_batch.rs", &symbol_work).await;
    assert_eq!(ids, [symbol, folder]);
    db.finish().await;
}

#[tokio::test]
async fn a_busy_file_keeps_its_file_note_and_best_visible_symbol_inside_the_topic_budget() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("busy-topic").await;
    let other = db.person("private-topic").await;
    let project = e2e_project(store, &me, "topic-busy").await;
    let private = e2e_project(store, &other, "topic-private").await;
    let file = "src/jobs/busy.rs";
    let file_note = store
        .save(
            &me,
            topic_save("decision", "project", "Lock before reserving a queue entry"),
            &on_file(Some(&project), file),
        )
        .await
        .unwrap();
    let mut best = None;
    let mut symbols = Vec::new();
    for index in 0..12 {
        let name = format!("busy_symbol_{index}_call");
        symbols.push(name.clone());
        let kind = if index == 3 { "gotcha" } else { "fact" };
        let saved = store
            .save(
                &me,
                topic_save(
                    kind,
                    "project",
                    &format!("Handle queue symbol number {index}"),
                ),
                &WorkContext {
                    project_id: Some(project.clone()),
                    symbols: vec![name],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        if index == 3 {
            best = Some(saved.id);
        }
    }
    let hidden = store
        .save(
            &other,
            topic_save("rule", "project", "Private project busy symbol rule"),
            &WorkContext {
                project_id: Some(private),
                symbols: vec![symbols[3].clone()],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project),
        symbols,
        ..Default::default()
    };
    let topic = store
        .topic_in(&me, file, &work, Some("busy-read"), None)
        .await
        .unwrap();
    let card = topic.card.as_deref().unwrap();
    assert!(card.len() <= 300 && !card.contains(&hidden.id), "{card}");
    assert_eq!(topic.memory_ids, [file_note.id, best.unwrap()], "{card}");
    let repeat = store
        .topic_in(&me, file, &work, Some("busy-read"), None)
        .await
        .unwrap();
    assert!(
        repeat
            .memory_ids
            .iter()
            .all(|id| !topic.memory_ids.contains(id))
    );
    db.finish().await;
}

/// The same relative path in another project does not outrank this project's folder note.
#[tokio::test]
async fn topic_ranks_this_project_ahead_of_another_projects_file() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("cross-project").await;
    let here = e2e_project(store, &me, "topic-here").await;
    let there = e2e_project(store, &me, "topic-there").await;
    let ours = store
        .save(
            &me,
            topic_save("decision", "project", "This project folder note"),
            &on_file(Some(&here), "src/app/other.tsx"),
        )
        .await
        .unwrap()
        .id;
    let theirs = store
        .save(
            &me,
            topic_save("gotcha", "project", "Other project exact file"),
            &on_file(Some(&there), "src/app/page.tsx"),
        )
        .await
        .unwrap()
        .id;
    let ids = topic_ids(
        store,
        &me,
        "src/app/page.tsx",
        &on_file(Some(&here), "src/app/page.tsx"),
    )
    .await;
    assert_eq!(ids, [ours, theirs]);
    db.finish().await;
}

/// A personal note saved with no project id stays ahead of a folder gotcha on the same file.
#[tokio::test]
async fn topic_does_not_demote_a_personal_note_on_the_exact_file() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("personal-file").await;
    let project = e2e_project(store, &me, "topic-personal").await;
    let personal = store
        .save(
            &me,
            topic_save("decision", "personal", "Personal exact file note"),
            &on_file(None, "src/jobs/owned.rs"),
        )
        .await
        .unwrap()
        .id;
    let stored: Option<String> =
        sqlx::query_scalar("SELECT project_id FROM memories WHERE memory_id = $1")
            .bind(&personal)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert!(stored.is_none());
    let folder = store
        .save(
            &me,
            topic_save("gotcha", "project", "Folder gotcha over personal"),
            &on_file(Some(&project), "src/jobs/sibling.rs"),
        )
        .await
        .unwrap()
        .id;
    let ids = topic_ids(
        store,
        &me,
        "src/jobs/owned.rs",
        &on_file(Some(&project), "src/jobs/owned.rs"),
    )
    .await;
    assert_eq!(ids, [personal, folder]);
    db.finish().await;
}

async fn mute_note(store: &cairn_store::Store, person: &str, id: &str) {
    sqlx::query(
        "INSERT INTO push_usage (person_id, memory_id, pushed, muted) VALUES ($1, $2, 3, true)",
    )
    .bind(person)
    .bind(id)
    .execute(store.pool())
    .await
    .unwrap();
}

/// Three unused pushes mute the note. Opening its own file still shows it.
#[tokio::test]
async fn topic_shows_a_muted_note_on_its_own_file() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("mute-own-file").await;
    let project = e2e_project(store, &me, "topic-mute-file").await;
    let own = store
        .save(
            &me,
            topic_save("gotcha", "project", "Muted note on its file"),
            &on_file(Some(&project), "src/jobs/owned.rs"),
        )
        .await
        .unwrap()
        .id;
    mute_note(store, &me, &own).await;
    let ids = topic_ids(
        store,
        &me,
        "src/jobs/owned.rs",
        &on_file(Some(&project), "src/jobs/owned.rs"),
    )
    .await;
    assert_eq!(ids, [own]);
    db.finish().await;
}

/// The own-file exception covers this project's notes and notes with no project. A muted note
/// about the same path from another project stays muted; an unmuted one still shows, last.
#[tokio::test]
async fn topic_own_file_mute_exception_stops_at_the_project() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("mute-project-reader").await;
    let other = db.person("mute-project-stranger").await;
    let a = e2e_project(store, &me, "topic-mute-a").await;
    let b = e2e_project(store, &me, "topic-mute-b").await;
    let path = "package.json";
    let save = |person: &str, kind: &str, scope: &str, title: &str, project: Option<&str>| {
        let (person, input, work) = (
            person.to_owned(),
            topic_save(kind, scope, title),
            on_file(project, path),
        );
        async move { store.save(&person, input, &work).await.unwrap().id }
    };
    let a_muted = save(
        &me,
        "gotcha",
        "project",
        "Muted note in project A",
        Some(&a),
    )
    .await;
    let free_muted = save(
        &me,
        "decision",
        "personal",
        "Muted note with no project",
        None,
    )
    .await;
    let b_muted = save(
        &me,
        "gotcha",
        "project",
        "Muted note in project B",
        Some(&b),
    )
    .await;
    let b_open = save(
        &me,
        "decision",
        "project",
        "Unmuted note in project B",
        Some(&b),
    )
    .await;
    let hidden = save(
        &other,
        "gotcha",
        "personal",
        "Someone else's muted note",
        None,
    )
    .await;
    for id in [&a_muted, &free_muted, &b_muted, &hidden] {
        mute_note(store, &me, id).await;
    }

    // Three notes show, so the reader gets a card for the first two. B's muted note is not one.
    let from_a = store
        .topic(&me, path, &on_file(Some(&a), path), None)
        .await
        .unwrap();
    assert_eq!(
        from_a.memory_ids,
        [a_muted, free_muted.clone()],
        "{from_a:?}"
    );
    let card = from_a.card.expect("three notes make a card");
    assert!(card.contains(": 2/3 shown"), "{card}");

    // With no project, only the note with no project keeps the exception; B's open note is last.
    let none = store
        .topic(&me, path, &on_file(None, path), None)
        .await
        .unwrap();
    assert!(none.card.is_none(), "{none:?}");
    assert_eq!(none.memory_ids, [free_muted, b_open]);
    db.finish().await;
}

/// A muted note on the opened file leads the card, and only the notes shown are charged a push.
#[tokio::test]
async fn topic_card_leads_with_a_muted_own_file_note_and_charges_only_what_it_shows() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("mute-card").await;
    let project = e2e_project(store, &me, "topic-mute-card").await;
    let path = "src/jobs/owned.rs";
    let own = store
        .save(
            &me,
            topic_save("decision", "project", "Muted own-file decision"),
            &on_file(Some(&project), path),
        )
        .await
        .unwrap()
        .id;
    let mut gotchas = Vec::new();
    for (title, file) in [
        ("Newer folder gotcha one", "src/jobs/a.rs"),
        ("Newer folder gotcha two", "src/jobs/b.rs"),
    ] {
        let id = store
            .save(
                &me,
                topic_save("gotcha", "project", title),
                &on_file(Some(&project), file),
            )
            .await
            .unwrap()
            .id;
        gotchas.push(id);
    }
    mute_note(store, &me, &own).await;
    let who = me.as_str();
    let pushed = |id: String| async move {
        sqlx::query_scalar::<_, i32>(
            "SELECT pushed FROM push_usage WHERE person_id = $1 AND memory_id = $2",
        )
        .bind(who)
        .bind(id)
        .fetch_optional(store.pool())
        .await
        .unwrap()
    };
    let work = on_file(Some(&project), path);
    let lead = "\u{2014} decision Muted own-file decision";

    // A full budget shows two notes: the own file first, then the newest folder note.
    let topic = store
        .topic(&me, path, &work, Some("card-full"))
        .await
        .unwrap();
    let card = topic.card.expect("three candidates make a card");
    assert!(card.contains(&format!("2/3 shown {lead}")), "{card}");
    assert_eq!(topic.memory_ids, [own.clone(), gotchas[1].clone()]);
    assert_eq!(pushed(own.clone()).await, Some(4));
    assert_eq!(pushed(gotchas[1].clone()).await, Some(1));
    assert_eq!(
        pushed(gotchas[0].clone()).await,
        None,
        "not shown, not charged"
    );

    // A session with one slot left shows the own file note alone.
    let fillers = {
        let mut ids = Vec::new();
        for i in 0..7 {
            let id = store
                .save(
                    &me,
                    topic_save("gotcha", "project", &format!("Filler note {i}")),
                    &on_file(Some(&project), &format!("src/other/f{i}.rs")),
                )
                .await
                .unwrap()
                .id;
            ids.push(id);
        }
        ids
    };
    sqlx::query(
        "INSERT INTO session_shown (person_id, session_id, memory_id, source)
         SELECT $1, 'card-tight', id, 'recall' FROM unnest($2::text[]) AS id",
    )
    .bind(&me)
    .bind(&fillers)
    .execute(store.pool())
    .await
    .unwrap();
    let topic = store
        .topic(&me, path, &work, Some("card-tight"))
        .await
        .unwrap();
    let card = topic.card.expect("three candidates make a card");
    assert!(card.contains(&format!("1/3 shown {lead}")), "{card}");
    assert_eq!(topic.memory_ids, std::slice::from_ref(&own));
    assert_eq!(pushed(own).await, Some(5));
    assert_eq!(pushed(gotchas[1].clone()).await, Some(1));
    assert_eq!(pushed(gotchas[0].clone()).await, None);
    db.finish().await;
}

/// A muted note stays hidden when the opened path matches only its folder or a symbol.
#[tokio::test]
async fn topic_hides_a_muted_note_matched_only_by_folder_or_symbol() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("mute-folder").await;
    let project = e2e_project(store, &me, "topic-mute-folder").await;
    let folder = store
        .save(
            &me,
            topic_save("gotcha", "project", "Muted folder gotcha"),
            &on_file(Some(&project), "src/jobs/sibling.rs"),
        )
        .await
        .unwrap()
        .id;
    let symbol_work = WorkContext {
        project_id: Some(project.clone()),
        symbols: vec!["quartz_claim".into()],
        ..WorkContext::default()
    };
    let symbol = store
        .save(
            &me,
            topic_save("decision", "project", "Muted symbol decision"),
            &symbol_work,
        )
        .await
        .unwrap()
        .id;
    mute_note(store, &me, &folder).await;
    mute_note(store, &me, &symbol).await;
    let topic = store
        .topic(&me, "src/jobs/owned.rs", &symbol_work, None)
        .await
        .unwrap();
    assert!(topic.notes.is_empty() && topic.card.is_none(), "{topic:?}");
    db.finish().await;
}

#[tokio::test]
async fn gate_drops_a_one_word_match_and_keeps_a_covered_one() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let work = WorkContext::default();
    let id = store
        .save(
            &me,
            save_input(serde_json::json!({"kind":"rule","scope":"personal","title":"Drop columns slowly","summary":"Drop a column one release after code stops using it.","reason":"r and the test says why"})),
            &work,
        )
        .await
        .unwrap()
        .id;
    let filter = cairn_core::retrieve::filter::Filter::default();
    let search = |query: &'static str| {
        let (store, me, filter) = (store, me.clone(), filter.clone());
        async move {
            store
                .search(&me, query, None, 5, 1200, &filter)
                .await
                .unwrap()
        }
    };
    // One of four query words ("drop") is shared: a candidate, but under the coverage bar.
    assert!(search("guitar tuning for drop D").await.results.is_empty());
    let found = search("drop column release").await;
    assert_eq!(found.results.first().map(|c| &c.id), Some(&id));
    db.finish().await;
}

/// Every scan node's actual row count in an `EXPLAIN (ANALYZE, FORMAT JSON)` plan.
fn scanned_rows(plan: &serde_json::Value, out: &mut Vec<u64>) {
    if let Some(kind) = plan["Node Type"].as_str()
        && kind.ends_with("Scan")
        && plan["Relation Name"] == "memories"
    {
        let of = |name: &str| plan[name].as_f64().unwrap() as u64;
        out.push(of("Actual Rows") * of("Actual Loops"));
    }
    for child in plan["Plans"].as_array().into_iter().flatten() {
        scanned_rows(child, out);
    }
}

/// A word that is in every row ("summary") must not make the OR channel rank every row: the
/// candidate set is capped before ranking, whatever the table size.
#[tokio::test]
async fn lexical_or_channel_caps_the_rows_it_ranks() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    synthetic(&db, &[(&me, "global", 10_000)]).await;
    let projects = store.member_projects(&me).await.unwrap();
    let plan: Vec<serde_json::Value> = sqlx::query_scalar(&format!(
        "EXPLAIN (ANALYZE, FORMAT JSON) {}",
        cairn_store::retrieve::lexical_sql(&Narrow::NONE)
    ))
    .bind(&me)
    .bind("summary filler zeta77x")
    .bind(&projects)
    .bind(64_i64)
    .bind("")
    .fetch_all(store.pool())
    .await
    .unwrap();
    let mut rows = Vec::new();
    scanned_rows(&plan[0][0]["Plan"], &mut rows);
    let cap = cairn_store::retrieve::LEXICAL_MATCH_CAP as u64;
    assert!(
        rows.iter().all(|r| *r <= cap),
        "a scan read more than {cap} rows of 10,000: {rows:?}"
    );
    // The rare word is still found: the all-terms leg is not starved by the common ones.
    let found = store
        .lexical_candidates(&me, &projects, "summary filler zeta77x", 64, &Narrow::NONE)
        .await
        .unwrap();
    assert_eq!(found.first().map(|(id, _)| id.as_str()), Some("m77"));
    db.finish().await;
}

#[tokio::test]
async fn brief_skips_candidates() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/cairn", None)
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project.project_id.clone()),
        repository: Some("github.com/acme/cairn".into()),
        branch: Some("main".into()),
        ..WorkContext::default()
    };
    store
        .save(&me, rule("Keep this rule visible"), &work)
        .await
        .unwrap();
    let gotcha = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "gotcha",
                "scope": "project",
                "title": "Candidate gotcha stays out",
                "summary": "A low-rank gotcha must not enter the session brief.",
                "reason": "Seen once in a session.",
                "fields": {"symptom": "brief showed it", "fix": "leave it candidate"}
            })),
            &work,
        )
        .await
        .unwrap()
        .id;
    sqlx::query("UPDATE memories SET rank = 'candidate' WHERE memory_id = $1")
        .bind(&gotcha)
        .execute(store.pool())
        .await
        .unwrap();
    let brief = store
        .brief(&me, &work, None, BriefBudget::Extended)
        .await
        .unwrap()
        .text;
    assert!(brief.contains("Keep this rule visible"), "{brief}");
    assert!(!brief.contains("Candidate gotcha stays out"), "{brief}");
    db.finish().await;
}

async fn equalize(store: &cairn_store::Store, ids: &[&str]) {
    let text = "Shared marker wording for the rank test exactly";
    for id in ids {
        sqlx::query("UPDATE memories SET title = $2, summary = $2, reason = $3, updated_at = now() - interval '400 days' WHERE memory_id = $1")
            .bind(id)
            .bind(text)
            .bind("because the test says why this is true")
            .execute(store.pool())
            .await
            .unwrap();
        store
            .upsert_embedding(
                id,
                &current_embedding_hash(store, id).await,
                &tilted(1.0, 1),
            )
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn superseded_is_searchable_ranked_below_and_labelled() {
    use cairn_core::retrieve::filter::Filter;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let old = db
        .store
        .save(&me, rule("Cache sessions in Redis"), &work)
        .await
        .unwrap()
        .id;
    let mut newer = rule("Cache sessions in Postgres");
    newer.supersedes = Some(old.clone());
    let new = db.store.save(&me, newer, &work).await.unwrap().id;
    equalize(&db.store, &[&old, &new]).await;
    let cards = db
        .store
        .search(
            &me,
            "Shared marker wording",
            Some(&tilted(1.0, 1)),
            5,
            1200,
            // Only a search by recorded time shows the old version beside the new one.
            &Filter {
                recorded_from: Some(0),
                ..Filter::default()
            },
        )
        .await
        .unwrap();
    let ids: Vec<&str> = cards.results.iter().map(|card| card.id.as_str()).collect();
    assert!(
        ids.contains(&old.as_str()) && ids.contains(&new.as_str()),
        "{ids:?}"
    );
    assert!(
        ids.iter().position(|id| *id == new).unwrap()
            < ids.iter().position(|id| *id == old).unwrap(),
        "replacement ranks first: {ids:?}"
    );
    let label = cards
        .results
        .iter()
        .find(|card| card.id == old)
        .unwrap()
        .label
        .clone()
        .unwrap();
    assert_eq!(label, format!("replaced by {new}"));
    assert!(label.len() <= 42, "{label}");
    assert!(
        cards
            .results
            .iter()
            .find(|card| card.id == new)
            .unwrap()
            .label
            .is_none()
    );
    db.finish().await;
}

#[tokio::test]
async fn stale_labels() {
    use cairn_core::retrieve::filter::Filter;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext::default();
    let live = db
        .store
        .save(&me, rule("Live marker rule"), &work)
        .await
        .unwrap()
        .id;
    let voted = db
        .store
        .save(&me, rule("Voted marker rule"), &work)
        .await
        .unwrap()
        .id;
    let missing = db
        .store
        .save(&me, rule("Missing marker rule"), &work)
        .await
        .unwrap()
        .id;
    sqlx::query(
        "UPDATE memories SET status = 'active', stale_cause = 'feedback' WHERE memory_id = $1",
    )
    .bind(&voted)
    .execute(db.store.pool())
    .await
    .unwrap();
    sqlx::query("UPDATE usage SET wrong = 2 WHERE memory_id = $1")
        .bind(&voted)
        .execute(db.store.pool())
        .await
        .unwrap();
    sqlx::query(
        "UPDATE memories SET status = 'active', stale_cause = 'missing' WHERE memory_id = $1",
    )
    .bind(&missing)
    .execute(db.store.pool())
    .await
    .unwrap();
    equalize(&db.store, &[&live, &voted, &missing]).await;
    let cards = db
        .store
        .search(
            &me,
            "Shared marker wording",
            Some(&tilted(1.0, 1)),
            5,
            1200,
            &Filter::default(),
        )
        .await
        .unwrap();
    let pos = |id: &str| cards.results.iter().position(|card| card.id == id).unwrap();
    assert!(
        pos(&live) < pos(&voted) && pos(&live) < pos(&missing),
        "{:?}",
        cards.results
    );
    let label = |id: &str| {
        cards
            .results
            .iter()
            .find(|card| card.id == id)
            .unwrap()
            .label
            .clone()
            .unwrap()
    };
    assert_eq!(label(&voted), "voted wrong 2x");
    assert_eq!(label(&missing), "file deleted");
    assert!(label(&voted).len() <= 16 && label(&missing).len() <= 16);
    db.finish().await;
}

#[tokio::test]
async fn forget_keeps_content_but_hides() {
    use cairn_core::memory::Status;
    use cairn_core::retrieve::filter::Filter;
    use cairn_store::memory::ListFilter;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let work = WorkContext {
        files: vec!["src/kept.rs".into()],
        ..WorkContext::default()
    };
    let other = db
        .store
        .save(&me, rule("Other kept rule"), &WorkContext::default())
        .await
        .unwrap()
        .id;
    let mut body = rule("Forget keeps this rule");
    body.supersedes = Some(other);
    let id = db.store.save(&me, body, &work).await.unwrap().id;
    db.store
        .upsert_embedding(
            &id,
            &current_embedding_hash(&db.store, &id).await,
            &tilted(1.0, 1),
        )
        .await
        .unwrap();
    assert!(db.store.forget(&me, &id).await.unwrap());
    let row: (String, String, i32, i64, i64) = sqlx::query_as(
        "SELECT title, summary,
                CASE WHEN embedding IS NOT NULL THEN 1 ELSE 0 END,
                (SELECT count(*) FROM entities WHERE memory_id = $1),
                (SELECT count(*) FROM links WHERE source_id = $1 OR target_id = $1)
           FROM memories WHERE memory_id = $1",
    )
    .bind(&id)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert_eq!(row.0, "Forget keeps this rule");
    assert!(!row.1.is_empty());
    assert_eq!(
        (row.2, row.4),
        (1, 1),
        "embedding and the supersedes link stay"
    );
    assert!(row.3 >= 1, "entities stay");
    let cards = db
        .store
        .search(
            &me,
            "Forget keeps this rule",
            None,
            5,
            1200,
            &Filter::default(),
        )
        .await
        .unwrap();
    assert!(cards.results.iter().all(|card| card.id != id));
    let listed = db.store.list(&me, &ListFilter::default()).await.unwrap();
    assert!(listed.memories.iter().all(|memory| memory.id != id));
    let admin = db
        .store
        .list(
            &me,
            &ListFilter {
                statuses: vec![cairn_store::memory::StatusFilter::Forgotten],
                see_forgotten: true,
                ..ListFilter::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(admin.memories.len(), 1);
    assert_eq!(admin.memories[0].status, Status::Forgotten);
    let brief = db
        .store
        .brief(&me, &WorkContext::default(), None, BriefBudget::Extended)
        .await
        .unwrap()
        .text;
    assert!(!brief.contains("Forget keeps this rule"), "{brief}");
    db.finish().await;
}

/// More than 50 handoffs on one checkout. The newest is thin; the rich one is
/// the second newest, so a newest-first limit of 50 still reaches it.
#[tokio::test]
async fn a_session_start_lists_no_handoff_of_a_long_chain() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    sqlx::query(
        r#"INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, evidence_hash,
                                 identity_hash, fields, repo, repo_branch, repo_worktree, created_at)
           SELECT CASE WHEN i = 51 THEN 'chain_thin_newest'
                       WHEN i = 50 THEN 'chain_rich'
                       ELSE 'chain_old_' || i END,
                  $1, 'personal', 'handoff', 'Handoff', 'chain row', 'e',
                  CASE WHEN i = 51 THEN 'chain_thin_newest'
                       WHEN i = 50 THEN 'chain_rich'
                       ELSE 'chain_old_' || i END,
                  CASE WHEN i = 50 THEN '{"files":["src/pay.rs"]}'::jsonb ELSE '{}'::jsonb END,
                  'github.com/acme/one', 'feat', 'wt-1',
                  now() + make_interval(secs => i)
             FROM generate_series(1, 51) i"#,
    )
    .bind(&me)
    .execute(db.store.pool())
    .await
    .unwrap();
    let work = WorkContext {
        repository: Some("github.com/acme/one".into()),
        branch: Some("feat".into()),
        worktree: Some("wt-1".into()),
        ..WorkContext::default()
    };
    let brief = db
        .store
        .brief(&me, &work, None, BriefBudget::Extended)
        .await
        .unwrap();
    assert!(brief.memory_ids.is_empty(), "no handoff: {}", brief.text);
    db.finish().await;
}

#[tokio::test]
async fn a_handoff_without_git_is_found_by_search_not_listed() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("me").await;
    let (project, _) = db
        .store
        .init_project(&me, "local:nongit-project", None)
        .await
        .unwrap();
    let pid = project.project_id;

    // Handoff with repo_branch NULL (non-git project)
    sqlx::query(
        r#"INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary,
                                 evidence_hash, identity_hash, fields, repo, repo_branch, repo_worktree, created_at)
           VALUES ('nongit_handoff', $1, $2, 'personal', 'handoff', 'Handoff nongit', 'summary of handoff',
                   'e_nongit', 'id_nongit', '{"files":["README.md"]}'::jsonb,
                   'local:nongit-project', NULL, NULL, now())"#,
    )
    .bind(&me)
    .bind(&pid)
    .execute(db.store.pool())
    .await
    .unwrap();

    let work = WorkContext {
        project_id: Some(pid),
        repository: Some("local:nongit-project".into()),
        ..WorkContext::default()
    };
    let brief = db
        .store
        .brief(&me, &work, None, BriefBudget::Extended)
        .await
        .unwrap();
    assert!(brief.text.is_empty(), "no handoff: {}", brief.text);
    let found = db
        .store
        .search(
            &me,
            "last handoff",
            None,
            5,
            4_000,
            &cairn_core::retrieve::filter::Filter {
                kind: Some(cairn_core::memory::Kind::Handoff),
                context: Some(work),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(found.results[0].id, "nongit_handoff");

    db.finish().await;
}

/// Alias rows are embedded by the same path as the memory, and a query whose only close vector
/// is an alias returns that memory.
#[tokio::test]
async fn disabled_alias_search_keeps_rows_without_enqueuing_alias_vectors() {
    if ALIASES_IN_SEARCH {
        return;
    }
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("alias-gate").await;
    let store = &db.store;
    let id = store.save(&me, save_input(serde_json::json!({
        "kind":"fact", "title":"Alias pause fixture", "summary":"The search gate stops alias inference", "reason":"Vectors are unnecessary while disabled",
        "aliases":["existing alias vector", "new alias without vector"]
    })), &WorkContext::default()).await.unwrap().id;
    let hash = current_embedding_hash(store, &id).await;
    store
        .upsert_embedding(&id, &hash, &tilted(1.0, 1))
        .await
        .unwrap();
    sqlx::query("UPDATE memory_aliases a SET embedding=m.embedding,embedding_source='fixture' FROM memories m WHERE m.memory_id=a.memory_id AND a.memory_id=$1 AND a.ord=0")
        .bind(&id).execute(store.pool()).await.unwrap();
    sqlx::query("DELETE FROM jobs WHERE kind='embed' AND job_key=$1")
        .bind(&id)
        .execute(store.pool())
        .await
        .unwrap();
    assert_eq!(store.enqueue_missing_embeddings(10).await.unwrap(), 0);
    assert!(store.pending_embeddings(10).await.unwrap().is_empty());
    assert!(
        store
            .embed_items(std::slice::from_ref(&id))
            .await
            .unwrap()
            .iter()
            .all(|item| item.alias_ord.is_none())
    );
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT text,embedding IS NOT NULL FROM memory_aliases WHERE memory_id=$1 ORDER BY ord",
    )
    .bind(id)
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            ("existing alias vector".to_owned(), true),
            ("new alias without vector".to_owned(), false)
        ]
    );
    db.finish().await;
}

#[tokio::test]
async fn aliases_embedded_and_searched() {
    if !ALIASES_IN_SEARCH {
        return;
    }
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let id = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "fact",
                "title": "Alias search title",
                "summary": "The body of the memory is about something else entirely.",
                "reason": "because the test needs one",
                "aliases": ["how do I renew the parking permit"],
            })),
            &WorkContext::default(),
        )
        .await
        .unwrap()
        .id;
    let pending = store.pending_embeddings(10).await.unwrap();
    let memory_item = pending
        .iter()
        .find(|item| item.alias_ord.is_none())
        .unwrap()
        .clone();
    assert!(
        store
            .upsert_embedding(&id, &memory_item.source_hash, &tilted(0.2, 2))
            .await
            .unwrap()
    );
    sqlx::query("DELETE FROM jobs WHERE kind = 'embed' AND job_key = $1")
        .bind(&id)
        .execute(store.pool())
        .await
        .unwrap();
    assert_eq!(store.enqueue_missing_embeddings(10).await.unwrap(), 1);
    let items = store.embed_items(std::slice::from_ref(&id)).await.unwrap();
    let alias = items
        .iter()
        .find(|item| item.alias_ord == Some(0))
        .expect("alias text is embedded with the memory");
    assert_eq!(alias.text, "how do I renew the parking permit");
    assert!(
        store
            .upsert_embedding(&id, &alias.source_hash, &tilted(1.0, 1))
            .await
            .unwrap()
    );
    let nulls: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM memory_aliases a
           JOIN memories m ON m.memory_id = a.memory_id
          WHERE a.embedding IS NULL AND m.status <> 'forgotten'",
    )
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(nulls, 0);
    let projects = store.member_projects(&me).await.unwrap();
    let found = store
        .vector_candidates(&me, &projects, &tilted(1.0, 1), 5, &Narrow::NONE)
        .await
        .unwrap();
    if ALIASES_IN_SEARCH {
        assert_eq!(found[0].0, id);
        assert!(found[0].1 > 0.99, "{found:?}");
    } else {
        assert!(found.iter().all(|(_, score)| *score < 0.5), "{found:?}");
    }
    db.finish().await;
}

/// Forgetting a memory keeps the alias row and hides it from vector search.
#[tokio::test]
async fn forgotten_aliases_not_returned() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let id = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "fact",
                "title": "Forgotten alias title",
                "summary": "The body of the memory is about something else entirely.",
                "reason": "because the test needs one",
                "aliases": ["where is the telescope mirror stored"],
            })),
            &WorkContext::default(),
        )
        .await
        .unwrap()
        .id;
    for item in store.pending_embeddings(10).await.unwrap() {
        let vector = if item.alias_ord.is_some() {
            tilted(1.0, 1)
        } else {
            tilted(0.2, 2)
        };
        store
            .upsert_embedding(&id, &item.source_hash, &vector)
            .await
            .unwrap();
    }
    let projects = store.member_projects(&me).await.unwrap();
    let found = store
        .vector_candidates(&me, &projects, &tilted(1.0, 1), 5, &Narrow::NONE)
        .await
        .unwrap();
    assert!(found.iter().any(|(hit, _)| hit == &id));
    if ALIASES_IN_SEARCH {
        assert_eq!(found[0].0, id);
    }
    assert!(store.forget(&me, &id).await.unwrap());
    let found = store
        .vector_candidates(&me, &projects, &tilted(1.0, 1), 5, &Narrow::NONE)
        .await
        .unwrap();
    assert!(found.iter().all(|(hit, _)| hit != &id), "{found:?}");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM memory_aliases WHERE memory_id = $1")
        .bind(&id)
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(left, 1, "forget hides the row; it does not delete it");
    db.finish().await;
}

/// One memory whose own vector is far from the query axis and whose alias vector is on it;
/// returns its id. The query text shares no word with the memory.
async fn alias_only_memory(db: &TestDb, me: &str) -> String {
    let store = &db.store;
    let id = store
        .save(
            me,
            save_input(serde_json::json!({
                "kind": "fact",
                "title": "Alias gate title",
                "summary": "The body of the memory is about something else entirely.",
                "reason": "because the test needs one",
                "aliases": ["where is the telescope mirror stored"],
            })),
            &WorkContext::default(),
        )
        .await
        .unwrap()
        .id;
    for item in store.pending_embeddings(10).await.unwrap() {
        let vector = if item.alias_ord.is_some() {
            tilted(1.0, 1)
        } else {
            tilted(0.2, 2)
        };
        store
            .upsert_embedding(&id, &item.source_hash, &vector)
            .await
            .unwrap();
    }
    id
}

/// The gate sees the best of the memory and alias cosines: a query that only an alias is close to
/// passes it through `Store::search`, and forgetting the memory hides it again.
#[tokio::test]
async fn alias_only_query_passes_gate_in_search() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let id = alias_only_memory(&db, &me).await;
    let query = tilted(1.0, 1);
    let cards = store
        .search(
            &me,
            "kiwi marmalade",
            Some(&query),
            5,
            1200,
            &cairn_core::retrieve::filter::Filter::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        cards.results.iter().any(|c| c.id == id),
        ALIASES_IN_SEARCH,
        "{cards:?}"
    );
    assert!(store.forget(&me, &id).await.unwrap());
    let cards = store
        .search(
            &me,
            "kiwi marmalade",
            Some(&query),
            5,
            1200,
            &cairn_core::retrieve::filter::Filter::default(),
        )
        .await
        .unwrap();
    assert!(!cards.results.iter().any(|c| c.id == id), "{cards:?}");
    db.finish().await;
}

/// An alias that is only weakly close (cosine 0.3, under the gate) does not make an off-topic
/// query return the memory.
#[tokio::test]
async fn weak_query_returns_nothing_with_aliases_present() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    alias_only_memory(&db, &me).await;
    let query = tilted(0.3, 3);
    let cards = store
        .search(
            &me,
            "kiwi marmalade",
            Some(&query),
            5,
            1200,
            &cairn_core::retrieve::filter::Filter::default(),
        )
        .await
        .unwrap();
    assert!(cards.results.is_empty(), "{cards:?}");
    db.finish().await;
}

/// An alias whose text equals the memory embed text still gets its own vector.
#[tokio::test]
async fn alias_matching_embed_text_keeps_its_own_vector() {
    if !ALIASES_IN_SEARCH {
        return;
    }
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let id = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "fact",
                "title": "Abcdefgh",
                "summary": "0123456789abcdefghij",
                "reason": "0123456789",
            })),
            &WorkContext::default(),
        )
        .await
        .unwrap()
        .id;
    let pending = store.pending_embeddings(10).await.unwrap();
    assert_eq!(pending.len(), 1);
    let text = pending[0].text.clone();
    assert!(
        text.chars().count() <= 120,
        "embed text must fit an alias: {text}"
    );
    sqlx::query(
        "INSERT INTO memory_aliases (memory_id, ord, source, text) VALUES ($1, 0, 'agent', $2)",
    )
    .bind(&id)
    .bind(&text)
    .execute(store.pool())
    .await
    .unwrap();
    let pending = store.pending_embeddings(10).await.unwrap();
    let memory = pending
        .iter()
        .find(|item| item.alias_ord.is_none())
        .unwrap();
    let alias = pending
        .iter()
        .find(|item| item.alias_ord == Some(0))
        .unwrap();
    assert_eq!(alias.text, memory.text);
    assert_ne!(alias.source_hash, memory.source_hash);
    let memory_hash = memory.source_hash.clone();
    let alias_hash = alias.source_hash.clone();
    assert!(
        store
            .upsert_embedding(&id, &memory_hash, &tilted(1.0, 1))
            .await
            .unwrap()
    );
    assert!(
        store
            .upsert_embedding(&id, &alias_hash, &tilted(0.2, 2))
            .await
            .unwrap()
    );
    let memory_dist: f32 = sqlx::query_scalar(
        "SELECT (embedding <=> $2::vector)::float4 FROM memories WHERE memory_id = $1",
    )
    .bind(&id)
    .bind(vector_literal(&tilted(1.0, 1)))
    .fetch_one(store.pool())
    .await
    .unwrap();
    let alias_dist: f32 = sqlx::query_scalar("SELECT (embedding <=> $2::vector)::float4 FROM memory_aliases WHERE memory_id = $1 AND ord = 0")
        .bind(&id)
        .bind(vector_literal(&tilted(0.2, 2)))
        .fetch_one(store.pool())
        .await
        .unwrap();
    let cross: f32 = sqlx::query_scalar("SELECT (embedding <=> $2::vector)::float4 FROM memory_aliases WHERE memory_id = $1 AND ord = 0")
        .bind(&id)
        .bind(vector_literal(&tilted(1.0, 1)))
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert!(memory_dist < 0.01, "memory vector {memory_dist}");
    assert!(alias_dist < 0.01, "alias vector {alias_dist}");
    assert!(cross > 0.5, "alias kept its own vector, cross {cross}");
    db.finish().await;
}

#[tokio::test]
async fn command_recall_uses_strict_matches_and_the_shared_session_ledger() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("recall-owner").await;
    let outsider = db.person("recall-outsider").await;
    let (project, _) = store
        .init_project(&me, "local:e2e-command-recall", Some("E2E command recall"))
        .await
        .unwrap();
    let project = project.project_id;
    let remember = |kind: &str, title: &str, summary: &str, command: &str| {
        let work = WorkContext {
            project_id: Some(project.clone()),
            files: vec!["src/recall.rs".into()],
            commands: vec![command.to_owned()],
            ..WorkContext::default()
        };
        let fields = if kind == "gotcha" {
            serde_json::json!({"fix": "Regenerate build artifacts before retrying"})
        } else {
            serde_json::json!({"steps": ["Remove the old build artifacts", "Run the build again"]})
        };
        let input = save_input(serde_json::json!({
            "kind": kind, "scope": "project", "title": title, "summary": summary,
            "reason": "A specific build failure has a reproducible recovery step", "fields": fields
        }));
        let me = &me;
        async move { store.save(me, input, &work).await.unwrap().id }
    };
    let command = "cargo test --workspace";
    let gotcha = remember(
        "gotcha",
        "Rust target cache",
        "Error: poisoned target directory",
        command,
    )
    .await;
    remember(
        "procedure",
        "Clear target directory",
        "Error: poisoned target directory",
        command,
    )
    .await;
    remember(
        "procedure",
        "Rebuild the target",
        "Remove the build cache before retrying",
        command,
    )
    .await;
    remember(
        "gotcha",
        "Ignore second line",
        "Error: unhappy network proxy",
        command,
    )
    .await;
    let candidate = remember(
        "gotcha",
        "Fresh suggestion",
        "Error: poisoned target directory",
        command,
    )
    .await;
    let doubted = remember(
        "gotcha",
        "Bad suggestion",
        "Error: poisoned target directory",
        command,
    )
    .await;
    sqlx::query("UPDATE memories SET rank = 'candidate' WHERE memory_id = $1")
        .bind(&candidate)
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE usage SET wrong = 1 WHERE memory_id = $1")
        .bind(&doubted)
        .execute(store.pool())
        .await
        .unwrap();

    let recall = async |session: &str, command: &str, failure: Option<&str>| {
        store
            .command_recall(&me, session, Some(&project), command, failure)
            .await
            .unwrap()
    };
    let (one, two) = tokio::join!(
        recall("warning", "cargo  test --workspace && echo done", None),
        recall("warning", command, None),
    );
    assert_ne!(one.is_empty(), two.is_empty(), "{one:?} {two:?}");
    let warning = if one.is_empty() { two } else { one };
    assert!(warning.contains("Rust target cache"), "{warning}");
    assert!(
        !warning.contains("(why:")
            && warning.contains(&format!("- Rust target cache (id {gotcha}): ")),
        "{warning}"
    );
    assert_eq!(warning.matches("\n- ").count(), 2, "{warning}");
    assert!(recall("warning", command, None).await.is_empty());
    assert!(recall("prefix", "cargo test", None).await.is_empty());
    assert!(
        store
            .command_recall(&outsider, "warning", Some(&project), command, None)
            .await
            .unwrap()
            .is_empty()
    );

    let tail = "build starting\nError: poisoned target directory\nError: unhappy network proxy";
    let failed = recall("failed", command, Some(tail)).await;
    assert!(
        failed.contains(&format!(
            "Rust target cache (id {gotcha}): Error: poisoned target directory [0d]"
        )),
        "{failed}"
    );
    assert!(failed.contains("Clear target directory"), "{failed}");
    for title in [
        "Ignore second line",
        "Rebuild the target",
        "Fresh suggestion",
        "Bad suggestion",
    ] {
        assert!(!failed.contains(title), "{failed}");
    }
    assert!(recall("failed", command, Some(tail)).await.is_empty());
    assert!(
        recall("wrong command", "npm test", Some(tail))
            .await
            .is_empty()
    );
    assert!(
        recall(
            "second error alone",
            command,
            Some("Error: unhappy network proxy")
        )
        .await
        .contains("Ignore second line")
    );
    assert!(
        recall("weak", command, Some("error: failed"))
            .await
            .is_empty()
    );
    assert!(
        recall(
            "other error",
            command,
            Some("Error: completely unknown failure")
        )
        .await
        .is_empty()
    );
    assert!(
        recall("no output", command, Some(""))
            .await
            .contains("Rust target cache")
    );

    let context = WorkContext {
        project_id: Some(project.clone()),
        ..WorkContext::default()
    };
    let topic = store
        .topic(&me, "src/recall.rs", &context, Some("budget"))
        .await
        .unwrap();
    assert_eq!(topic.memory_ids.len(), 2);
    for i in 0..7 {
        let command = format!("make check-{i}");
        remember(
            "procedure",
            &format!("Check build {i}"),
            "Regenerate dependencies before building",
            &command,
        )
        .await;
        let text = recall("budget", &command, None).await;
        assert_eq!(text.is_empty(), i == 6, "{i}: {text}");
    }
    let used: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM session_shown WHERE person_id = $1 AND session_id = 'budget'",
    )
    .bind(&me)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert_eq!(used, 8);
    assert!(recall("budget", command, Some(tail)).await.is_empty());

    let shown: i32 = sqlx::query_scalar("SELECT shown FROM usage WHERE memory_id = $1")
        .bind(&gotcha)
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert!(shown >= 3, "{shown}");
    db.finish().await;
}

#[tokio::test]
async fn command_warning_does_not_hide_the_failed_command_card() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("warn-then-fail").await;
    let (project, _) = store
        .init_project(&me, "local:e2e-warn-then-fail", Some("E2E warn then fail"))
        .await
        .unwrap();
    let project = project.project_id;
    let command = "cargo test --workspace";
    let work = WorkContext {
        project_id: Some(project.clone()),
        commands: vec![command.to_owned()],
        ..WorkContext::default()
    };
    store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "gotcha", "scope": "project", "title": "Rust target cache",
                "summary": "Error: poisoned target directory",
                "reason": "A specific build failure has a reproducible recovery step",
                "fields": {"fix": "Regenerate build artifacts before retrying"}
            })),
            &work,
        )
        .await
        .unwrap();
    let recall = async |session: &str, failure: Option<&str>| {
        store
            .command_recall(&me, session, Some(&project), command, failure)
            .await
            .unwrap()
    };
    let tail = "Error: poisoned target directory";
    let warning = recall("warned", None).await;
    assert!(warning.contains("Rust target cache (id mem_"), "{warning}");
    let failed = recall("warned", Some(tail)).await;
    assert!(failed.contains("Rust target cache (id mem_"), "{failed}");
    assert!(recall("warned", Some(tail)).await.is_empty());
    assert!(recall("warned", None).await.is_empty());
    let source: String = sqlx::query_scalar(
        "SELECT source FROM session_shown WHERE person_id = $1 AND session_id = 'warned'",
    )
    .bind(&me)
    .fetch_one(store.pool())
    .await
    .unwrap();
    assert!(source.starts_with("error:"), "{source}");

    let first = recall("plain", Some(tail)).await;
    assert!(first.contains("Rust target cache (id mem_"), "{first}");
    assert!(recall("plain", Some(tail)).await.is_empty());
    db.finish().await;
}

#[tokio::test]
async fn command_error_uses_settle_and_revoke_without_overwriting_explicit_use() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("error-use").await;
    let (project, _) = store
        .init_project(&person, "local:e2e-error-use", Some("E2E error use"))
        .await
        .unwrap();
    let context = WorkContext {
        project_id: Some(project.project_id.clone()),
        commands: vec!["cargo test --workspace".into()],
        ..WorkContext::default()
    };
    let memory = store
        .save(
            &person,
            save_input(serde_json::json!({
                "kind": "gotcha", "title":"Linker target cache",
                "summary": "Error: poisoned target directory",
                "reason": "A stale locker holds the build directory.",
                "fields":{"fix":"Restart the linker to remove its stale lock."}
            })),
            &context,
        )
        .await
        .unwrap();
    let failure = "Error: poisoned target directory";
    let recall = |session| {
        store.command_recall(
            &person,
            session,
            context.project_id.as_deref(),
            "cargo test --workspace",
            Some(failure),
        )
    };
    let state = |session| {
        sqlx::query_as::<_, (bool, bool, bool)>(
        "SELECT used_at IS NOT NULL, inferred_use, error_repeated FROM session_shown WHERE session_id = $1"
    ).bind(session).fetch_one(store.pool())
    };
    assert!(!recall("repeated").await.unwrap().is_empty());
    assert!(recall("repeated").await.unwrap().is_empty());
    store.end_session(&person, "repeated").await.unwrap();
    assert_eq!(state("repeated").await.unwrap(), (false, false, true));

    assert!(!recall("resolved").await.unwrap().is_empty());
    store.end_session(&person, "resolved").await.unwrap();
    assert_eq!(state("resolved").await.unwrap(), (true, true, false));
    let later_command = store
        .command_recall(
            &person,
            "resolved",
            context.project_id.as_deref(),
            "cargo build",
            Some(failure),
        )
        .await
        .unwrap();
    assert!(later_command.is_empty());
    assert_eq!(state("resolved").await.unwrap(), (false, false, true));

    assert!(!recall("explicit").await.unwrap().is_empty());
    store
        .record_push_use(
            &person,
            Some("explicit"),
            std::slice::from_ref(&memory.id),
            true,
        )
        .await
        .unwrap();
    assert!(recall("explicit").await.unwrap().is_empty());
    store.end_session(&person, "explicit").await.unwrap();
    assert_eq!(state("explicit").await.unwrap(), (true, false, true));
    assert!(!recall("idle").await.unwrap().is_empty());
    sqlx::query("UPDATE session_shown SET shown_at = now() - interval '8 days'")
        .execute(store.pool())
        .await
        .unwrap();
    store.sweep().await.unwrap();
    let counts: (i32, i32, bool) =
        sqlx::query_as("SELECT pushed, used, muted FROM push_usage WHERE memory_id = $1")
            .bind(&memory.id)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!(counts, (4, 2, false));
    db.finish().await;
}

#[tokio::test]
async fn explicit_use_before_muting_counts_without_a_session() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("early-use").await;
    let (project, _) = store
        .init_project(&person, "local:e2e-early-use", Some("E2E early use"))
        .await
        .unwrap();
    let mut ids = Vec::new();
    for (kind, word) in [("get", "bravo"), ("helpful", "carol")] {
        let command = format!("make {word}");
        let failure = format!("Error: {word} cache poisoned");
        let context = WorkContext {
            project_id: Some(project.project_id.clone()),
            commands: vec![command.clone()],
            ..WorkContext::default()
        };
        let memory = store
            .save(
                &person,
                save_input(serde_json::json!({
                    "kind": "gotcha", "title": format!("Clear the {word} cache"),
                    "summary": failure, "reason": "A stale lock holds the directory.",
                    "fields": {"fix": "Delete the stale lock file."}
                })),
                &context,
            )
            .await
            .unwrap();
        let push = |session: &'static str| {
            store.command_recall(
                &person,
                session,
                context.project_id.as_deref(),
                &command,
                Some(&failure),
            )
        };
        assert!(!push("s1").await.unwrap().is_empty());
        let one = std::slice::from_ref(&memory.id);
        // Get and helpful votes may carry no session id (a session the ledger never saw too).
        let session = (kind == "get").then_some("elsewhere");
        store
            .record_push_use(&person, session, one, true)
            .await
            .unwrap();
        assert!(!push("s2").await.unwrap().is_empty());
        assert!(!push("s3").await.unwrap().is_empty(), "{kind} was muted");
        ids.push(memory.id);
    }
    let rows: Vec<(i32, bool)> = sqlx::query_as(
        "SELECT used, muted FROM push_usage WHERE memory_id = ANY($1) ORDER BY memory_id",
    )
    .bind(&ids)
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter().all(|&(used, muted)| used == 1 && !muted),
        "{rows:?}"
    );

    // One session's explicit use is credited once, however often the same call repeats.
    let again = std::slice::from_ref(&ids[0]);
    let used = || async {
        sqlx::query_scalar::<_, i32>("SELECT used FROM push_usage WHERE memory_id = $1")
            .bind(&ids[0])
            .fetch_one(store.pool())
            .await
            .unwrap()
    };
    let before = used().await;
    for _ in 0..3 {
        store
            .record_push_use(&person, Some("s1"), again, true)
            .await
            .unwrap();
    }
    assert_eq!(used().await, before + 1);
    db.finish().await;
}

#[tokio::test]
async fn pin_quotas_are_atomic_and_scoped() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let owner = db.person("pins-owner").await;
    let other = db.person("pins-other").await;
    let store = &db.store;
    let (project, _) = store
        .init_project(&owner, "local:e2e-pins", Some("E2E Pin limits"))
        .await
        .unwrap();
    let project_id = &project.project_id;
    sqlx::query("INSERT INTO project_members (project_id, person_id) VALUES ($1, $2)")
        .bind(project_id)
        .bind(&other)
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary,
                               evidence_hash, identity_hash)
         SELECT scope || i, CASE WHEN scope = 'project' AND i % 2 = 0 THEN $2 ELSE $1 END,
                CASE WHEN scope = 'project' THEN $3 END, scope, 'rule', 'Pin fixture', 'Pin summary',
                'e', scope || i
           FROM unnest(ARRAY['personal','project']) scope
           CROSS JOIN generate_series(1, 11) i",
    )
    .bind(&owner)
    .bind(&other)
    .bind(project_id)
    .execute(store.pool())
    .await
    .unwrap();

    for (scope, limit) in [("personal", 3), ("project", 4)] {
        let person = |i| {
            if scope == "project" && i % 2 == 0 {
                &other
            } else {
                &owner
            }
        };
        for i in 1..limit {
            assert!(
                store
                    .set_pinned(person(i), &format!("{scope}{i}"), true)
                    .await
                    .unwrap()
                    .is_some()
            );
        }
        let id1 = format!("{scope}{limit}");
        let id2 = format!("{scope}{}", limit + 1);
        let first = store.set_pinned(person(limit), &id1, true);
        let second = store.set_pinned(person(limit + 1), &id2, true);
        let (first, second) = tokio::join!(first, second);
        assert_ne!(first.is_ok(), second.is_ok());
        let (winner, loser) = if first.is_ok() {
            ((limit, &id1), (limit + 1, &id2))
        } else {
            ((limit + 1, &id2), (limit, &id1))
        };
        let conflict = first.err().or(second.err()).unwrap();
        assert!(
            matches!(conflict, cairn_store::StoreError::Conflict(message) if message.contains(&format!("limit of {limit}")))
        );
        let pinned_at = store
            .set_pinned(person(winner.0), winner.1, true)
            .await
            .unwrap();
        assert!(pinned_at.is_some());
        assert_eq!(
            store
                .set_pinned(person(winner.0), winner.1, true)
                .await
                .unwrap(),
            pinned_at
        );
        assert_eq!(
            store
                .set_pinned(person(winner.0), winner.1, false)
                .await
                .unwrap(),
            None
        );
        assert!(
            store
                .set_pinned(person(loser.0), loser.1, true)
                .await
                .unwrap()
                .is_some()
        );
    }
    db.finish().await;
}

#[tokio::test]
async fn brief_includes_personal_rules_in_l1_cross_project_and_respects_chat_scope() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("rule-owner").await;
    let (project_a, _) = store
        .init_project(&me, "local:proj-a", Some("Project A"))
        .await
        .unwrap();
    let (project_b, _) = store
        .init_project(&me, "local:proj-b", Some("Project B"))
        .await
        .unwrap();
    let rule_id = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "rule", "scope": "personal", "title": "Priority rules first",
                "summary": "Always verify disk before compiling.", "reason": "Disk quota check"
            })),
            &WorkContext::default(),
        )
        .await
        .unwrap()
        .id;
    let candidate_id = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "rule", "scope": "personal", "title": "Candidate personal rule",
                "summary": "Unverified rule stays out of brief.", "reason": "candidate exclusion check"
            })),
            &WorkContext::default(),
        )
        .await
        .unwrap()
        .id;
    sqlx::query("UPDATE memories SET rank = 'candidate' WHERE memory_id = $1")
        .bind(&candidate_id)
        .execute(store.pool())
        .await
        .unwrap();

    let chat: cairn_core::capture::ChatContext = serde_json::from_value(serde_json::json!({
        "platform": "telegram",
        "kind": "dm",
        "chat_id_hash": "b".repeat(64),
    }))
    .unwrap();
    let chat_rule = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "rule", "scope": "personal", "title": "Private Telegram rule",
                "summary": "Keep answers concise in Telegram DM.", "reason": "chat-only preference"
            })),
            &WorkContext {
                chat: Some(chat.clone()),
                ..WorkContext::default()
            },
        )
        .await
        .unwrap()
        .id;

    for pid in [&project_a.project_id, &project_b.project_id] {
        let brief = store
            .brief(
                &me,
                &WorkContext {
                    project_id: Some(pid.clone()),
                    ..WorkContext::default()
                },
                None,
                BriefBudget::Extended,
            )
            .await
            .unwrap();
        assert!(brief.memory_ids.contains(&rule_id), "{}", brief.text);
        assert!(
            brief.text.contains(&format!(
                r#"{{"id":"{rule_id}","title":"Priority rules first"}}"#
            )),
            "{}",
            brief.text
        );
        assert!(!brief.memory_ids.contains(&candidate_id));
        assert!(!brief.memory_ids.contains(&chat_rule));
    }

    let chat_brief = store
        .brief(
            &me,
            &WorkContext {
                chat: Some(chat),
                ..WorkContext::default()
            },
            None,
            BriefBudget::Extended,
        )
        .await
        .unwrap();
    assert!(chat_brief.memory_ids.contains(&chat_rule));
    assert!(!chat_brief.memory_ids.contains(&rule_id));
    db.finish().await;
}

#[tokio::test]
async fn legacy_pins_over_cap_stay_until_unpinned_and_brief_reports_pins_not_shown() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("legacy-pins").await;
    let (project, _) = store
        .init_project(&me, "local:legacy-pins", Some("Legacy Pins"))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary,
                               evidence_hash, identity_hash, pinned_at)
         SELECT 'per_' || i, $1, NULL, 'personal', 'rule', 'Personal pin ' || i,
                repeat('Summary text for personal pin ', 5), 'e', 'per_' || i,
                to_timestamp(1000 + i)
           FROM generate_series(1, 5) i",
    )
    .bind(&me)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary,
                               evidence_hash, identity_hash, pinned_at)
         SELECT 'prj_' || i, $1, $2, 'project', 'rule', 'Project pin ' || i,
                repeat('Summary text for project pin ', 5), 'e', 'prj_' || i,
                to_timestamp(2000 + i)
           FROM generate_series(1, 4) i",
    )
    .bind(&me)
    .bind(&project.project_id)
    .execute(store.pool())
    .await
    .unwrap();
    let extra = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "rule", "scope": "personal", "title": "Sixth personal rule",
                "summary": "Cannot be pinned while already at or over quota.", "reason": "quota check"
            })),
            &WorkContext::default(),
        )
        .await
        .unwrap()
        .id;
    assert!(matches!(
        store.set_pinned(&me, &extra, true).await,
        Err(cairn_store::StoreError::Conflict(msg)) if msg.contains("limit of 3")
    ));

    let ctx = WorkContext {
        project_id: Some(project.project_id.clone()),
        ..WorkContext::default()
    };
    let brief = store
        .brief(&me, &ctx, Some("s-overflow"), BriefBudget::Extended)
        .await
        .unwrap();
    assert!(brief.pins_not_shown > 0, "{}", brief.text);
    assert!(brief.text.contains(&format!(
        "\"L0_not_shown\":\"{} more pinned not shown\"",
        brief.pins_not_shown
    )));
    assert!(brief.memory_ids.iter().any(|id| id.starts_with("per_")));
    assert!(brief.memory_ids.iter().any(|id| id.starts_with("prj_")));
    let shown_pins = brief
        .memory_ids
        .iter()
        .filter(|id| id.starts_with("per_") || id.starts_with("prj_"))
        .count();
    assert_eq!(shown_pins + brief.pins_not_shown, 9);
    assert!(brief.memory_ids.contains(&extra));

    let summary = store
        .pin_summary(&me, Some(&project.project_id))
        .await
        .unwrap();
    assert_eq!(summary.personal_quota_used, 5);
    assert_eq!(summary.personal_quota_limit, 3);
    assert_eq!(summary.project_quota_used, Some(4));
    assert_eq!(summary.project_quota_limit, 4);
    assert_eq!(summary.total, 9);
    assert_eq!(summary.not_shown, brief.pins_not_shown);

    // Unpinning down below 3 keeps existing pins valid along the way and re-enables pinning at 2.
    assert_eq!(store.set_pinned(&me, "per_5", false).await.unwrap(), None);
    assert!(store.set_pinned(&me, &extra, true).await.is_err());
    assert_eq!(store.set_pinned(&me, "per_4", false).await.unwrap(), None);
    assert_eq!(store.set_pinned(&me, "per_3", false).await.unwrap(), None);
    assert!(store.set_pinned(&me, &extra, true).await.unwrap().is_some());
    db.finish().await;
}

type Row3 = (String, String, String);

/// A gotcha that names its command, file and error only in `evidence` still warns, recalls and
/// shows on the file's topic.
async fn evidence_only_gotcha(db: &TestDb, me: &str, project: &str, title: &str) -> String {
    let input = save_input(serde_json::json!({
        "kind": "gotcha", "scope": "project", "title": title,
        "summary": "The latch script fails until the latch is opened by hand.",
        "reason": "Seen twice while running the latch script locally",
        "fields": {"symptom": "script exits 1", "cause": "latch closed", "fix": "open the latch first"},
        "evidence": ["python3 violet_latch.py", "queue.py", "VioletLatchError: the violet latch is closed"]
    }));
    let work = WorkContext {
        project_id: Some(project.to_owned()),
        ..WorkContext::default()
    };
    db.store.save(me, input, &work).await.unwrap().id
}

#[tokio::test]
async fn evidence_names_the_command_file_and_error_for_recall() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("evidence-owner").await;
    let (project, _) = store
        .init_project(&me, "local:evidence-recall", Some("Evidence recall"))
        .await
        .unwrap();
    let project = project.project_id;
    evidence_only_gotcha(&db, &me, &project, "Violet latch must be opened first").await;
    let command = "python3 violet_latch.py";
    let warning = store
        .command_recall(&me, "warn", Some(&project), command, None)
        .await
        .unwrap();
    assert!(
        warning.contains("Violet latch must be opened first"),
        "{warning}"
    );
    let failed = store
        .command_recall(
            &me,
            "fail",
            Some(&project),
            command,
            Some("starting\nVioletLatchError: the violet latch is closed"),
        )
        .await
        .unwrap();
    assert!(
        failed.contains("Violet latch must be opened first"),
        "{failed}"
    );
    let context = WorkContext {
        project_id: Some(project.clone()),
        ..WorkContext::default()
    };
    let topic = store
        .topic(&me, "queue.py", &context, Some("read"))
        .await
        .unwrap();
    let shown = format!("{:?} {:?}", topic.notes, topic.card);
    assert!(
        shown.contains("Violet latch must be opened first"),
        "{shown}"
    );
}

#[tokio::test]
async fn evidence_entity_backfill_is_insert_only_idempotent_and_runs_once() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let pool = store.pool();
    let me = db.person("backfill-owner").await;
    let (project, _) = store
        .init_project(&me, "local:evidence-backfill", Some("Evidence backfill"))
        .await
        .unwrap();
    let project = project.project_id;
    // Rows saved before 0.1.12: evidence present, evidence entities missing.
    let mut ids = Vec::new();
    for n in 0..5 {
        let title = format!("Violet latch gotcha number {n}");
        ids.push(evidence_only_gotcha(&db, &me, &project, &title).await);
    }
    let forgotten = ids.pop().unwrap();
    sqlx::query("UPDATE memories SET status = 'forgotten' WHERE memory_id = $1")
        .bind(&forgotten)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM entities WHERE kind IN ('file','command')")
        .execute(pool)
        .await
        .unwrap();
    let snapshot = async || -> (Vec<Row3>, Vec<Row3>) {
        let memories =
            sqlx::query_as("SELECT memory_id, title, status FROM memories ORDER BY memory_id")
                .fetch_all(pool)
                .await
                .unwrap();
        let entities = sqlx::query_as(
            "SELECT memory_id, kind, name FROM entities ORDER BY memory_id, kind, name",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        (memories, entities)
    };
    let (memories_before, entities_before) = snapshot().await;
    assert!(
        store
            .command_recall(
                &me,
                "before",
                Some(&project),
                "python3 violet_latch.py",
                None
            )
            .await
            .unwrap()
            .is_empty()
    );

    // Batches of 2: the fifth call finds the cursor done and scans nothing.
    let mut scanned = Vec::new();
    loop {
        let n = store.backfill_evidence_entities(2).await.unwrap();
        scanned.push(n);
        if n == 0 {
            break;
        }
    }
    assert_eq!(scanned, vec![2, 2, 0], "4 active rows with evidence");
    let (memories_after, entities_after) = snapshot().await;
    assert_eq!(
        memories_after, memories_before,
        "memory rows are never changed"
    );
    assert!(entities_before.iter().all(|e| entities_after.contains(e)));
    for id in &ids {
        for (kind, name) in [("command", "python3 violet_latch.py"), ("file", "queue.py")] {
            assert!(
                entities_after.contains(&(id.clone(), kind.to_owned(), name.to_owned())),
                "{id} {kind}"
            );
        }
    }
    assert!(
        !entities_after
            .iter()
            .any(|e| e.0 == forgotten && e.1 == "file")
    );
    let state: String = sqlx::query_scalar(
        "SELECT value FROM server_state WHERE key = 'backfill_evidence_entities'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(state, "done");
    assert!(
        !store
            .command_recall(
                &me,
                "after",
                Some(&project),
                "python3 violet_latch.py",
                None
            )
            .await
            .unwrap()
            .is_empty()
    );

    // Recorded as done: a restart scans nothing; and a forced rerun inserts nothing new.
    assert_eq!(store.backfill_evidence_entities(2).await.unwrap(), 0);
    sqlx::query("UPDATE server_state SET value = '' WHERE key = 'backfill_evidence_entities'")
        .execute(pool)
        .await
        .unwrap();
    while store.backfill_evidence_entities(2).await.unwrap() > 0 {}
    assert_eq!(snapshot().await, (memories_after, entities_after));
}

#[tokio::test]
async fn a_python_traceback_recalls_the_gotcha_for_its_exception() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("traceback-owner").await;
    let (project, _) = store
        .init_project(&me, "local:traceback-recall", Some("Traceback recall"))
        .await
        .unwrap();
    let project = project.project_id;
    let input = save_input(serde_json::json!({
        "kind": "gotcha", "scope": "project", "title": "Install the latch module first",
        "summary": "ModuleNotFoundError: No module named 'violet_latch' until the venv is active.",
        "reason": "The script imports a module that only the project venv provides",
        "fields": {"symptom": "import fails", "cause": "venv not active", "fix": "source .venv/bin/activate"}
    }));
    let work = WorkContext {
        project_id: Some(project.clone()),
        commands: vec!["python3 app.py".into()],
        ..WorkContext::default()
    };
    store.save(&me, input, &work).await.unwrap();
    // The stderr a hook sends for `python3 app.py`, frames and caret line included.
    let stderr = "Traceback (most recent call last):\n  File \"/w/app.py\", line 9, in <module>\n    main()\n  File \"/w/app.py\", line 5, in main\n    import violet_latch\n    ^^^^^^^^^^^^^^^^^^^\nModuleNotFoundError: No module named 'violet_latch'\n";
    let recalled = store
        .command_recall(&me, "py", Some(&project), "python3 app.py", Some(stderr))
        .await
        .unwrap();
    assert!(
        recalled.contains("Install the latch module first"),
        "{recalled}"
    );
    assert!(
        recalled.contains("Install the latch module first (id mem_"),
        "{recalled}"
    );
}

#[tokio::test]
async fn a_failed_command_recalls_a_gotcha_by_the_file_it_runs_and_the_error_line() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("file-recall-owner").await;
    let (project, _) = store
        .init_project(&me, "local:file-recall", Some("File recall"))
        .await
        .unwrap();
    let project = project.project_id;
    // The live 0.1.12 seed: the gotcha names the file and the error, never the command.
    let input = save_input(serde_json::json!({
        "kind": "gotcha", "scope": "project", "title": "Fail latch needs its pin set",
        "summary": "RuntimeError: violet latch missing pin until VIOLET_PIN is exported.",
        "reason": "The latch script reads the pin from the environment on start",
        "fields": {"symptom": "script exits 1", "cause": "pin unset", "fix": "export VIOLET_PIN"},
        "evidence": ["src/fail_latch.py"]
    }));
    let work = WorkContext {
        project_id: Some(project.clone()),
        ..WorkContext::default()
    };
    store.save(&me, input, &work).await.unwrap();
    let traceback = "Traceback (most recent call last):\n  File \"src/fail_latch.py\", line 3, in <module>\n    raise RuntimeError(\"violet latch missing pin\")\nRuntimeError: violet latch missing pin\n";
    let recall = async |session: &str, command: &str, failure: &str| {
        store
            .command_recall(&me, session, Some(&project), command, Some(failure))
            .await
            .unwrap()
    };
    for command in ["python3 src/fail_latch.py", "python3 ./src/fail_latch.py"] {
        let recalled = recall(command, command, traceback).await;
        assert!(
            recalled.contains("Fail latch needs its pin set"),
            "{command}: {recalled}"
        );
    }
    let other_error =
        "Traceback (most recent call last):\nKeyError: missing violet config section here\n";
    assert!(
        recall("other-error", "python3 src/fail_latch.py", other_error)
            .await
            .is_empty()
    );
    // Same error, but the command runs another file (and a basename alone is not the file).
    for command in ["python3 src/other_latch.py", "python3 fail_latch.py"] {
        assert!(
            recall(command, command, traceback).await.is_empty(),
            "{command}"
        );
    }
    // A warning (no failure) still needs the exact command.
    assert!(
        store
            .command_recall(
                &me,
                "warn",
                Some(&project),
                "python3 src/fail_latch.py",
                None
            )
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn search_hit_increments_seen_and_not_fetched() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("seen").await;
    let id = store
        .save(&me, rule("Ledger audit trail"), &WorkContext::default())
        .await
        .unwrap()
        .id;
    let cards = store
        .search(
            &me,
            "ledger audit",
            None,
            5,
            1200,
            &cairn_core::retrieve::filter::Filter::default(),
        )
        .await
        .unwrap();
    assert!(cards.results.iter().any(|card| card.id == id));
    let fetched: i32 = sqlx::query_scalar("SELECT fetched FROM usage WHERE memory_id = $1")
        .bind(&id)
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(fetched, 0, "a search hit is seen, not used");
    let seen: i32 = sqlx::query_scalar("SELECT seen FROM usage WHERE memory_id = $1")
        .bind(&id)
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(seen, 1);
    db.finish().await;
}

#[tokio::test]
async fn agent_save_supersede_increments_fetched() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("supersede-use").await;
    let work = WorkContext::default();
    let old = store
        .save(&me, rule("Old supersede target"), &work)
        .await
        .unwrap()
        .id;
    let mut newer = rule("New supersede version");
    newer.supersedes = Some(old.clone());
    store.save(&me, newer, &work).await.unwrap();
    let fetched: i32 = sqlx::query_scalar("SELECT fetched FROM usage WHERE memory_id = $1")
        .bind(&old)
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert_eq!(fetched, 1);
    db.finish().await;
}

#[tokio::test]
async fn search_hit_does_not_use_a_push() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("search-push").await;
    let (project, _) = store
        .init_project(&me, "local:search-push", Some("Search push"))
        .await
        .unwrap();
    let context = WorkContext {
        project_id: Some(project.project_id.clone()),
        ..WorkContext::default()
    };
    let id = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "gotcha",
                "title": "Zebraquorum latch gotcha",
                "summary": "The zebraquorum latch sticks when the cache is warm.",
                "reason": "The test needs a pushed gotcha that search can find.",
                "fields": {"fix": "Reset the zebraquorum latch."}
            })),
            &context,
        )
        .await
        .unwrap()
        .id;
    for session in ["d1", "d2", "d3"] {
        let (text, _) = store
            .prompt_recall(
                &me,
                session,
                context.clone(),
                "the zebraquorum latch gotcha with a warm cache",
                None,
            )
            .await
            .unwrap();
        assert!(text.contains(&id), "{session} lost the gotcha: {text}");
    }
    let hits = store
        .search(
            &me,
            "zebraquorum",
            None,
            5,
            1200,
            &cairn_core::retrieve::filter::Filter::default(),
        )
        .await
        .unwrap();
    assert!(hits.results.iter().any(|card| card.id == id));
    let row: (i32, bool) =
        sqlx::query_as("SELECT used, muted FROM push_usage WHERE memory_id = $1")
            .bind(&id)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert_eq!(row, (0, false), "a search hit does not use a push");
    for session in ["d4"] {
        let (text, _) = store
            .prompt_recall(
                &me,
                session,
                context.clone(),
                "the zebraquorum latch gotcha with a warm cache",
                None,
            )
            .await
            .unwrap();
        assert!(text.contains(&id), "{session} lost the gotcha: {text}");
    }
    db.finish().await;
}

#[tokio::test]
async fn rule_and_preference_are_never_muted() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("never-mute").await;
    let work = WorkContext::default();
    let rule_id = store
        .save(&me, rule("Personal quiet hours rule"), &work)
        .await
        .unwrap()
        .id;
    let preference_id = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "preference",
                "scope": "personal",
                "title": "Personal quiet hours preference",
                "summary": "Quiet hours stay on the calendar even after several unread briefs.",
                "reason": "A preference the person asked to keep showing."
            })),
            &work,
        )
        .await
        .unwrap()
        .id;
    for session in ["e1", "e2", "e3", "e4"] {
        let brief = store
            .brief(&me, &work, Some(session), BriefBudget::Extended)
            .await
            .unwrap();
        assert!(
            brief.memory_ids.contains(&rule_id),
            "{session} dropped the rule: {}",
            brief.text
        );
        assert!(
            brief.memory_ids.contains(&preference_id),
            "{session} dropped the preference: {}",
            brief.text
        );
    }
    let muted: Vec<bool> = sqlx::query_scalar(
        "SELECT muted FROM push_usage WHERE memory_id = ANY($1) ORDER BY memory_id",
    )
    .bind(vec![rule_id, preference_id])
    .fetch_all(store.pool())
    .await
    .unwrap();
    assert_eq!(muted, [false, false]);
    db.finish().await;
}

#[tokio::test]
async fn a_gotcha_stays_after_three_unused_pushes() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("mute-gotcha").await;
    let (project, _) = store
        .init_project(&me, "local:mute-gotcha", Some("Mute gotcha"))
        .await
        .unwrap();
    let context = WorkContext {
        project_id: Some(project.project_id.clone()),
        ..WorkContext::default()
    };
    let id = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "gotcha",
                "title": "Amber latch gotcha",
                "summary": "The amber latch sticks when the build cache is warm.",
                "reason": "The test needs a gotcha that nobody fetches.",
                "fields": {"fix": "Reset the amber latch and retry the build."}
            })),
            &context,
        )
        .await
        .unwrap()
        .id;
    for session in ["f1", "f2", "f3"] {
        let (text, _) = store
            .prompt_recall(
                &me,
                session,
                context.clone(),
                "the amber latch gotcha with a warm build cache",
                None,
            )
            .await
            .unwrap();
        assert!(text.contains(&id), "{session} lost the gotcha: {text}");
    }
    let muted: bool = sqlx::query_scalar("SELECT muted FROM push_usage WHERE memory_id = $1")
        .bind(&id)
        .fetch_one(store.pool())
        .await
        .unwrap();
    assert!(!muted, "a card that says enough needs no fetch");
    for session in ["f4"] {
        let (text, _) = store
            .prompt_recall(
                &me,
                session,
                context.clone(),
                "the amber latch gotcha with a warm build cache",
                None,
            )
            .await
            .unwrap();
        assert!(text.contains(&id), "{session} lost the gotcha: {text}");
    }
    db.finish().await;
}

#[tokio::test]
async fn a_rule_muted_before_the_upgrade_is_shown() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("mute-rule").await;
    let (project, _) = store
        .init_project(&me, "local:mute-rule", Some("Mute rule"))
        .await
        .unwrap();
    let context = WorkContext {
        project_id: Some(project.project_id.clone()),
        ..WorkContext::default()
    };
    let id = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "rule",
                "scope": "project",
                "title": "Amber latch project rule",
                "summary": "The amber latch rule stays visible after an old mute.",
                "reason": "A rule muted before the upgrade must still be shown."
            })),
            &context,
        )
        .await
        .unwrap()
        .id;
    sqlx::query(
        "INSERT INTO push_usage (person_id, memory_id, pushed, muted)
         VALUES ($1, $2, 3, true)
         ON CONFLICT (person_id, memory_id) DO UPDATE SET muted = true",
    )
    .bind(&me)
    .bind(&id)
    .execute(store.pool())
    .await
    .unwrap();
    let brief = store
        .brief(&me, &context, Some("r1"), BriefBudget::Extended)
        .await
        .unwrap();
    assert!(
        brief.memory_ids.contains(&id),
        "a rule muted before the upgrade was hidden: {}",
        brief.text
    );
    db.finish().await;
}

#[tokio::test]
async fn a_session_start_does_not_list_a_relearned_gotcha() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("relearn").await;
    let proven = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "gotcha",
                "scope": "personal",
                "title": "Relearned personal gotcha",
                "summary": "Agents keep rediscovering this latch.",
                "reason": "Saved again across sessions.",
                "fields": {"symptom": "repeated save", "cause": "missed", "fix": "read it"}
            })),
            &WorkContext::default(),
        )
        .await
        .unwrap()
        .id;
    sqlx::query("UPDATE memories SET proof_count = 3 WHERE memory_id = $1")
        .bind(&proven)
        .execute(store.pool())
        .await
        .unwrap();
    let brief = store
        .brief(&me, &WorkContext::default(), None, BriefBudget::Extended)
        .await
        .unwrap();
    assert!(!brief.memory_ids.contains(&proven), "{}", brief.text);
    assert!(brief.text.is_empty(), "{}", brief.text);
    db.finish().await;
}

#[tokio::test]
async fn rule_acronym_is_a_key_term_a_query_finds() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("me").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/cairn", None)
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project.project_id.clone()),
        ..WorkContext::default()
    };
    let rule_id = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "rule",
                "scope": "project",
                "title": "Test memories stay in an E2E project",
                "summary": "Every memory made while testing goes into a dedicated E2E project.",
                "reason": "because the test needs one"
            })),
            &work,
        )
        .await
        .unwrap()
        .id;
    let decision_id = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "decision",
                "scope": "project",
                "title": "E2E runs use a disposable server",
                "summary": "Runs use a disposable server and database.",
                "reason": "because the test needs one"
            })),
            &work,
        )
        .await
        .unwrap()
        .id;
    let rule = store.get(&me, &rule_id).await.unwrap();
    assert!(
        rule.entities
            .iter()
            .any(|entity| entity.kind == EntityKind::Term && entity.name == "e2e"),
        "{:?}",
        rule.entities
    );
    let decision = store.get(&me, &decision_id).await.unwrap();
    assert!(
        !decision
            .entities
            .iter()
            .any(|entity| entity.kind == EntityKind::Term && entity.name == "e2e"),
        "{:?}",
        decision.entities
    );
    let found = store
        .search(
            &me,
            "E2E Grok real usage",
            None,
            5,
            1200,
            &cairn_core::retrieve::filter::Filter {
                context: Some(work),
                ..cairn_core::retrieve::filter::Filter::default()
            },
        )
        .await
        .unwrap();
    assert!(
        found.results.iter().any(|card| card.id == rule_id),
        "{:?}",
        found
            .results
            .iter()
            .map(|card| &card.id)
            .collect::<Vec<_>>()
    );
    db.finish().await;
}

#[tokio::test]
async fn brief_lists_the_active_status_first_and_topic_skips_status() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("status-brief").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/status-brief", None)
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project.project_id.clone()),
        repository: Some("github.com/acme/status-brief".into()),
        branch: Some("main".into()),
        worktree: Some("wt".into()),
        ..WorkContext::default()
    };
    let with_file = WorkContext {
        files: vec!["src/plan.rs".into()],
        ..work.clone()
    };
    let note = |title: &str, kind: &str| {
        save_input(serde_json::json!({
            "kind": kind,
            "scope": "project",
            "title": title,
            "summary": format!("{title} is written down for this project."),
            "reason": "because the test needs one"
        }))
    };
    let older = store
        .save(&me, note("Older plan for the release", "status"), &work)
        .await
        .unwrap()
        .id;
    let active = store
        .save(
            &me,
            note("Current plan for the release", "status"),
            &with_file,
        )
        .await
        .unwrap()
        .id;
    let rules = [
        store
            .save(&me, note("Ship from the main branch", "rule"), &with_file)
            .await
            .unwrap()
            .id,
        store
            .save(&me, note("Name one release owner", "rule"), &work)
            .await
            .unwrap()
            .id,
        store
            .save(&me, note("Page after two failures", "rule"), &work)
            .await
            .unwrap()
            .id,
    ];
    sqlx::query(
        r#"INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary,
                                 evidence_hash, identity_hash, fields, repo, repo_branch, repo_worktree)
           VALUES ('status_brief_handoff', $1, $2, 'personal', 'handoff', 'Handoff for the plan',
                   'The checkout handoff names the current plan.',
                   'e_status_handoff', 'id_status_handoff', '{"files":["src/plan.rs"]}'::jsonb,
                   $3, 'main', 'wt')"#,
    )
    .bind(&me)
    .bind(&project.project_id)
    .bind("github.com/acme/status-brief")
    .execute(store.pool())
    .await
    .unwrap();
    let brief = store
        .brief(&me, &work, None, BriefBudget::Extended)
        .await
        .unwrap()
        .text;
    let status_at = brief
        .find(&active)
        .unwrap_or_else(|| panic!("status card missing: {brief}"));
    assert!(!brief.contains("status_brief_handoff"), "{brief}");
    assert!(brief.contains(r#""why":"current status""#), "{brief}");
    assert!(
        brief.contains("Current plan for the release is written down for this project."),
        "{brief}"
    );
    for (id, title) in [
        (&rules[0], "Ship from the main branch"),
        (&rules[1], "Name one release owner"),
        (&rules[2], "Page after two failures"),
    ] {
        let line = format!(r#"{{"id":"{id}","title":"{title}"}}"#);
        let at = brief
            .find(&line)
            .unwrap_or_else(|| panic!("rule one-liner missing: {brief}"));
        assert!(status_at < at, "{brief}");
    }
    assert!(!brief.contains(&older), "{brief}");
    assert!(!brief.contains("Older plan for the release"), "{brief}");
    let topic = store
        .topic(&me, "src/plan.rs", &with_file, None)
        .await
        .unwrap();
    assert!(
        topic.notes.iter().all(|note| note.id != active) && !topic.memory_ids.contains(&active),
        "status returned by topic: {topic:?}"
    );
    assert!(
        topic
            .card
            .as_ref()
            .is_none_or(|card| !card.contains(&active)),
        "{topic:?}"
    );
    assert!(
        topic.memory_ids.contains(&rules[0]) || topic.notes.iter().any(|note| note.id == rules[0]),
        "the file rule should still match: {topic:?}"
    );
    db.finish().await;
}

#[tokio::test]
async fn brief_shows_a_project_rule_from_another_branch_and_hides_that_branch_status() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("branch-brief").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/branch-brief", None)
        .await
        .unwrap();
    let on = |branch: &str| WorkContext {
        project_id: Some(project.project_id.clone()),
        repository: Some("github.com/acme/branch-brief".into()),
        branch: Some(branch.into()),
        ..WorkContext::default()
    };
    let decision = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "rule",
                "scope": "project",
                "title": "Ship the queue on every branch",
                "summary": "The queue decision applies on every project branch.",
                "reason": "because the test needs one"
            })),
            &on("feature-x"),
        )
        .await
        .unwrap()
        .id;
    let status = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "status",
                "scope": "project",
                "title": "Feature checkout plan for the release",
                "summary": "The feature checkout plan covers work still on that branch.",
                "reason": "because the test needs one"
            })),
            &on("feature-x"),
        )
        .await
        .unwrap()
        .id;
    let brief = store
        .brief(&me, &on("main"), None, BriefBudget::Extended)
        .await
        .unwrap();
    assert!(
        brief.memory_ids.contains(&decision),
        "feature-x decision missing from the main brief: {}",
        brief.text
    );
    assert!(
        !brief.memory_ids.contains(&status) && !brief.text.contains(&status),
        "feature-x status leaked into the main brief: {}",
        brief.text
    );
    db.finish().await;
}

#[tokio::test]
async fn brief_keeps_a_project_rule_only_and_prompt_recall_returns_a_decision() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("brief-lanes").await;
    let (project, _) = store
        .init_project(&me, "github.com/acme/brief-lanes", None)
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project.project_id.clone()),
        ..WorkContext::default()
    };
    let save = |kind: &str, title: &str, fields: serde_json::Value| {
        let (kind, title) = (kind.to_owned(), title.to_owned());
        let work = work.clone();
        let me = me.clone();
        async move {
            store
                .save(
                    &me,
                    save_input(serde_json::json!({
                        "kind": kind,
                        "scope": "project",
                        "title": title,
                        "summary": format!("{title} is recorded for this project."),
                        "reason": "because the test needs one",
                        "fields": fields
                    })),
                    &work,
                )
                .await
                .unwrap()
                .id
        }
    };
    let rule = save(
        "rule",
        "Keep the amber queue isolated",
        serde_json::json!({}),
    )
    .await;
    let plain_decision = save(
        "decision",
        "Choose the violet scheduler",
        serde_json::json!({"context": "The project picks one scheduler."}),
    )
    .await;
    let plain_gotcha = save(
        "gotcha",
        "Amber latch sticks closed",
        serde_json::json!({"symptom": "the latch sticks", "cause": "warm cache", "fix": "reset the latch"}),
    )
    .await;
    let relearned = save(
        "decision",
        "Pin the cobalt release owner",
        serde_json::json!({"context": "One person owns the release."}),
    )
    .await;
    sqlx::query("UPDATE memories SET proof_count = 3 WHERE memory_id = $1")
        .bind(&relearned)
        .execute(store.pool())
        .await
        .unwrap();
    let brief = store
        .brief(&me, &work, None, BriefBudget::Extended)
        .await
        .unwrap();
    assert!(brief.memory_ids.contains(&rule), "{}", brief.text);
    assert!(!brief.memory_ids.contains(&relearned), "{}", brief.text);
    assert!(
        !brief.memory_ids.contains(&plain_decision),
        "{}",
        brief.text
    );
    assert!(!brief.memory_ids.contains(&plain_gotcha), "{}", brief.text);
    let (text, spent) = store
        .prompt_recall(
            &me,
            "plain-decision",
            work,
            "Choose the violet scheduler",
            None,
        )
        .await
        .unwrap();
    assert!(!spent, "{text}");
    assert!(text.contains("Choose the violet scheduler"), "{text}");
    db.finish().await;
}

#[tokio::test]
async fn personal_status_stays_in_its_project_brief_and_a_personal_rule_travels() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("applies-brief").await;
    let (project_a, _) = store
        .init_project(&me, "local:applies-a", Some("Project A"))
        .await
        .unwrap();
    let (project_b, _) = store
        .init_project(&me, "local:applies-b", Some("Project B"))
        .await
        .unwrap();
    let in_a = WorkContext {
        project_id: Some(project_a.project_id.clone()),
        ..WorkContext::default()
    };
    let status = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "status",
                "scope": "personal",
                "title": "Personal checkout plan for project A",
                "summary": "This personal status applies only inside the project where it was saved.",
                "reason": "because the test needs one"
            })),
            &in_a,
        )
        .await
        .unwrap()
        .id;
    let rule = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "rule",
                "scope": "personal",
                "title": "Personal rule saved inside project A",
                "summary": "A personal rule saved in one project still applies in every project.",
                "reason": "because the test needs one"
            })),
            &in_a,
        )
        .await
        .unwrap()
        .id;
    let brief_a = store
        .brief(
            &me,
            &WorkContext {
                project_id: Some(project_a.project_id.clone()),
                ..WorkContext::default()
            },
            None,
            BriefBudget::Extended,
        )
        .await
        .unwrap();
    let brief_b = store
        .brief(
            &me,
            &WorkContext {
                project_id: Some(project_b.project_id.clone()),
                ..WorkContext::default()
            },
            None,
            BriefBudget::Extended,
        )
        .await
        .unwrap();
    assert!(
        brief_a.memory_ids.contains(&status),
        "personal status missing from its project brief: {}",
        brief_a.text
    );
    assert!(
        !brief_b.memory_ids.contains(&status) && !brief_b.text.contains(&status),
        "personal status leaked into the other project brief: {}",
        brief_b.text
    );
    assert!(
        brief_b.memory_ids.contains(&rule),
        "personal rule missing from the other project brief: {}",
        brief_b.text
    );
    db.finish().await;
}

#[tokio::test]
async fn personal_gotcha_stays_in_its_project_topic_and_search_still_finds_it() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("applies-topic").await;
    let (project_a, _) = store
        .init_project(&me, "local:applies-topic-a", Some("Project A"))
        .await
        .unwrap();
    let (project_b, _) = store
        .init_project(&me, "local:applies-topic-b", Some("Project B"))
        .await
        .unwrap();
    let gotcha = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "gotcha",
                "scope": "personal",
                "title": "Zetafile checkout gotcha",
                "summary": "Opening src/a.rs from the wrong project hits this personal gotcha.",
                "reason": "because the test needs one",
                "fields": {
                    "symptom": "the file note appears in the wrong project",
                    "cause": "the gotcha was saved inside project A",
                    "fix": "Keep the personal gotcha in the project where it was saved."
                }
            })),
            &WorkContext {
                project_id: Some(project_a.project_id.clone()),
                files: vec!["src/a.rs".into()],
                ..WorkContext::default()
            },
        )
        .await
        .unwrap()
        .id;
    let topic_a = store
        .topic(
            &me,
            "src/a.rs",
            &WorkContext {
                project_id: Some(project_a.project_id.clone()),
                ..WorkContext::default()
            },
            None,
        )
        .await
        .unwrap();
    let topic_b = store
        .topic(
            &me,
            "src/a.rs",
            &WorkContext {
                project_id: Some(project_b.project_id.clone()),
                ..WorkContext::default()
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        topic_a.memory_ids.contains(&gotcha),
        "personal gotcha missing from its project topic: {topic_a:?}"
    );
    assert!(
        !topic_b.memory_ids.contains(&gotcha)
            && topic_b.notes.iter().all(|note| note.id != gotcha)
            && topic_b
                .card
                .as_ref()
                .is_none_or(|card| !card.contains(&gotcha)),
        "personal gotcha leaked into the other project topic: {topic_b:?}"
    );
    let found = store
        .search(
            &me,
            "zetafile checkout gotcha",
            None,
            5,
            1200,
            &cairn_core::retrieve::filter::Filter {
                context: Some(WorkContext {
                    project_id: Some(project_b.project_id.clone()),
                    ..WorkContext::default()
                }),
                ..cairn_core::retrieve::filter::Filter::default()
            },
        )
        .await
        .unwrap();
    assert!(
        found.results.iter().any(|card| card.id == gotcha),
        "search from the other project missed the personal gotcha: {found:?}"
    );
    db.finish().await;
}

#[tokio::test]
async fn a_stale_label_stays_searchable_and_out_of_push() {
    use cairn_core::retrieve::filter::Filter;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("label-push").await;
    let (project, _) = store
        .init_project(&me, "local:label-push", Some("Label Push"))
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project.project_id.clone()),
        ..WorkContext::default()
    };
    let phrase =
        "RuntimeError: the quillspan latch stays shut until the amber queue drains completely.";
    let gotcha = |title: &str| {
        save_input(serde_json::json!({
            "kind": "gotcha",
            "scope": "project",
            "title": title,
            "summary": phrase,
            "reason": "The test needs the same match terms on four memories.",
            "fields": {
                "symptom": "the latch stays shut",
                "cause": "the amber queue",
                "fix": "drain the queue"
            }
        }))
    };
    let pinned = store
        .save(&me, gotcha("Pinned quillspan latch"), &work)
        .await
        .unwrap()
        .id;
    let feedback = store
        .save(&me, gotcha("Feedback quillspan latch"), &work)
        .await
        .unwrap()
        .id;
    let candidate = store
        .save(&me, gotcha("Candidate quillspan latch"), &work)
        .await
        .unwrap()
        .id;
    let clean = store
        .save(&me, gotcha("Clean quillspan latch"), &work)
        .await
        .unwrap()
        .id;
    for id in [&pinned, &feedback, &candidate, &clean] {
        sqlx::query(
            "INSERT INTO entities (memory_id, kind, name) VALUES
                ($1, 'file', 'src/quillspan.rs'), ($1, 'command', 'quillspan-check')",
        )
        .bind(id)
        .execute(store.pool())
        .await
        .unwrap();
    }
    sqlx::query("UPDATE memories SET stale_cause = 'missing' WHERE memory_id = $1")
        .bind(&pinned)
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE memories SET stale_cause = 'feedback' WHERE memory_id = $1")
        .bind(&feedback)
        .execute(store.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE memories SET rank = 'candidate' WHERE memory_id = $1")
        .bind(&candidate)
        .execute(store.pool())
        .await
        .unwrap();
    store.set_pinned(&me, &pinned, true).await.unwrap();

    let cards = store
        .search(&me, "quillspan", None, 10, 4000, &Filter::default())
        .await
        .unwrap();
    let ids: Vec<_> = cards.results.iter().map(|card| card.id.as_str()).collect();
    for id in [&pinned, &feedback, &candidate, &clean] {
        assert!(ids.contains(&id.as_str()), "search missed {id}: {ids:?}");
    }
    let pinned_card = cards.results.iter().find(|card| card.id == pinned).unwrap();
    assert_eq!(pinned_card.stale_cause.as_deref(), Some("missing"));
    assert_eq!(pinned_card.label.as_deref(), Some("file deleted"));
    let brief = store
        .brief(&me, &work, Some("brief-label"), BriefBudget::Extended)
        .await
        .unwrap();
    assert!(brief.memory_ids.contains(&pinned), "{}", brief.text);
    assert!(
        brief.text.contains("\"status\":\"stale\""),
        "{}",
        brief.text
    );

    let prompt = store
        .prompt_recall(&me, "prompt-label", work.clone(), phrase, None)
        .await
        .unwrap();
    assert!(prompt.0.contains("Clean quillspan latch"), "{}", prompt.0);
    for title in [
        "Pinned quillspan latch",
        "Feedback quillspan latch",
        "Candidate quillspan latch",
    ] {
        assert!(
            !prompt.0.contains(title),
            "{title} was pushed: {}",
            prompt.0
        );
    }
    let topic = store
        .topic(&me, "src/quillspan.rs", &work, Some("topic-label"))
        .await
        .unwrap();
    assert_eq!(topic.memory_ids, vec![clean.clone()], "{topic:?}");
    let command = store
        .command_recall(
            &me,
            "command-label",
            Some(&project.project_id),
            "quillspan-check",
            None,
        )
        .await
        .unwrap();
    assert!(command.contains("Clean quillspan latch"), "{command}");
    for title in [
        "Pinned quillspan latch",
        "Feedback quillspan latch",
        "Candidate quillspan latch",
    ] {
        assert!(!command.contains(title), "{title} was pushed: {command}");
    }
    // Three earlier pushes mute a gotcha. The error session starts from a clean push counter.
    sqlx::query("DELETE FROM push_usage WHERE person_id = $1")
        .bind(&me)
        .execute(store.pool())
        .await
        .unwrap();
    let error = store
        .command_recall(
            &me,
            "error-label",
            Some(&project.project_id),
            "quillspan-check",
            Some(phrase),
        )
        .await
        .unwrap();
    assert!(error.contains("Clean quillspan latch"), "{error}");
    for title in [
        "Pinned quillspan latch",
        "Feedback quillspan latch",
        "Candidate quillspan latch",
    ] {
        assert!(!error.contains(title), "{title} was pushed: {error}");
    }
    db.finish().await;
}

#[tokio::test]
async fn command_recall_names_rules_without_matching_ordinary_commands() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let owner = db.person("named-command-rule").await;
    let (first, _) = store
        .init_project(&owner, "local:rule-p1", Some("Rule P1"))
        .await
        .unwrap();
    let (second, _) = store
        .init_project(&owner, "local:rule-p2", Some("Rule P2"))
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(first.project_id),
        ..WorkContext::default()
    };
    let rule = store.save(&owner, save_input(serde_json::json!({
        "kind": "rule", "scope": "personal",
        "title": "OpenCode DeepSeek: one small task per session",
        "summary": "Give OpenCode DeepSeek a single small task each session. Run tests and build afterwards.",
        "reason": "The worker stays focused."
    })), &work).await.unwrap();
    store
        .save(
            &owner,
            save_input(serde_json::json!({
                "kind": "rule", "scope": "personal", "title": "Pin Unity to 6.3 LTS",
                "summary": "Build the game with Unity 6.3 LTS and Node 5.5 builds stay separate.",
                "reason": "The engine version matters."
            })),
            &work,
        )
        .await
        .unwrap();
    let command = "orca orchestration worker-start --from sender --spec 'one small task' --worktree current --agent opencode --model 'opencode/deepseek-v4.1-flash-free#max' --json";
    let recall = async |cmd: &str, failure| {
        store
            .command_recall(
                &owner,
                "rule-p2-session",
                Some(&second.project_id),
                cmd,
                failure,
            )
            .await
            .unwrap()
    };
    for cmd in [
        "cargo test",
        "git status",
        "ls",
        "npm run build",
        "orca orchestration worker-start --agent opencode --model 'opencode/another-model'",
        "orca orchestration worker-start --agent codex --model gpt-6.3-astra",
        "orca orchestration worker-start --agent claude --model claude-opus-5-5",
    ] {
        let got = recall(cmd, None).await;
        assert!(got.is_empty(), "{cmd}: {got}");
    }
    let text = recall(command, None).await;
    assert!(text.contains(&rule.id), "{text}");
    assert!(text.len() <= 300, "{text}");
    assert!(
        recall(command, Some("Error: worker was not able to start"))
            .await
            .is_empty()
    );
    assert!(recall(command, None).await.is_empty());
    db.finish().await;
}

#[tokio::test]
async fn documented_command_prefix_reaches_warnings_and_failures() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let owner = db.person("command-prefix").await;
    let (project, _) = store
        .init_project(
            &owner,
            "local:e2e-command-prefix",
            Some("E2E command prefix"),
        )
        .await
        .unwrap();
    let project = project.project_id;
    let work = WorkContext {
        project_id: Some(project.clone()),
        ..WorkContext::default()
    };
    let failure = "Error: poisoned target directory blocks artifact generation";
    let save =
        async |title: &str, evidence: &str| {
            store.save(&owner, save_input(serde_json::json!({
            "kind": "gotcha", "scope": "project", "title": title,
            "summary": failure, "reason": "The failure repeats with old cached artifacts.",
            "evidence": [evidence], "fields": {"fix": "Regenerate the cached artifacts."},
        })), &work).await.unwrap().id
        };
    let base = save("Rust test target cache", "cargo test").await;
    let quoted = save(
        "Python rebuild output folder",
        "python3 'tools/build local assets.py'",
    )
    .await;
    let _prose = save(
        "An observation about version control",
        "The word git appears in this guide",
    )
    .await;
    let recall = async |session: &str, cmd: &str, err: Option<&str>| {
        store
            .command_recall(&owner, session, Some(&project), cmd, err)
            .await
            .unwrap()
    };
    assert!(recall("base", "cargo test", None).await.contains(&base));
    assert!(
        recall(
            "extended",
            "sudo env X=1 caffeinate -i cargo test --workspace",
            None
        )
        .await
        .contains(&base)
    );
    assert!(
        recall("extended", "cargo test --workspace", Some(failure))
            .await
            .contains(&base)
    );
    assert!(
        recall("other", "cargo build --workspace", None)
            .await
            .is_empty()
    );
    assert!(
        recall("other", "cargo build --workspace", Some(failure))
            .await
            .is_empty()
    );
    assert!(
        recall(
            "quoted",
            "python3 \"tools/build local assets.py\" --fast",
            None
        )
        .await
        .contains(&quoted)
    );
    assert!(
        recall("other-file", "python3 'tools/build something.py'", None)
            .await
            .is_empty()
    );
    assert!(recall("prose", "git status", None).await.is_empty());
    let legacy = store
        .command_recall_in(
            &owner,
            "legacy-command",
            Some(&project),
            "python3 'tools/build local",
            None,
            None,
            &RecallFacts {
                command: Some("python3 'tools/build local assets.py' --fast".into()),
                ..RecallFacts::default()
            },
        )
        .await
        .unwrap();
    assert!(legacy.contains(&quoted), "{legacy}");
    db.finish().await;
}

#[tokio::test]
async fn prompt_recall_puts_more_than_34_bytes_of_summary_on_one_card() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("prompt-card-text").await;
    let (project, _) = store
        .init_project(
            &me,
            "local:e2e-prompt-card-text",
            Some("E2E prompt card text"),
        )
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project.project_id),
        ..WorkContext::default()
    };
    let summary = "Rebuild the quartz claim index after schema changes and verify the worker logs";
    let saved = store
        .save(
            &me,
            save_input(serde_json::json!({
                "kind": "decision", "scope": "project", "title": "Quartz claim index recovery",
                "summary": summary, "reason": "Recovery depends on rebuilding the old index.",
                "fields": {"context": "The worker fails on an old schema."},
            })),
            &work,
        )
        .await
        .unwrap();
    let (text, _) = store
        .prompt_recall(&me, "prompt-card-text", work, summary, None)
        .await
        .unwrap();
    assert!(
        text.contains("Rebuild the quartz claim index after"),
        "{text}"
    );
    assert!(text.contains(&format!("(id {})", saved.id)), "{text}");
    assert!(
        text.ends_with("(end of Cairn notes)") && text.len() <= PROMPT_MAX_BYTES,
        "{text}"
    );
    db.finish().await;
}

#[tokio::test]
async fn prompt_paraphrase_checks_a_second_candidate_after_a_title_mismatch() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let person = db.person("me").await;
    let store = &db.store;
    let context = WorkContext::default();
    let mut ids = Vec::new();
    for (title, cosine) in [
        ("Granite weather vane", 0.70),
        ("Approval queue policy", 0.64),
    ] {
        let id = store.save(&person, rule(title), &context).await.unwrap().id;
        store
            .upsert_embedding(
                &id,
                &current_embedding_hash(store, &id).await,
                &tilted(cosine, 1),
            )
            .await
            .unwrap();
        ids.push(id);
    }
    let (text, _) = store
        .prompt_recall_with_semantics(
            &person,
            "title-shortlist",
            context,
            "Worker session saves remain held pending review.",
            Some(&tilted(1.0, 1)),
            &[],
            None,
            PROMPT_MAX_BYTES,
            async |titles| {
                Some(
                    titles
                        .iter()
                        .map(|(title, _)| *title == "Approval queue policy")
                        .collect(),
                )
            },
        )
        .await
        .unwrap();
    assert!(text.contains(&ids[1]) && !text.contains(&ids[0]), "{text}");
    sqlx::query("UPDATE memories SET status = 'superseded' WHERE memory_id = $1")
        .bind(&ids[0])
        .execute(store.pool())
        .await
        .unwrap();
    for (session, cosine, has_title, expected) in [
        ("missing-strong-title", 0.64, false, true),
        ("missing-weak-title", 0.59, false, false),
        ("actual-title-mismatch", 0.64, true, false),
    ] {
        sqlx::query("UPDATE memories SET embedding = $2::vector WHERE memory_id = $1")
            .bind(&ids[1])
            .bind(vector_literal(&tilted(cosine, 1)))
            .execute(store.pool())
            .await
            .unwrap();
        let (text, _) = store
            .prompt_recall_with_semantics(
                &person,
                session,
                WorkContext::default(),
                "Worker session saves remain held pending review.",
                Some(&tilted(1.0, 1)),
                &[],
                None,
                PROMPT_MAX_BYTES,
                async |titles| has_title.then(|| vec![false; titles.len()]),
            )
            .await
            .unwrap();
        assert_eq!(text.contains(&ids[1]), expected, "{session}: {text}");
    }
    db.finish().await;
}

async fn session_row(db: &TestDb, person: &str, id: &str) {
    sqlx::query("INSERT INTO sessions (person_id, session_id) VALUES ($1, $2)")
        .bind(person)
        .bind(id)
        .execute(db.store.pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn every_connection_of_the_pool_runs_with_jit_off() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    // Cairn's queries are short lookups; the planner over-prices the visibility subplans on a
    // large archive and starts JIT, which cost more than the query. Several connections, not one.
    let mut held = Vec::new();
    for _ in 0..3 {
        let mut conn = db.store.pool().acquire().await.unwrap();
        let jit: String = sqlx::query_scalar("SHOW jit")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(jit, "off");
        held.push(conn);
    }
    drop(held);
    db.finish().await;
}

#[tokio::test]
async fn new_rules_answers_without_the_person_lock_when_nothing_can_be_pending() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let owner = db.person("new-rules-idle").await;
    let work = WorkContext::default();
    session_row(&db, &owner, "idle").await;
    // Another request of this person holds the lock that serializes session pushes.
    let mut holder = store.pool().begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext(current_schema() || ':session_shown'), hashtext($1))")
        .bind(&owner)
        .execute(&mut *holder)
        .await
        .unwrap();
    let ask = || async {
        tokio::time::timeout(
            std::time::Duration::from_millis(500),
            store.new_rules(&owner, "idle", &work),
        )
        .await
        .expect("new_rules waited for the person lock")
        .unwrap()
    };
    // No brief, no cursor.
    assert!(ask().await.is_empty());
    // A cursor with no newer rule.
    sqlx::query("UPDATE sessions SET rule_recall_after = now() WHERE session_id = 'idle'")
        .execute(store.pool())
        .await
        .unwrap();
    assert!(ask().await.is_empty());
    holder.rollback().await.unwrap();
    db.finish().await;
}

#[tokio::test]
async fn the_new_rules_probe_stays_false_for_rules_the_session_can_never_be_shown() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let owner = db.person("probe-filters").await;
    let other = db.person("probe-other").await;
    let work = WorkContext::default();
    session_row(&db, &owner, "s").await;
    sqlx::query(
        "UPDATE sessions SET rule_recall_after = now() - interval '1 hour' WHERE session_id = 's'",
    )
    .execute(store.pool())
    .await
    .unwrap();
    // The person lock is held, so an answer that needs the full path waits behind it.
    let mut holder = store.pool().begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext(current_schema() || ':session_shown'), hashtext($1))")
        .bind(&owner)
        .execute(&mut *holder)
        .await
        .unwrap();
    let ask = || async {
        tokio::time::timeout(
            std::time::Duration::from_millis(500),
            store.new_rules(&owner, "s", &work),
        )
        .await
    };
    let idle = async |why: &str| {
        let answer = ask()
            .await
            .unwrap_or_else(|_| panic!("{why}: waited for the person lock"));
        assert!(answer.unwrap().is_empty(), "{why}");
    };
    store
        .save(&other, rule("Other person's personal rule"), &work)
        .await
        .unwrap();
    idle("another person's personal rule").await;
    let candidate = store
        .save(&owner, rule("Rule still a candidate"), &work)
        .await
        .unwrap()
        .id;
    sqlx::query("UPDATE memories SET rank = 'candidate' WHERE memory_id = $1")
        .bind(&candidate)
        .execute(store.pool())
        .await
        .unwrap();
    idle("a candidate").await;
    let own = store
        .save(&owner, rule("Rule this session saved"), &work)
        .await
        .unwrap()
        .id;
    sqlx::query("INSERT INTO memory_sessions (person_id, session_id, memory_id, role) VALUES ($1, 's', $2, 'saved')")
        .bind(&owner)
        .bind(&own)
        .execute(store.pool())
        .await
        .unwrap();
    idle("the session's own save").await;
    let seen = store
        .save(&owner, rule("Rule already shown"), &work)
        .await
        .unwrap()
        .id;
    sqlx::query("INSERT INTO session_shown (person_id, session_id, memory_id, source) VALUES ($1, 's', $2, 'brief')")
        .bind(&owner)
        .bind(&seen)
        .execute(store.pool())
        .await
        .unwrap();
    idle("an already shown rule").await;
    // A candidate that is promoted can be shown, so the probe turns true again.
    sqlx::query("UPDATE memories SET rank = 'normal' WHERE memory_id = $1")
        .bind(&candidate)
        .execute(store.pool())
        .await
        .unwrap();
    assert!(
        ask().await.is_err(),
        "a promoted rule must take the full path"
    );
    holder.rollback().await.unwrap();
    let card = store.new_rules(&owner, "s", &work).await.unwrap();
    assert!(card.contains(&candidate), "{card}");
    db.finish().await;
}

#[tokio::test]
async fn two_rule_saves_committing_out_of_order_around_a_poll_both_arrive_once() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let owner = db.person("new-rules-order").await;
    let work = WorkContext::default();
    session_row(&db, &owner, "reader").await;
    store
        .brief(&owner, &work, Some("reader"), BriefBudget::Extended)
        .await
        .unwrap();
    // Save A starts first and commits last; save B starts later and commits before the poll.
    let a = store
        .save(&owner, rule("Rule A commits last"), &work)
        .await
        .unwrap()
        .id;
    let b = store
        .save(&owner, rule("Rule B commits first"), &work)
        .await
        .unwrap()
        .id;
    sqlx::query(
        "UPDATE memories SET created_at = now() - interval '3 seconds' WHERE memory_id = $1",
    )
    .bind(&a)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE memories SET created_at = now() - interval '2 seconds' WHERE memory_id = $1",
    )
    .bind(&b)
    .execute(store.pool())
    .await
    .unwrap();
    // The poll that sees B only: A is not committed yet.
    sqlx::query("UPDATE memories SET status = 'superseded' WHERE memory_id = $1")
        .bind(&a)
        .execute(store.pool())
        .await
        .unwrap();
    let first = store.new_rules(&owner, "reader", &work).await.unwrap();
    assert!(first.contains(&b) && !first.contains(&a), "{first}");
    // A commits with its older created_at.
    sqlx::query("UPDATE memories SET status = 'active' WHERE memory_id = $1")
        .bind(&a)
        .execute(store.pool())
        .await
        .unwrap();
    let second = store.new_rules(&owner, "reader", &work).await.unwrap();
    assert!(second.contains(&a) && !second.contains(&b), "{second}");
    let third = store.new_rules(&owner, "reader", &work).await.unwrap();
    assert!(third.is_empty(), "each rule arrives once: {third}");
    db.finish().await;
}

#[tokio::test]
async fn a_rule_saved_just_before_the_brief_still_reaches_the_session() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let owner = db.person("new-rules-overlap").await;
    let work = WorkContext::default();
    session_row(&db, &owner, "reader").await;
    store
        .brief(&owner, &work, Some("reader"), BriefBudget::Extended)
        .await
        .unwrap();
    // The save began before the brief and committed after its query: its created_at is older.
    let id = store
        .save(&owner, rule("Kumquat crates stay sealed"), &work)
        .await
        .unwrap()
        .id;
    sqlx::query(
        "UPDATE memories SET created_at = now() - interval '4 seconds' WHERE memory_id = $1",
    )
    .bind(&id)
    .execute(store.pool())
    .await
    .unwrap();
    let card = store.new_rules(&owner, "reader", &work).await.unwrap();
    assert!(card.contains(&id), "{card}");
    // The ledger keeps it from coming back.
    assert!(
        store
            .new_rules(&owner, "reader", &work)
            .await
            .unwrap()
            .is_empty()
    );
    db.finish().await;
}

#[tokio::test]
async fn command_recall_finds_a_rule_by_a_cue_in_its_summary_or_punctuated_title() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let owner = db.person("rule-cue-text").await;
    let work = WorkContext::default();
    let summary_rule = store
        .save(
            &owner,
            save_input(serde_json::json!({
                "kind": "rule", "scope": "personal", "title": "Commit hygiene",
                "summary": "Always run `git status` before you commit.",
                "reason": "Stray files get committed."
            })),
            &work,
        )
        .await
        .unwrap();
    let title_rule = store
        .save(
            &owner,
            save_input(serde_json::json!({
                "kind": "rule", "scope": "personal", "title": "Cargo-Nextest: run one suite",
                "summary": "Never run the whole workspace in one go.",
                "reason": "The machine runs out of disk."
            })),
            &work,
        )
        .await
        .unwrap();
    let recall = async |session: &str, cmd: &str| {
        store
            .command_recall(&owner, session, None, cmd, None)
            .await
            .unwrap()
    };
    assert!(recall("s1", "git status").await.contains(&summary_rule.id));
    assert!(
        recall("s2", "cargo nextest run")
            .await
            .contains(&title_rule.id)
    );
    assert!(recall("s3", "ls").await.is_empty());
    db.finish().await;
}

/// `memory_search` with `kind: "handoff"` and words no handoff has still returns the newest one,
/// within the access, chat, project and filter rules of every search.
#[tokio::test]
async fn a_handoff_search_that_matches_nothing_returns_the_last_useful_one() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (me, other) = (db.person("me").await, db.person("other").await);
    let project = |name: &'static str| {
        let me = me.clone();
        async move {
            let (project, _) = store.init_project(&me, name, None).await.unwrap();
            project.project_id
        }
    };
    let (one, two) = (
        project("github.com/acme/one").await,
        project("github.com/acme/two").await,
    );
    let chat = "c".repeat(64);
    let insert = async |id: &str, project: Option<&str>, chat: Option<&str>, age: i32| {
        sqlx::query(
            "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary,
                 evidence_hash, identity_hash, fields, repo, repo_branch, repo_worktree,
                 chat_id_hash, created_at)
             VALUES ($1, $2, $3, 'personal', 'handoff', 'Handoff: main', 'Task: publish the notes.',
                 $1, $1, '{\"files\":[\"README.md\"]}'::jsonb, $4, $5, $6, $7,
                 now() - make_interval(days => $8))",
        )
        .bind(id)
        .bind(&me)
        .bind(project)
        .bind(chat.is_none().then_some("github.com/acme/one"))
        .bind(chat.is_none().then_some("main"))
        .bind(chat.is_none().then_some("wt-1"))
        .bind(chat)
        .bind(age)
        .execute(store.pool())
        .await
        .unwrap();
    };
    insert("older_handoff", Some(&one), None, 3).await;
    insert("newest_handoff", Some(&one), None, 1).await;
    insert("other_project_handoff", Some(&two), None, 0).await;
    insert("chat_handoff", None, Some(&chat), 0).await;
    let checkout = WorkContext {
        project_id: Some(one.clone()),
        repository: Some("github.com/acme/one".into()),
        branch: Some("main".into()),
        worktree: Some("wt-1".into()),
        ..WorkContext::default()
    };
    let search = async |person: &str, filter: Filter| {
        store
            .search(person, "where did we stop", None, 5, 4_000, &filter)
            .await
            .unwrap()
            .results
    };
    let handoffs = |context: WorkContext| Filter {
        kind: Some(cairn_core::memory::Kind::Handoff),
        context: Some(context),
        ..Filter::default()
    };

    let found = search(&me, handoffs(checkout.clone())).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].id, "newest_handoff");
    assert_eq!(
        found[0].why.as_deref(),
        Some("no match for the query: the last useful handoff")
    );

    // Another person, another branch, and a search for another kind get nothing.
    assert!(search(&other, handoffs(checkout.clone())).await.is_empty());
    let elsewhere = WorkContext {
        branch: Some("feat".into()),
        ..checkout.clone()
    };
    assert!(search(&me, handoffs(elsewhere)).await.is_empty());
    let any_kind = Filter {
        context: Some(checkout.clone()),
        ..Filter::default()
    };
    assert!(search(&me, any_kind).await.is_empty());

    // A chat gets its own handoff only, and a checkout never gets the chat's.
    let chat_context: cairn_core::capture::ChatContext =
        serde_json::from_value(serde_json::json!({
            "platform": "telegram", "kind": "dm", "chat_id_hash": chat,
        }))
        .unwrap();
    let found = search(
        &me,
        handoffs(WorkContext {
            chat: Some(chat_context),
            ..WorkContext::default()
        }),
    )
    .await;
    assert_eq!(found[0].id, "chat_handoff", "{found:?}");

    // Date and version filters apply to the fallback too.
    let before = Filter {
        recorded_to: Some(cairn_core::id::now_seconds() - 2 * 86_400),
        ..handoffs(checkout.clone())
    };
    assert_eq!(search(&me, before).await[0].id, "older_handoff");
    let version = Filter {
        version: Some("9.9.9".into()),
        ..handoffs(checkout.clone())
    };
    assert!(search(&me, version).await.is_empty());

    // A newer handoff with nothing in it is passed over for the last one with content.
    insert("empty_handoff", Some(&one), None, 0).await;
    sqlx::query("UPDATE memories SET fields = '{}'::jsonb WHERE memory_id = 'empty_handoff'")
        .execute(store.pool())
        .await
        .unwrap();
    let found = search(&me, handoffs(checkout.clone())).await;
    assert_eq!(found[0].id, "newest_handoff", "{found:?}");

    // Newer handoffs of other worktrees do not use up what is read for this one.
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary,
             evidence_hash, identity_hash, fields, repo, repo_branch, repo_worktree)
         SELECT 'elsewhere_' || n, $1, $2, 'personal', 'handoff', 'Handoff: main', 'Task: tidy.',
             'elsewhere_' || n, 'elsewhere_' || n, '{\"files\":[\"a.rs\"]}'::jsonb,
             'github.com/acme/one', 'main', 'wt-2'
           FROM generate_series(1, 55) n",
    )
    .bind(&me)
    .bind(&one)
    .execute(store.pool())
    .await
    .unwrap();
    let found = search(&me, handoffs(checkout.clone())).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].id, "newest_handoff");

    // A missing branch or worktree is not a wildcard, as at a 0.1.24 session start.
    for context in [
        WorkContext {
            branch: None,
            ..checkout.clone()
        },
        WorkContext {
            worktree: None,
            ..checkout.clone()
        },
        WorkContext {
            repository: None,
            ..checkout.clone()
        },
    ] {
        let found = search(&me, handoffs(context)).await;
        assert!(found.is_empty(), "{found:?}");
    }

    // A handoff voted wrong is skipped, as at a 0.1.24 session start.
    store
        .feedback(&me, "newest_handoff", cairn_store::memory::Vote::Wrong)
        .await
        .unwrap();
    let found = search(&me, handoffs(checkout.clone())).await;
    assert_eq!(found[0].id, "older_handoff", "{found:?}");
    db.finish().await;
}

/// A stopped job can write the handoff of an old session after a newer one, so the insertion time
/// no longer says which session was last.
#[tokio::test]
async fn a_handoff_written_late_does_not_pass_for_the_last_one() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let person = db.person("p").await;
    let capture = async |session: &str, event: &str, content: &str, file: Option<&str>| {
        let kind = if file.is_some() { "edit" } else { "assistant" };
        let mut context = serde_json::json!({
            "repository": "local:scratch", "branch": "feat", "worktree": "wt-1",
        });
        if let Some(file) = file {
            context["files"] = serde_json::json!([file]);
        }
        let input = serde_json::from_value(serde_json::json!({
            "event_id": format!("{session}-{event}"), "session_id": session, "kind": kind,
            "content": content, "context": context,
        }))
        .unwrap();
        store.capture(&person, input).await.unwrap();
    };
    let distill = async |session: &str| {
        let report = store.distill_session(&person, session).await.unwrap();
        assert!(report.handoff, "{session}: {report:?}");
    };
    // The newest handoff a session wrote.
    let handoff_of = async |session: &str| {
        sqlx::query_scalar::<_, String>(
            "SELECT memory_id FROM memory_sessions JOIN memories USING (memory_id)
              WHERE session_id = $1 ORDER BY memories.created_at DESC LIMIT 1",
        )
        .bind(session)
        .fetch_one(store.pool())
        .await
        .unwrap()
    };
    let filter = Filter {
        kind: Some(cairn_core::memory::Kind::Handoff),
        context: Some(WorkContext {
            repository: Some("local:scratch".into()),
            branch: Some("feat".into()),
            worktree: Some("wt-1".into()),
            ..WorkContext::default()
        }),
        ..Filter::default()
    };
    let last = async || {
        let found = store
            .search(&person, "where did we stop", None, 5, 4_000, &filter)
            .await
            .unwrap()
            .results;
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            found[0].why.as_deref(),
            Some("no match for the query: the last useful handoff")
        );
        found[0].id.clone()
    };

    // More old sessions than the search reads, all ended before the newer one.
    let old: Vec<String> = (0..55).map(|index| format!("old-{index:02}")).collect();
    for session in &old {
        let file = format!("src/{session}.rs");
        capture(session, "edit", "Edit", Some(&file)).await;
        store.end_session(&person, session).await.unwrap();
    }
    capture("newer", "edit", "Edit", Some("src/newer.rs")).await;
    store.end_session(&person, "newer").await.unwrap();
    distill("newer").await;
    for session in &old {
        distill(session).await;
    }
    let newer = handoff_of("newer").await;
    assert_eq!(last().await, newer);

    // A still newer session with nothing but a next step is passed over.
    capture("thin", "next", "Next: write the release note", None).await;
    store.end_session(&person, "thin").await.unwrap();
    distill("thin").await;
    assert_eq!(last().await, newer);

    // Without a known session a row counts by when it was written.
    let unknown = handoff_of("old-54").await;
    sqlx::query("DELETE FROM memory_sessions WHERE memory_id = $1")
        .bind(&unknown)
        .execute(store.pool())
        .await
        .unwrap();
    assert_eq!(last().await, unknown);

    // A resumed session does not bring its old handoff back above a later one: not while it is
    // open, and not after it ends, until it has written a new one.
    for session in ["a", "b"] {
        let file = format!("src/{session}.rs");
        capture(session, "edit", &format!("Edit {file}"), Some(&file)).await;
        store.end_session(&person, session).await.unwrap();
        distill(session).await;
    }
    let b = handoff_of("b").await;
    assert_eq!(last().await, b);
    capture("a", "again", "Edit src/again.rs", Some("src/again.rs")).await;
    assert_eq!(last().await, b, "resumed and open");
    store.end_session(&person, "a").await.unwrap();
    assert_eq!(last().await, b, "ended again, not yet distilled");
    distill("a").await;
    assert_eq!(last().await, handoff_of("a").await);
    db.finish().await;
}
