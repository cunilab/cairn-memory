//! Background work: distill sessions into notes and a handoff, embed memories, link them by shared
//! entities, consolidate near-duplicates, and sweep idle sessions and expired rows. One tick drains what is due.

use crate::AppState;
use cairn_core::process::embed::{EMBED_BATCH, model_label};
use cairn_core::process::jobs::{
    JOB_POLL_SECONDS, JobEnd, JobKind, embed_job_end, is_empty_session, parse_distill_key,
};
use cairn_store::jobs::Job;
use cairn_store::repair::Fault;
use cairn_store::v2::V2;
use cairn_store::{Store, StoreError};
use fastembed::{
    AutoDevicePolicy, InitOptionsUserDefined, Pooling, TextEmbedding, TokenizerFiles,
    UserDefinedEmbeddingModel,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Mutex as AsyncMutex;

/// How often idle sessions and expired rows are swept.
const SWEEP_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// Memories queued per round at start, for rows saved while no model was loaded. Rounds repeat
/// until none is left.
const RECONCILE_BATCH: i64 = 512;

#[derive(Clone)]
pub struct LocalEmbeddings(Arc<AsyncMutex<Mutex<TextEmbedding>>>);

impl LocalEmbeddings {
    /// Verifies every local artifact against the manifest before loading; no network loader.
    pub fn load(directory: &Path) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../assets/minilm/minilm.json"))?;
        let mut files = HashMap::new();
        for (name, hash) in manifest["files"]
            .as_object()
            .ok_or("invalid model manifest")?
        {
            let bytes = std::fs::read(directory.join(name))?;
            if Some(cairn_core::id::hex(&Sha256::digest(&bytes)).as_str()) != hash.as_str() {
                return Err("model artifact checksum mismatch".into());
            }
            files.insert(name.as_str(), bytes);
        }
        let mut take = |name| files.remove(name).ok_or("missing model artifact");
        let model = UserDefinedEmbeddingModel::new(
            take("model.onnx")?,
            TokenizerFiles {
                tokenizer_file: take("tokenizer.json")?,
                config_file: take("config.json")?,
                special_tokens_map_file: take("special_tokens_map.json")?,
                tokenizer_config_file: take("tokenizer_config.json")?,
            },
        )
        .with_pooling(Pooling::Mean);
        let model = TextEmbedding::try_new_from_user_defined(
            model,
            InitOptionsUserDefined::new()
                .with_max_length(256)
                .with_intra_threads(1)
                .with_auto_device(AutoDevicePolicy::PreferCPU),
        )?;
        Ok(Self(Arc::new(AsyncMutex::new(Mutex::new(model)))))
    }

    /// One query vector. Waits for the model lock (an embedding job holds it for one batch), so a
    /// search never silently drops its semantic channel; `None` only on a poisoned lock or an
    /// inference error.
    pub async fn query(&self, query: &str) -> Option<Vec<f32>> {
        self.queries(&[query]).await?.pop()
    }

    /// One query vector per text, from one model call and one lock wait.
    pub async fn queries(&self, queries: &[&str]) -> Option<Vec<Vec<f32>>> {
        let queries: Vec<String> = queries
            .iter()
            .map(|query| query.chars().take(8192).collect())
            .collect();
        let count = queries.len();
        // Wait before spawning so a cancelled request leaves no blocking work behind.
        let model = self.0.clone().lock_owned().await;
        match tokio::task::spawn_blocking(move || {
            let mut model = model.lock().ok()?;
            model.embed(queries, Some(count)).ok()
        })
        .await
        {
            Ok(Some(vectors)) if vectors.len() == count => Some(vectors),
            _ => {
                eprintln!("semantic query unavailable; using lexical/entity/link recall");
                None
            }
        }
    }

    /// One query vector if the model is free within `wait`; `None` when it stays busy, so a save
    /// proceeds without merge or related hints. The wait is measured from the call, including time
    /// queued for a blocking thread; inference that already started may finish in the background.
    pub async fn query_within(&self, query: &str, wait: Duration) -> Option<Vec<f32>> {
        tokio::time::timeout(wait, self.query(query))
            .await
            .ok()
            .flatten()
    }

    async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>, String> {
        let model = self.0.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let mut model = model
                .lock()
                .map_err(|_| "embedding model lock poisoned".to_owned())?;
            let vectors = model
                .embed(texts.clone(), Some(EMBED_BATCH))
                .map_err(|_| "embedding inference failed".to_owned())?;
            if vectors.len() != texts.len() {
                return Err("embedding batch length mismatch".to_owned());
            }
            Ok(vectors)
        })
        .await
        .map_err(|_| "embedding worker failed".to_owned())?
    }
}

