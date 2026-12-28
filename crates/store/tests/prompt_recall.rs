//! Prompt recall as people write: long task prompts, plain facts, changed facts, compaction and
//! Indonesian.

use cairn_core::capture::WorkContext;
use cairn_core::retrieve::brief::{BriefBudget, PROMPT_MAX_BYTES};
use cairn_core::retrieve::filter::Filter;
use cairn_store::Store;
use cairn_store::testing::{TestDb, save_input};
use serde_json::json;

/// A unit vector whose cosine to axis 0 is `weight`.
fn tilted(weight: f32) -> Vec<f32> {
    let mut v = vec![0.0; 384];
    v[0] = weight;
    v[1] = (1.0 - weight * weight).sqrt();
    v
}

async fn project(store: &Store, person: &str, name: &str) -> WorkContext {
    let (project, _) = store
        .init_project(person, &format!("local:{name}"), Some(name))
        .await
        .unwrap();
    WorkContext {
        project_id: Some(project.project_id),
        ..WorkContext::default()
    }
}

async fn save(
    store: &Store,
    person: &str,
    work: &WorkContext,
    kind: &str,
    title: &str,
    summary: &str,
) -> String {
    let fields = match kind {
        "decision" => json!({"context": "It came up in earlier work."}),
        "gotcha" => json!({"fix": "Follow the summary."}),
        _ => json!({}),
    };
    let scope = if work.project_id.is_some() {
        "project"
    } else {
        "personal"
    };
    store
        .save(
            person,
            save_input(json!({
                "kind": kind, "scope": scope, "title": title, "summary": summary,
                "reason": "It came up in earlier work here.", "fields": fields,
            })),
            work,
        )
        .await
        .unwrap()
        .id
}

/// Ordinary notes, so that a word's rarity means something.
async fn fill(store: &Store, person: &str, work: &WorkContext) {
    for (what, who) in [
        ("catalog", "Bima"),
        ("audit", "Sari"),
        ("menu", "Joko"),
        ("fleet", "Rina"),
        ("kiosk", "Tono"),
        ("stock", "Wati"),
        ("search", "Agus"),
        ("refund", "Lina"),
    ] {
        let summary =
            format!("{who} looks after the {what} screens and answers questions on them.");
        save(
            store,
            person,
            work,
            "fact",
            &format!("Who looks after {what}"),
            &summary,
        )
        .await;
    }
}

async fn recall(
    store: &Store,
    person: &str,
    session: &str,
    work: &WorkContext,
    prompt: &str,
) -> String {
    store
        .prompt_recall(person, session, work.clone(), prompt, None)
        .await
        .unwrap()
        .0
}

#[tokio::test]
async fn a_task_prompt_brings_a_whole_fact_and_an_off_topic_one_brings_nothing() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (store, me) = (&db.store, db.person("me").await);
    let work = project(store, &me, "task-prompt").await;
    fill(store, &me, &work).await;
    let summary = "The gateway refuses a file over 25 MB with status 413, and the client shows an empty page. Split larger files with the multipart endpoint, which has no limit of its own.";
    let id = save(store, &me, &work, "fact", "Gateway upload limit", summary).await;

    let prompt = "Let people attach a video to a support ticket. Use the upload code we already have, and tell them when the gateway will not take the file.";
    let text = recall(store, &me, "s1", &work, prompt).await;
    assert!(text.contains(&format!("(id {id})")), "{text}");
    assert!(text.contains(summary), "the lesson was cut: {text}");
    assert!(text.len() <= PROMPT_MAX_BYTES);
    // Once per session.
    assert_eq!(recall(store, &me, "s1", &work, prompt).await, "");
    for quiet in [
        "Write a birthday message for a friend who likes climbing.",
        "Make the function return an empty list when the folder doesn't exist.",
    ] {
        assert_eq!(recall(store, &me, "s2", &work, quiet).await, "", "{quiet}");
    }
    db.finish().await;
}

