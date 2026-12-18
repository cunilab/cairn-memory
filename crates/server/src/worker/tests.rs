use super::*;

#[test]
fn a_database_error_never_reaches_the_timeline() {
    let secret = StoreError::Database(sqlx::Error::Protocol(
        "insert into memories (secret_column)".into(),
    ));
    assert_eq!(job_error(&secret), "database error");
    assert_eq!(
        job_error(&StoreError::NotFound("memory".into())),
        StoreError::NotFound("memory".into()).to_string()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_model_returns_none_quickly() {
    let Some(dir) = std::env::var_os("CAIRN_TEST_EMBEDDING_MODEL_DIR") else {
        return;
    };
    let embeddings = LocalEmbeddings::load(Path::new(&dir)).expect("load embedding model");
    let guard = embeddings.0.lock().await;
    let started = std::time::Instant::now();
    let missed = embeddings
        .query_within("x", Duration::from_millis(50))
        .await;
    assert!(missed.is_none());
    assert!(started.elapsed() < Duration::from_secs(1));
    drop(guard);
    // The wait now covers inference too; a free model gets room even on a loaded machine.
    let hit = embeddings.query_within("x", Duration::from_secs(5)).await;
    assert!(hit.is_some());
}

#[test]
fn cancelled_queries_do_not_occupy_blocking_workers() {
    let Some(dir) = std::env::var_os("CAIRN_TEST_EMBEDDING_MODEL_DIR") else {
        return;
    };
    let embeddings = LocalEmbeddings::load(Path::new(&dir)).expect("load embedding model");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    let guard = runtime.block_on(embeddings.0.lock());
    let worker = runtime.block_on(async {
        assert!(
            tokio::time::timeout(Duration::from_millis(50), embeddings.query("test"))
                .await
                .is_err()
        );
        tokio::time::timeout(Duration::from_secs(1), tokio::task::spawn_blocking(|| ())).await
    });
    drop(guard);
    assert!(
        matches!(worker, Ok(Ok(()))),
        "cancelled recall kept its worker"
    );
}