/// Starts the job loop and the sweep, after queueing memories that still lack a vector. The first
/// start of a new server version retries every quarantined job once: the upgrade may fix it.
pub fn spawn(state: &AppState) {
    // With 0.2.0 the memories of 0.1 are history and stay as they are, so nothing prepares them any more.
    if state.v2.is_none() {
        prepare(state);
    }
    let jobs = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(JOB_POLL_SECONDS));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            tick(&jobs).await;
        }
    });
    let sweeper = state.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(SWEEP_INTERVAL);
        interval.tick().await; // a fresh start has nothing idle to close
        loop {
            interval.tick().await;
            if let Err(error) = sweeper.store.sweep().await {
                eprintln!("sweep failed: {error}");
            }
            if sweeper.v2.is_some() {
                continue;
            }
            match sweeper.store.fixes_due().await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    eprintln!("fix schedule check failed: {error}");
                    continue;
                }
            }
            let phrases = match sweeper.store.fixes_alias_queries().await {
                Ok(phrases) => phrases,
                Err(error) => {
                    eprintln!("fix query poll failed: {error}");
                    continue;
                }
            };
            let mut vectors = Vec::new();
            let mut failed = false;
            if let Some(model) = &sweeper.embeddings {
                for phrase in phrases {
                    let Some(vector) = model.query(&phrase).await else {
                        eprintln!("fix query embedding failed");
                        failed = true;
                        break;
                    };
                    vectors.push((phrase, vector));
                }
            }
            if failed {
                continue;
            }
            if let Err(error) = sweeper
                .store
                .fixes_nightly_with_queries(sweeper.embeddings.is_some(), crate::VERSION, &vectors)
                .await
            {
                eprintln!("fix detector pass failed: {error}");
            }
        }
    });
}

/// What a start of 0.1 catches up on in its memories.
fn prepare(state: &AppState) {
    let upgrade = state.clone();
    tokio::spawn(async move {
        match upgrade
            .store
            .retry_quarantined_after_upgrade(crate::VERSION)
            .await
        {
            Ok(0) => {}
            Ok(n) => println!(
                "retrying {n} quarantined job(s) after the upgrade to {}",
                crate::VERSION
            ),
            Err(error) => eprintln!("quarantine retry after upgrade failed: {error}"),
        }
    });
    let backfill = state.clone();
    tokio::spawn(async move {
        // One short batch at a time, so a large database never holds startup or hooks.
        loop {
            match backfill
                .store
                .backfill_evidence_entities(cairn_store::backfill::EVIDENCE_BATCH)
                .await
            {
                Ok(0) => break,
                Ok(_) => tokio::time::sleep(Duration::from_millis(200)).await,
                Err(error) => {
                    eprintln!(
                        "evidence entity backfill failed; it resumes on the next start: {error}"
                    );
                    break;
                }
            }
        }
    });
    let recheck = state.clone();
    tokio::spawn(async move {
        // Once per database: the store keeps a `done` marker, so a restart does nothing.
        match recheck.store.recheck_hidden_agent_notes().await {
            Ok(None) => {}
            Ok(Some((checked, promoted, ambiguous))) => println!(
                "re-checked hidden agent notes v2: checked {checked}, promoted {promoted}, kept {}, unknown origin {ambiguous}",
                checked - promoted
            ),
            Err(error) => eprintln!(
                "hidden agent note re-check failed; it retries on the next start: {error}"
            ),
        }
    });
    let recheck = state.clone();
    tokio::spawn(async move {
        match recheck.store.recheck_script_coaching_candidates().await {
            Ok(None) => {}
            Ok(Some((checked, promoted, ambiguous))) => println!(
                "re-checked script coaching candidates: checked {checked}, promoted {promoted}, kept {}, unknown origin {ambiguous}",
                checked - promoted
            ),
            Err(error) => {
                eprintln!("script coaching re-check failed; it retries on the next start: {error}")
            }
        }
    });
    let reconcile = state.clone();
    tokio::spawn(async move {
        if reconcile.embeddings.is_none() {
            return;
        }
        if let Err(error) = reconcile
            .store
            .enqueue_missing_embeddings(RECONCILE_BATCH)
            .await
        {
            eprintln!("embedding reconcile failed: {error}");
        }
    });
}