#[tokio::test]
async fn a_personal_fact_answers_its_owner_and_nobody_else() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let (ana, budi) = (db.person("ana").await, db.person("budi").await);
    let work = WorkContext::default();
    fill(store, &ana, &work).await;
    fill(store, &budi, &work).await;
    let summary = "Ana picks the children up from school every Friday and is home by 15:30.";
    save(store, &ana, &work, "fact", "Friday school pick-up", summary).await;
    let prompt = "Plan my Friday afternoon around the school pick-up, please.";
    assert!(
        recall(store, &ana, "a", &work, prompt)
            .await
            .contains(summary)
    );
    assert_eq!(recall(store, &budi, "b", &work, prompt).await, "");
    db.finish().await;
}

/// Sharing a word with the note used to be worse than sharing none.
#[tokio::test]
async fn one_shared_word_does_not_hide_a_note_with_the_same_meaning() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (store, me) = (&db.store, db.person("me").await);
    let work = project(store, &me, "dead-zone").await;
    fill(store, &me, &work).await;
    let summary = "Invoices over 20 MB fail because the proxy cuts the request body.";
    let id = save(store, &me, &work, "gotcha", "Large invoices fail", summary).await;
    let item = store
        .embed_items(std::slice::from_ref(&id))
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.alias_ord.is_none())
        .unwrap();
    store
        .upsert_embedding(&id, &item.source_hash, &tilted(0.5))
        .await
        .unwrap();
    let query = tilted(1.0);
    for (session, prompt) in [
        ("none", "Why does sending big bills break so often lately"),
        ("one", "Why does sending big invoices break so often lately"),
    ] {
        let (text, _) = store
            .prompt_recall_with_semantics(
                &me,
                session,
                work.clone(),
                prompt,
                Some(&query),
                &[],
                None,
                PROMPT_MAX_BYTES,
                async |titles| Some(vec![true; titles.len()]),
            )
            .await
            .unwrap();
        assert!(text.contains(&id), "{session}: {text}");
    }
    db.finish().await;
}

#[tokio::test]
async fn a_rule_listed_by_title_still_brings_its_whole_lesson_once() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (store, me) = (&db.store, db.person("me").await);
    let work = project(store, &me, "title-first").await;
    fill(store, &me, &work).await;
    let summary =
        "Every migration starts with SET lock_timeout = '3s', or the deploy waits behind a report.";
    let id = save(
        store,
        &me,
        &work,
        "rule",
        "Migrations set a lock timeout",
        summary,
    )
    .await;
    let brief = store
        .brief(&me, &work, Some("s"), BriefBudget::Extended)
        .await
        .unwrap();
    assert!(brief.memory_ids.contains(&id));
    let prompt = "Write the migrations for the new address columns and set them up for the deploy.";
    assert!(
        recall(store, &me, "s", &work, prompt)
            .await
            .contains(summary)
    );
    assert_eq!(recall(store, &me, "s", &work, prompt).await, "");

    // The brief already said all of this one. A save refuses such a summary, but old rows have it.
    let title = "Review the staging manifests before a rollout";
    let id = save(store, &me, &work, "rule", title, "Read both of them first.").await;
    sqlx::query("UPDATE memories SET summary = title || '.' WHERE memory_id = $1")
        .bind(&id)
        .execute(store.pool())
        .await
        .unwrap();
    let brief = store
        .brief(&me, &work, Some("s2"), BriefBudget::Extended)
        .await
        .unwrap();
    assert!(brief.memory_ids.contains(&id));
    let text = recall(store, &me, "s2", &work, title).await;
    assert!(!text.contains(&id), "{text}");
    db.finish().await;
}