/// The jobs of 0.2.0: vectors as soon as a memory needs one, and the rest each hour.
pub fn spawn_v2(state: &AppState) {
    let Some(v2) = state.v2.clone() else { return };
    let (hourly, store) = (v2.clone(), state.store.clone());
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60 * 60));
        loop {
            interval.tick().await;
            let job = || {
                let (hourly, store) = (hourly.clone(), store.clone());
                async move {
                    hourly.round().await?;
                    store.repair_projects().await
                }
            };
            hourly_jobs(&store, job, Duration::from_secs(60)).await;
        }
    });
    let Some(model) = state.embeddings.clone() else {
        return;
    };
    let store = state.store.clone();
    tokio::spawn(async move {
        const LONGEST: Duration = Duration::from_secs(5 * 60);
        let first = Duration::from_secs(JOB_POLL_SECONDS);
        let mut pause = first;
        let mut late = 0;
        loop {
            match vectors(&v2, &model).await {
                Ok((0, _)) => {
                    pause = first;
                    if late > 0 {
                        let of = if late == 1 { "memory" } else { "memories" };
                        let did = format!("{late} {of} had no vector of this search model. Made");
                        if let Err(error) = store
                            .note_repair(Fault::Vectors, "server", &did, true)
                            .await
                        {
                            eprintln!("the page Fixes doesn't show it: {error}");
                        }
                    }
                    late = 0;
                }
                Ok((_, more)) => {
                    late += more;
                    continue;
                }
                Err(error) => {
                    eprintln!("vectors wait for {} s: {error}", pause.as_secs());
                    pause = (pause * 2).min(LONGEST);
                }
            }
            tokio::time::sleep(pause).await;
        }
    });
}

/// A job that stops is tried again, up to 5 times, each pause twice as long. Each step of it is one transaction,
/// so nothing is half done.
pub async fn hourly_jobs<F: Future<Output = cairn_store::Result<()>> + Send>(
    store: &Store,
    job: impl Fn() -> F,
    mut pause: Duration,
) {
    let mut tries = 0;
    let (did, worked) = loop {
        let Err(error) = job().await else {
            if tries == 0 {
                return;
            }
            break (
                "The hourly jobs stopped. Run again, and they ended".to_owned(),
                true,
            );
        };
        eprintln!("the hourly jobs stopped: {error}");
        tries += 1;
        if tries > 5 {
            break (format!("The hourly jobs stopped 6 times: {error}"), false);
        }
        tokio::time::sleep(pause).await;
        pause *= 2;
    };
    if let Err(error) = store.note_repair(Fault::Job, "server", &did, worked).await {
        eprintln!("the page Fixes doesn't show it: {error}");
    }
}

/// Gives a few memories their vector. How many it was, so 0 when none is left, and how many of them should have
/// had one long ago.
pub async fn vectors(v2: &V2, model: &LocalEmbeddings) -> Result<(usize, usize), String> {
    let label = model_label();
    let unread = v2
        .without_vector(&label, EMBED_BATCH)
        .await
        .map_err(|error| error.to_string())?;
    if unread.is_empty() {
        return Ok((0, 0));
    }
    let texts = unread.iter().map(|one| one.text.clone()).collect();
    for (one, vector) in unread.iter().zip(model.embed(texts).await?) {
        v2.keep_vector(one, &label, &vector)
            .await
            .map_err(|error| error.to_string())?;
    }
    let late = unread.iter().filter(|one| one.late).count();
    Ok((unread.len(), late))
}

/// Runs every due job once: distill, then embed, then link, then consolidate.
pub async fn tick(state: &AppState) {
    distill(state).await;
    if state.v2.is_some() {
        return;
    }
    embed(state).await;
    link(state).await;
    consolidate(state).await;
}

async fn claim(state: &AppState, kind: JobKind) -> Vec<Job> {
    state
        .store
        .claim_jobs(kind, EMBED_BATCH as i64)
        .await
        .unwrap_or_else(|error| {
            eprintln!("{} poll failed: {error}", kind.as_str());
            Vec::new()
        })
}

/// A failed job's error goes into the owner's timeline, so SQL detail stays in the server log.
fn job_error(error: &StoreError) -> String {
    match error {
        StoreError::Database(_) => {
            eprintln!("job failed: {error}");
            "database error".into()
        }
        other => other.to_string(),
    }
}

async fn settle(state: &AppState, job: &Job, end: JobEnd) {
    let claim_id = job.claim_id.as_deref().unwrap_or_default();
    if let Err(error) = state.store.settle_job(&job.job_id, claim_id, end).await {
        eprintln!("settle failed: {error}");
    }
}

async fn distill(state: &AppState) {
    for job in claim(state, JobKind::Distill).await {
        let end = match parse_distill_key(&job.key) {
            None => JobEnd::Quarantine("invalid distill key".into()),
            // 0.2.0 writes no notes by itself. It only keeps the open work up to date.
            Some((person, session)) if let Some(v2) = &state.v2 => {
                match work(state, v2, &person, &session).await {
                    Ok(()) => JobEnd::Succeeded,
                    Err(error) => JobEnd::Retry(job_error(&error)),
                }
            }
            Some((person, session)) => match state.store.distill_session(&person, &session).await {
                Ok(_) => JobEnd::Succeeded,
                Err(error) if is_empty_session(&error.to_string()) => JobEnd::Succeeded,
                Err(error) => JobEnd::Retry(job_error(&error)),
            },
        };
        settle(state, &job, end).await;
    }
}

async fn work(state: &AppState, v2: &V2, person: &str, session: &str) -> Result<(), StoreError> {
    let events = state.store.take_session(person, session).await?;
    v2.work_from(person, session, &events).await
}

async fn embed(state: &AppState) {
    let jobs = claim(state, JobKind::Embed).await;
    if jobs.is_empty() {
        return;
    }
    let Some(model) = &state.embeddings else {
        // Nothing to embed with; the startup reconcile queues these again once a model loads.
        for job in &jobs {
            settle(state, job, JobEnd::Succeeded).await;
        }
        return;
    };
    let ids: Vec<String> = jobs.iter().map(|j| j.key.clone()).collect();
    let items = match state.store.embed_items(&ids).await {
        Ok(items) => items,
        Err(error) => {
            for job in &jobs {
                settle(state, job, JobEnd::Retry(job_error(&error))).await;
            }
            return;
        }
    };
    let texts: Vec<String> = items.iter().map(|i| i.text.clone()).collect();
    let vectors = if texts.is_empty() {
        Ok(Vec::new())
    } else {
        model.embed(texts).await
    };
    let mut results: HashMap<&str, JobEnd> = HashMap::new();
    match &vectors {
        Ok(vectors) => {
            for (item, vector) in items.iter().zip(vectors) {
                let end = match state
                    .store
                    .upsert_embedding(&item.memory_id, &item.source_hash, vector)
                    .await
                {
                    Ok(_) => JobEnd::Succeeded,
                    Err(error) => embed_job_end(&error.to_string()),
                };
                results.insert(&item.memory_id, end);
            }
        }
        Err(error) => {
            for item in &items {
                results.insert(&item.memory_id, embed_job_end(error));
            }
        }
    }
    for job in &jobs {
        // A memory with no item was forgotten or expired: nothing left to embed.
        let end = results
            .remove(job.key.as_str())
            .unwrap_or(JobEnd::Succeeded);
        settle(state, job, end).await;
    }
}

async fn link(state: &AppState) {
    for job in claim(state, JobKind::Link).await {
        let end = match state.store.link_memory(&job.key).await {
            Ok(_) => JobEnd::Succeeded,
            Err(error) => JobEnd::Retry(job_error(&error)),
        };
        settle(state, &job, end).await;
    }
}

async fn consolidate(state: &AppState) {
    for job in claim(state, JobKind::Consolidate).await {
        let end = match state.store.consolidate_memory(&job.key).await {
            Ok(_) => JobEnd::Succeeded,
            Err(error) => JobEnd::Retry(job_error(&error)),
        };
        settle(state, &job, end).await;
    }
}

#[cfg(test)]
mod tests;