#[tokio::test]
async fn a_card_returns_after_compaction_and_frees_its_slot() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (store, me) = (&db.store, db.person("me").await);
    let work = project(store, &me, "compaction").await;
    fill(store, &me, &work).await;
    save(
        store,
        &me,
        &work,
        "fact",
        "Report server port",
        "The report server answers on port 9191.",
    )
    .await;
    let prompt = "Which port does the report server answer on?";
    assert!(
        recall(store, &me, "s", &work, prompt)
            .await
            .contains("9191")
    );
    assert_eq!(recall(store, &me, "s", &work, prompt).await, "");
    // Eight cards spend the session.
    sqlx::query(
        "INSERT INTO session_shown (person_id, session_id, memory_id, source)
         SELECT $1, 's', memory_id, 'topic' FROM memories WHERE title LIKE 'Who looks after%'",
    )
    .bind(&me)
    .execute(store.pool())
    .await
    .unwrap();
    assert!(store.push_budget_spent(&me, "s").await.unwrap());
    store
        .brief_for(&me, &work, Some("s"), BriefBudget::Extended, true)
        .await
        .unwrap();
    assert!(!store.push_budget_spent(&me, "s").await.unwrap());
    assert!(
        recall(store, &me, "s", &work, prompt)
            .await
            .contains("9191")
    );
    assert_eq!(recall(store, &me, "s", &work, prompt).await, "");
    db.finish().await;
}

#[tokio::test]
async fn search_shows_the_current_version_of_a_replaced_note() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (store, me) = (&db.store, db.person("me").await);
    let work = project(store, &me, "replaced").await;
    fill(store, &me, &work).await;
    let old = save(
        store,
        &me,
        &work,
        "fact",
        "Report server is on port 8081",
        "The report server is reports.internal, port 8081.",
    )
    .await;
    let new = store
        .save(
            &me,
            save_input(json!({
                "kind": "fact", "scope": "project", "title": "Nightly numbers machine moved",
                "summary": "Infra moved the machine that makes the nightly numbers: it answers on 9191 now.",
                "reason": "Infra told us this morning.", "supersedes": old,
            })),
            &work,
        )
        .await
        .unwrap()
        .id;
    let search = async |filter: Filter| {
        store
            .search(&me, "report server port", None, 5, 1200, &filter)
            .await
            .unwrap()
            .results
    };
    let here = Filter {
        context: Some(work.clone()),
        ..Filter::default()
    };
    let cards = search(here.clone()).await;
    assert_eq!(cards.iter().filter(|card| card.id == new).count(), 1);
    assert!(cards.iter().all(|card| card.id != old), "{cards:?}");
    // A search by recorded time still finds the old one.
    let history = search(Filter {
        recorded_from: Some(0),
        ..here
    })
    .await;
    assert!(history.iter().any(|card| card.id == old), "{history:?}");
    db.finish().await;
}

#[tokio::test]
async fn an_indonesian_prompt_finds_other_forms_of_its_words() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (store, me) = (&db.store, db.person("me").await);
    let work = project(store, &me, "bahasa").await;
    fill(store, &me, &work).await;
    let summary = "Penyimpanan laporan dibatasi 30 hari, jadi laporan lama harus diunduh dulu.";
    save(
        store,
        &me,
        &work,
        "fact",
        "Batas penyimpanan laporan",
        summary,
    )
    .await;
    save(
        store,
        &me,
        &work,
        "fact",
        "Jadwal rapat mingguan",
        "Rapat tim diadakan untuk semua orang setiap Senin dan tidak lebih dari satu jam.",
    )
    .await;
    // `menyimpan` and `penyimpanan` share only their stem.
    let prompt = "Tolong buat tombol untuk menyimpan pelaporan yang sudah dibuat";
    let text = recall(store, &me, "s", &work, prompt).await;
    assert!(text.contains(summary) && !text.contains("Rapat"), "{text}");
    // Only function words in common.
    let quiet = "Tolong jelaskan untuk semua orang apa yang tidak bisa dimakan kucing";
    assert_eq!(recall(store, &me, "s2", &work, quiet).await, "");
    db.finish().await;
}

/// Saves two notes that share the same words with `AMBER`, so both fit equally well.
async fn twins(store: &Store, person: &str, work: &WorkContext) -> [String; 2] {
    let summary = "Restart the amber relay before the cobalt queue, then watch the gauge.";
    [
        save(store, person, work, "fact", "Amber relay order", summary).await,
        save(store, person, work, "fact", "Amber relay sequence", summary).await,
    ]
}

const AMBER: &str = "Restart the amber relay and the cobalt queue after the release.";

async fn uses(store: &Store, person: &str, id: &str, pushed: i32, used: i32) {
    sqlx::query(
        "INSERT INTO push_usage (person_id, memory_id, pushed, used) VALUES ($1, $2, $3, $4)
         ON CONFLICT (person_id, memory_id) DO UPDATE SET pushed = $3, used = $4",
    )
    .bind(person)
    .bind(id)
    .bind(pushed)
    .bind(used)
    .execute(store.pool())
    .await
    .unwrap();
}

#[tokio::test]
async fn a_message_brings_one_note_and_of_two_equals_the_used_one() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (store, me) = (&db.store, db.person("me").await);
    let work = project(store, &me, "one-card").await;
    fill(store, &me, &work).await;
    let [first, second] = twins(store, &me, &work).await;

    let text = recall(store, &me, "plain", &work, AMBER).await;
    assert_eq!(text.matches("(id ").count(), 1, "{text}");
    // Never used is not hidden: the other one follows in the same session.
    let next = recall(store, &me, "plain", &work, AMBER).await;
    assert_eq!(next.matches("(id ").count(), 1, "{next}");
    assert_ne!(text, next);

    // Being shown counts nothing, use decides, whichever of the two it is.
    for (session, used, other) in [("a", &first, &second), ("b", &second, &first)] {
        uses(store, &me, used, 1, 3).await;
        uses(store, &me, other, 50, 0).await;
        let text = recall(store, &me, session, &work, AMBER).await;
        assert!(text.contains(&format!("(id {used})")), "{session}: {text}");
    }
    db.finish().await;
}

#[tokio::test]
async fn a_skill_hint_takes_the_place_only_when_no_note_fits() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (store, me) = (&db.store, db.person("me").await);
    let work = project(store, &me, "skill-place").await;
    fill(store, &me, &work).await;
    let [first, second] = twins(store, &me, &work).await;
    store
        .save_skill(
            &me,
            cairn_store::skill::SkillDraft {
                name: "restart-the-relay".into(),
                title: "Restart the amber relay".into(),
                description: "Restart the amber relay and the cobalt queue after a release.".into(),
                body: "1. Stop the queue. 2. Restart the relay.".into(),
                change_note: "First version".into(),
            },
            true,
        )
        .await
        .unwrap();

    let text = recall(store, &me, "with-note", &work, AMBER).await;
    assert!(!text.contains("Skill:"), "{text}");
    assert!(
        text.contains(&format!("(id {first})")) || text.contains(&format!("(id {second})")),
        "{text}"
    );
    store.forget(&me, &first).await.unwrap();
    store.forget(&me, &second).await.unwrap();
    let text = recall(store, &me, "without-note", &work, AMBER).await;
    assert!(text.contains("Skill: Restart the amber relay"), "{text}");
    assert_eq!(text.matches("\n- ").count(), 1, "{text}");
    db.finish().await;
}

/// Half of the prompt's words and a near vector make a candidate, not a note that fits very well.
#[tokio::test]
async fn a_middling_match_is_not_shown() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (store, me) = (&db.store, db.person("me").await);
    let work = project(store, &me, "middling").await;
    let id = save(
        store,
        &me,
        &work,
        "fact",
        "Lantern schedule",
        "The lantern is wound every second Monday by the night shift.",
    )
    .await;
    let hash = store.embed_items(std::slice::from_ref(&id)).await.unwrap()[0]
        .source_hash
        .clone();
    let ask = async |session: &str, cosine: f32| {
        // A stored vector is kept until it is cleared.
        sqlx::query("UPDATE memories SET embedding = NULL")
            .execute(store.pool())
            .await
            .unwrap();
        store
            .upsert_embedding(&id, &hash, &tilted(cosine))
            .await
            .unwrap();
        store
            .prompt_recall(
                &me,
                session,
                work.clone(),
                "harbor lantern",
                Some(&tilted(1.0)),
            )
            .await
            .unwrap()
            .0
    };
    // Relevance (0.5 + (0.85 - 0.25) / 0.75) / 2 = 0.65: found by search, too weak for a card.
    assert_eq!(ask("middling", 0.85).await, "");
    // (0.5 + (0.97 - 0.25) / 0.75) / 2 = 0.73: shown.
    assert!(ask("close", 0.97).await.contains(&id));
    db.finish().await;
}

async fn embed_at(store: &Store, id: &str, cosine: f32) {
    let ids = [id.to_owned()];
    let hash = store.embed_items(&ids).await.unwrap()[0]
        .source_hash
        .clone();
    store
        .upsert_embedding(id, &hash, &tilted(cosine))
        .await
        .unwrap();
}

/// Notes that are only candidates rank above the one that fits very well. They must not push it
/// out, and alone they must not stand in the way of a confirmed paraphrase.
#[tokio::test]
async fn a_looser_note_never_beats_one_that_fits() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let (store, me) = (&db.store, db.person("me").await);
    let work = project(store, &me, "third").await;
    fill(store, &me, &work).await;
    let note = async |title: &str, summary: &str, cosine: f32| {
        let id = save(store, &me, &work, "fact", title, summary).await;
        embed_at(store, &id, cosine).await;
        id
    };
    // One of the two words and a near vector: relevance 0.65, a candidate only.
    note(
        "Lantern schedule",
        "The night shift winds it every second Monday.",
        0.85,
    )
    .await;
    note(
        "Lantern supplier",
        "Spare glass comes from the shop by the station.",
        0.85,
    )
    .await;
    // Both words: it fits very well, though its score of 0.60 is the lowest.
    let fit = note(
        "Harbor lantern cover",
        "The harbor lantern is covered in rain.",
        0.40,
    )
    .await;
    let text = store
        .prompt_recall(
            &me,
            "third",
            work.clone(),
            "harbor lantern",
            Some(&tilted(1.0)),
        )
        .await
        .unwrap()
        .0;
    assert!(text.contains(&format!("(id {fit})")), "{text}");
    db.finish().await;

    let Some(db) = TestDb::new().await else {
        return;
    };
    let (store, me) = (&db.store, db.person("me").await);
    let work = project(store, &me, "paraphrase").await;
    fill(store, &me, &work).await;
    let loose = save(
        store,
        &me,
        &work,
        "fact",
        "Lantern schedule",
        "The night shift winds it every second Monday.",
    )
    .await;
    embed_at(store, &loose, 0.85).await;
    let meant = save(
        store,
        &me,
        &work,
        "fact",
        "Quay light upkeep",
        "Clean the glass before the evening watch.",
    )
    .await;
    embed_at(store, &meant, 0.80).await;
    let text = store
        .prompt_recall_with_semantics(
            &me,
            "paraphrase",
            work.clone(),
            "harbor lantern",
            Some(&tilted(1.0)),
            &[],
            None,
            PROMPT_MAX_BYTES,
            async |titles| {
                Some(
                    titles
                        .iter()
                        .map(|(title, _)| *title == "Quay light upkeep")
                        .collect(),
                )
            },
        )
        .await
        .unwrap()
        .0;
    assert!(text.contains(&format!("(id {meant})")), "{text}");
    db.finish().await;
}
