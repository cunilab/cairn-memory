//! `memory_save` with `items`: up to three notes, partial success, batch rejected otherwise.

mod common;
use common::App;
use serde_json::{Value, json};

fn note(kind: &str, title: &str, summary: &str) -> Value {
    json!({
        "kind": kind,
        "title": title,
        "summary": summary,
        "reason": "The test keeps this note so the batch can be checked."
    })
}

fn full_note() -> Value {
    json!({
        "kind": "fact",
        "title": "Full save input note",
        "summary": "A full item may set fields, evidence and scope.",
        "reason": "The server validates each item as a SaveInput.",
        "fields": {"source": "the release notes"},
        "evidence": ["apps/docs/content/users/index.mdx"],
        "scope": "personal"
    })
}

fn compact_note() -> Value {
    json!({
        "kind": "fact",
        "title": "Compact schema note",
        "summary": "A compact item carries only the typed note fields.",
        "reason": "The published schema repeats names and types."
    })
}

fn statuses(body: &Value) -> Vec<&str> {
    body["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["status"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn remember_accepts_lunas_empty_consequences_and_deduplicates_with_absent_fields() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("luna-shape").await;
    let device = app.device(&admin, "writer").await;
    let repo = "example.test/e2e/codex-021-021-normal";
    let project = app.project(&device, repo).await;
    // Captured synthetic Luna save from batch 4, with the fixture project's ID.
    let mut body = json!({
        "kind": "decision",
        "scope": "project",
        "title": "Beacon register for codex-021-021-normal",
        "summary": "Verify all color markers before counting the miniature harbor beacons.",
        "reason": "Synthetic batch four mixed-version fixture.",
        "fields": {
            "context": "Synthetic batch four mixed-version fixture.",
            "alternatives": [],
            "consequences": []
        },
        "context": {"branch": "main", "project_id": project, "repository": repo, "worktree": "wt-e1ce8bba6a3fb1ef"},
        "session_id": "01a28c09-2387-7273-9892-9713923fc5b0"
    });
    let saved = app.post("remember", body.clone(), &device).await;
    assert_eq!(saved["deduplicated"], false);
    body["fields"] = json!({"context": "Synthetic batch four mixed-version fixture."});
    let repeat = app.post("remember", body.clone(), &device).await;
    assert_eq!(repeat["id"], saved["id"]);
    assert_eq!(repeat["deduplicated"], true);
    let stored = app
        .post(
            "get",
            json!({"ids": [saved["id"]], "detail": true}),
            &device,
        )
        .await;
    assert_eq!(stored["memories"][0]["fields"], body["fields"]);
    app.finish().await;
}

#[tokio::test]
async fn remember_normalizes_optional_fields_before_validation_and_identity() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("save-shape").await;
    let device = app.device(&admin, "writer").await;
    let project = app.project(&device, "example.test/e2e/save-shape").await;
    let context = json!({"project_id": project});
    for (kind, raw, canonical) in [
        (
            "decision",
            json!({"context": ["first", "second"], "consequences": ["third", "fourth"], "alternatives": " \t"}),
            json!({"context": "first; second", "consequences": "third; fourth"}),
        ),
        (
            "rule",
            json!({"exceptions": ["first", "second"]}),
            json!({"exceptions": "first; second"}),
        ),
        (
            "gotcha",
            json!({"symptom": ["first", "second"], "cause": ["third"], "fix": ["fourth", "fifth"]}),
            json!({"symptom": "first; second", "cause": "third", "fix": "fourth; fifth"}),
        ),
        (
            "procedure",
            json!({"steps": "", "when": ["first", "second"]}),
            json!({"when": "first; second"}),
        ),
        (
            "fact",
            json!({"source": ["first", "second"]}),
            json!({"source": "first; second"}),
        ),
    ] {
        let mut item = note(
            kind,
            &format!("Fixture for {kind} fields"),
            "This example covers the text fields of an explicit save.",
        );
        item["scope"] = json!("project");
        item["fields"] = raw;
        let batch = app
            .post(
                "remember",
                json!({"items": [item], "context": context}),
                &device,
            )
            .await;
        assert_eq!(statuses(&batch), ["saved"], "{batch}");
        let stored = app
            .post(
                "get",
                json!({"ids": [batch["results"][0]["id"]], "detail": true}),
                &device,
            )
            .await;
        assert_eq!(stored["memories"][0]["fields"], canonical);
        item["fields"] = canonical;
        let repeat = app
            .post(
                "remember",
                json!({"items": [item], "context": context}),
                &device,
            )
            .await;
        assert_eq!(statuses(&repeat), ["duplicate"], "{repeat}");
        assert_eq!(repeat["results"][0]["id"], batch["results"][0]["id"]);
    }

    let mut invalid = note(
        "decision",
        "Invalid shape fixture",
        "This example exercises the boundary of field tolerance.",
    );
    invalid["context"] = context;
    for (fields, message) in [
        (
            json!({"consequences": ["text", 1]}),
            "consequences must be text",
        ),
        (
            json!({"consequences": ["text", ["nested"]]}),
            "consequences must be text",
        ),
        (json!({"consequences": null}), "consequences must be text"),
        (
            json!({"alternatives": "text"}),
            "alternatives must be a list of texts",
        ),
        (
            json!({"unknown": []}),
            "\"unknown\" is not a decision field",
        ),
        (
            json!({"consequences": ["x".repeat(499), "x".repeat(500)]}),
            "fields.consequences is 1001 characters, limit 1000: cut 1",
        ),
        (
            json!({"context": ["🪨".repeat(600)], "consequences": ["🪨".repeat(600)]}),
            "fields must be at most 4096 bytes",
        ),
    ] {
        invalid["fields"] = fields;
        let (status, body) = app
            .send("POST", "remember", invalid.clone(), Some(&device))
            .await;
        assert_eq!(status, 400, "{body}");
        assert!(body["error"].as_str().unwrap().contains(message), "{body}");
    }
    app.finish().await;
}

#[tokio::test]
async fn batch_get_includes_detail_and_counts_each_accessible_id_once() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("batch-get").await;
    let device = app.device(&admin, "reader").await;
    let outsider = app.member(&admin, "batch-get-outsider").await;
    let other_device = app.device(&outsider, "outsider").await;
    let mut private = full_note();
    private["detail"] = json!("Private detail");
    let hidden = app.save(&other_device, private).await;
    let mut ids = Vec::new();
    for i in 0..10 {
        let mut body = full_note();
        body["title"] = json!(format!("Batch get note {i}"));
        body["detail"] = json!("🪨".repeat(cairn_core::memory::validate::DETAIL_MAX));
        ids.push(app.save(&device, body).await);
    }
    let pair = app
        .post(
            "get",
            json!({"ids": [&ids[1], &ids[0]], "detail": true}),
            &device,
        )
        .await;
    assert_eq!(pair["memories"][0]["id"], ids[1]);
    assert_eq!(pair["memories"][1]["id"], ids[0]);
    let all = app
        .post("get", json!({"ids": ids, "detail": true}), &device)
        .await;
    let records = all["memories"].as_array().unwrap();
    assert_eq!(records.len(), 10);
    for (record, id) in records.iter().zip(&ids) {
        assert_eq!(record["id"], *id);
        assert_eq!(
            record["detail"].as_str().unwrap().chars().count(),
            cairn_core::memory::validate::DETAIL_MAX
        );
    }
    let mixed = app
        .post(
            "get",
            json!({"ids": [&ids[0], &ids[0], "mem_missing", &hidden, &hidden], "detail": true}),
            &device,
        )
        .await;
    assert_eq!(mixed["memories"].as_array().unwrap().len(), 1);
    assert_eq!(mixed["memories"][0]["id"], ids[0]);
    assert_eq!(mixed["missing"], json!(["mem_missing", hidden]));
    for (i, id) in ids.iter().chain([&hidden]).enumerate() {
        let counts: (i32, i32) = sqlx::query_as(
            "SELECT COALESCE(fetched, 0), COALESCE(detail_opened, 0)
               FROM memories LEFT JOIN usage USING (memory_id) WHERE memory_id = $1",
        )
        .bind(id)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
        let expected = [3, 2, 1, 1, 1, 1, 1, 1, 1, 1, 0][i];
        assert_eq!(counts, (expected, expected), "{id}");
    }
    for selector in [json!({"field": "detail"}), json!({"timeline": true})] {
        let mut body = selector;
        body["ids"] = json!([&ids[0], &ids[1]]);
        let (status, error) = app.send("POST", "get", body, Some(&device)).await;
        assert_eq!(status, 400, "{error}");
        assert!(
            error["error"].as_str().unwrap().contains("one memory"),
            "{error}"
        );
    }
    app.finish().await;
}

/// Title and summary sizes past the suggestion save as sent with a size hint and no trust change; past the
/// hard cap they are refused. Cards cut to the suggestion; memory_get returns the full text.
#[tokio::test]
async fn long_titles_and_summaries_save_with_a_size_hint_up_to_the_cap() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("sizes").await;
    let device = app.device(&admin, "sizes-laptop").await;
    let summary = format!("Long summaries are kept as sent. {}", "x".repeat(231));
    assert_eq!(summary.chars().count(), 264);
    let saved = app
        .post(
            "remember",
            note("fact", "Long summaries are kept with a size hint", &summary),
            &device,
        )
        .await;
    assert_eq!(saved["status"], "active", "{saved}");
    assert_eq!(
        saved["hints"],
        json!(["summary is 264 characters; 240 suggested"])
    );
    assert!(saved.get("improve").is_none(), "{saved}");
    let id = saved["id"].as_str().unwrap();
    let rank: String = sqlx::query_scalar("SELECT rank FROM memories WHERE memory_id = $1")
        .bind(id)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(rank, "normal", "a size hint alone changes no trust");
    let got = app.post("get", json!({"ids": [id]}), &device).await;
    assert_eq!(got["memories"][0]["summary"], summary);
    let found = app
        .post(
            "search",
            json!({"query": "long summaries kept size hint"}),
            &device,
        )
        .await;
    let card = found["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|card| card["id"] == id)
        .unwrap_or_else(|| panic!("{found}"));
    assert_eq!(card["summary"], "Long summaries are kept as sent.\u{2026}");

    let (status, body) = app
        .send(
            "POST",
            "remember",
            note("fact", "A summary over the hard cap", &"y".repeat(1001)),
            Some(&device),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body.to_string()
            .contains("summary is 1001 characters, limit 1000: cut 1"),
        "{body}"
    );
    app.finish().await;
}

#[tokio::test]
async fn coaches_each_save_and_clean_supersede_replaces_candidate() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("quality").await;
    let device = app.device(&admin, "quality-laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "github.com/acme/save-coaching", "name": "E2E Batch coaching"}),
            &device,
        )
        .await;
    let context = json!({"project_id": project["project_id"]});
    let weak = note("fact", "Fix", "A short summary");
    let mut thin = note(
        "decision",
        "Keep the import review window",
        "Reviewers need time to check imported notes.",
    );
    thin["reason"] = json!("Verified.");
    let batch = app
        .post(
            "remember",
            json!({
                "context": context,
                "items": [weak, thin, compact_note()]
            }),
            &device,
        )
        .await;
    assert_eq!(statuses(&batch), ["saved", "saved", "saved"]);
    let [first, second, third] = batch["results"].as_array().unwrap().as_slice() else {
        panic!("{batch}");
    };
    assert_eq!(
        first["hints"],
        json!([
            "Use at least three specific words in the title to name the lesson.",
            "Write a summary of at least five words that adds to the title.",
            "Not shown automatically: its title is too weak and its summary is too weak."
        ])
    );
    assert_eq!(
        second["hints"],
        json!([
            "Reason should explain why this is true or was chosen in at least 20 characters.",
            "Add decision context or list the alternatives you considered."
        ])
    );
    assert!(
        third.get("hints").is_none() && third.get("improve").is_none(),
        "{third}"
    );
    // The first hides the note (weak title and summary). The second has only advice (a short
    // reason, no decision context): it is saved normal, and the reply still coaches.
    for (item, expected) in [(first, "candidate"), (second, "normal")] {
        let id = item["id"].as_str().unwrap();
        assert_eq!(
            item["improve"],
            format!("Improve it: save again with supersedes={id}.")
        );
        let rank: String = sqlx::query_scalar("SELECT rank FROM memories WHERE memory_id = $1")
            .bind(id)
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
        assert_eq!(rank, expected);
    }

    let mut correction = note(
        "fact",
        "Retain receipts for reconciliation",
        "Reconciliation reads the receipts retained by the import.",
    );
    correction["context"] = context;
    correction["supersedes"] = first["id"].clone();
    let saved = app.post("remember", correction, &device).await;
    assert_eq!(
        saved,
        json!({"id": saved["id"], "status": "active", "deduplicated": false})
    );
    assert_ne!(saved["id"], first["id"]);
    let got = app
        .post("get", json!({"ids": [first["id"], saved["id"]]}), &device)
        .await;
    assert_eq!(got["memories"][0]["status"], "superseded");
    assert_eq!(got["memories"][1]["trust"], "normal");
    app.finish().await;
}

#[tokio::test]
async fn duplicate_hints_only_consider_active_memories_in_the_same_owner_and_scope() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("duplicate-owner").await;
    let owner = app.device(&admin, "owner-laptop").await;
    let member = app.member(&admin, "duplicate-member").await;
    let teammate = app.device(&member, "member-laptop").await;
    let project = app.post("projects/init", json!({
        "repository": "github.com/acme/coaching-duplicates", "name": "E2E Duplicate coaching"
    }), &owner).await;
    let context = json!({"project_id": project["project_id"]});
    let mut first = note(
        "fact",
        "Webhook handlers suppress repeat deliveries",
        "An event ID table prevents double billing.",
    );
    first["context"] = context.clone();
    let original = app.post("remember", first.clone(), &owner).await;
    assert!(original.get("hints").is_none(), "{original}");

    // These notes have identical lexeme sets and different identities.
    let mut different_owner = first.clone();
    different_owner["summary"] = json!("The event ID table prevents double billing.");
    let saved = app.post("remember", different_owner, &teammate).await;
    assert!(saved.get("hints").is_none(), "{saved}");
    let mut different_scope = first.clone();
    different_scope["scope"] = json!("personal");
    different_scope["summary"] = json!("An event ID table prevents double billing!");
    let saved = app.post("remember", different_scope, &owner).await;
    assert!(saved.get("hints").is_none(), "{saved}");
    app.post(
        "feedback",
        json!({"id": original["id"], "vote": "wrong"}),
        &owner,
    )
    .await;
    first["summary"] = json!("The event ID table prevents double billing!");
    let saved = app.post("remember", first, &owner).await;
    assert!(saved.get("hints").is_none(), "{saved}");
    app.finish().await;
}

#[tokio::test]
async fn save_items_partial_success() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let member = app.member(&admin, "member").await;
    let device = app.device(&member, "laptop").await;
    let rows = |token: &str| {
        let app = &app;
        let token = token.to_owned();
        async move { app.get("memories", &token).await.as_array().unwrap().len() }
    };

    let three = app
        .post(
            "remember",
            json!({"items": [
                compact_note(),
                full_note(),
                note("rule", "One save call only", "The agent saves at most three notes in one call.")
            ]}),
            &device,
        )
        .await;
    assert_eq!(statuses(&three), ["saved", "saved", "saved"]);
    assert!(
        three["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| { item["id"].as_str().is_some_and(|id| !id.is_empty()) })
    );
    assert_eq!(rows(&device).await, 3);

    let mixed = app
        .post(
            "remember",
            json!({"items": [
                note("fact", "Second compact note", "Another compact note is stored on its own."),
                note("fact", "Too long summary", &"x".repeat(1001)),
                {
                    "kind": "rule",
                    "title": "Second full save note",
                    "summary": "Another full note includes evidence and a scope.",
                    "reason": "An invalid sibling must not roll it back.",
                    "fields": {"exceptions": "none"},
                    "evidence": ["crates/server/src/routes/memory.rs"],
                    "scope": "personal"
                }
            ]}),
            &device,
        )
        .await;
    assert_eq!(statuses(&mixed), ["saved", "error", "saved"]);
    let error = &mixed["results"][1];
    assert!(error.get("id").is_none() || error["id"].is_null());
    assert_eq!(
        error["error"],
        "items[1]: validation error: summary is 1001 characters, limit 1000: cut 1, or move extra context into reason or detail"
    );
    assert_eq!(rows(&device).await, 5);

    let four = json!({"items": [
        note("fact", "Fourth a", "This fourth note must not be stored at all."),
        note("fact", "Fourth b", "This fourth note must not be stored at all."),
        note("fact", "Fourth c", "This fourth note must not be stored at all."),
        note("fact", "Fourth d", "This fourth note must not be stored at all.")
    ]});
    let (status, body) = app.send("POST", "remember", four, Some(&device)).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "validation");
    assert_eq!(rows(&device).await, 5);

    let both = json!({
        "title": "Top level title",
        "items": [note("fact", "Combined note", "A top-level title must reject the whole call.")]
    });
    let (status, body) = app.send("POST", "remember", both, Some(&device)).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "validation");
    assert!(body["error"].as_str().unwrap().contains("title"), "{body}");
    assert_eq!(rows(&device).await, 5);
    app.finish().await;
}

/// A single save has no schema `required` array. `SaveInput` still rejects a
/// missing title: `kind`, `title` and `summary` have no serde default.
#[tokio::test]
async fn single_save_missing_title_is_rejected() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let member = app.member(&admin, "member").await;
    let device = app.device(&member, "laptop").await;
    let (status, body) = app
        .send(
            "POST",
            "remember",
            json!({
                "kind": "fact",
                "summary": "A single save with no title must be rejected.",
                "reason": "The server still requires title when items is absent."
            }),
            Some(&device),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "validation");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|text| text.contains("title")),
        "{body}"
    );
    assert_eq!(
        app.get("memories", &device).await.as_array().unwrap().len(),
        0
    );
    app.finish().await;
}

fn related_model() -> Option<cairn_server::LocalEmbeddings> {
    let dir = std::env::var("CAIRN_TEST_EMBEDDING_MODEL_DIR")
        .or_else(|_| std::env::var("CAIRN_EMBEDDING_MODEL_DIR"));
    let Ok(dir) = dir else {
        println!("SKIP related model (no CAIRN_TEST_EMBEDDING_MODEL_DIR)");
        return None;
    };
    Some(cairn_server::LocalEmbeddings::load(std::path::Path::new(&dir)).expect("load model"))
}

/// Same text the remember route embeds, so a planted vector matches the next save.
fn save_embedding_text(body: &Value) -> String {
    let input: cairn_core::memory::SaveInput = serde_json::from_value(body.clone()).unwrap();
    let context = cairn_core::capture::WorkContext::default();
    let redact = cairn_core::capture::redact_sensitive_content;
    let fields = cairn_core::memory::Fields::parse(input.kind, input.fields.clone())
        .unwrap()
        .map_text(redact);
    let title = redact(input.title.trim());
    let summary = redact(input.summary.trim());
    let reason = redact(input.reason.trim());
    let evidence = cairn_core::memory::identity::normalize_evidence(
        &input
            .evidence
            .iter()
            .map(|item| redact(item.trim()))
            .collect::<Vec<_>>(),
    );
    let entities = cairn_core::process::entities::derive_with_evidence(
        &[
            title.as_str(),
            summary.as_str(),
            reason.as_str(),
            fields.text().as_str(),
        ],
        &evidence,
        &context,
    );
    cairn_core::process::embed::embedding_text_parts(&title, &summary, &reason, &fields, &entities)
}

#[tokio::test]
async fn save_reply_includes_related_only_when_it_is_non_empty() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("related-empty").await;
    let device = app.device(&admin, "related-empty").await;
    let alone = app
        .post(
            "remember",
            note(
                "rule",
                "Keep deploy notes in the runbook",
                "The runbook holds the deploy notes for the next release.",
            ),
            &device,
        )
        .await;
    assert!(alone.get("related").is_none(), "{alone}");
    app.finish().await;

    let Some(model) = related_model() else {
        return;
    };
    let Some(app) = App::with_model(Some(model)).await else {
        return;
    };
    let admin = app.admin("related").await;
    let device = app.device(&admin, "related-laptop").await;
    let rule = note(
        "rule",
        "Keep deploy notes in the runbook",
        "The runbook holds the deploy notes for the next release.",
    );
    let first = app.post("remember", rule, &device).await;
    assert!(first.get("related").is_none(), "{first}");
    let decision = json!({
        "kind": "decision",
        "title": "Name one owner for each release",
        "summary": "Each release names one owner before the deploy starts.",
        "reason": "Chosen in the release review after comparing the options.",
        "fields": {"context": "The release review compared the two options."},
        "scope": "personal",
    });
    let vector = app
        .state
        .embeddings
        .as_ref()
        .unwrap()
        .query(&save_embedding_text(&decision))
        .await
        .expect("embed the decision");
    let rule_id = first["id"].as_str().unwrap().to_owned();
    let hash = app
        .db
        .store
        .embed_items(std::slice::from_ref(&rule_id))
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.alias_ord.is_none())
        .unwrap()
        .source_hash;
    assert!(
        app.db
            .store
            .upsert_embedding(&rule_id, &hash, &vector)
            .await
            .unwrap()
    );
    let saved = app.post("remember", decision, &device).await;
    assert_eq!(saved["deduplicated"], false, "{saved}");
    assert_ne!(saved["id"], rule_id);
    let related = saved["related"].as_array().unwrap();
    assert_eq!(related.len(), 1, "{saved}");
    assert!(
        related[0]
            .as_str()
            .unwrap()
            .starts_with(&format!("Related rule {rule_id} '")),
        "{saved}"
    );
    app.finish().await;
}

#[tokio::test]
async fn a_global_remember_that_names_a_repo_file_is_400() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("library").await;
    let device = app.device(&admin, "library-laptop").await;
    let (status, body) = app
        .send(
            "POST",
            "remember",
            json!({
                "kind": "fact",
                "scope": "global",
                "title": "Read the store test first",
                "summary": "Run crates/store/tests/memory.rs first",
                "reason": "The guard must reject a repository path."
            }),
            Some(&device),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("Library entries must not name"),
        "{body}"
    );
    app.finish().await;
}

#[tokio::test]
async fn a_decision_with_alternatives_as_text_is_400() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("field-shape").await;
    let device = app.device(&admin, "field-shape-laptop").await;
    let (status, body) = app
        .send(
            "POST",
            "remember",
            json!({
                "kind": "decision",
                "title": "Keep alternatives as a list",
                "summary": "A decision stores each option as its own text.",
                "reason": "The agent sent one sentence instead of a list.",
                "fields": {"alternatives": "A or B"}
            }),
            Some(&device),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("alternatives must be a list of texts"),
        "{body}"
    );
    app.finish().await;
}

async fn rank_of(app: &App, saved: &Value) -> String {
    sqlx::query_scalar("SELECT rank FROM memories WHERE memory_id = $1")
        .bind(saved["id"].as_str().unwrap())
        .fetch_one(app.db.store.pool())
        .await
        .unwrap()
}

/// Only the hints about what a pushed card shows hide a note, and the reply says when one is hidden.
#[tokio::test]
async fn a_weak_title_or_a_duplicate_hides_the_note_and_the_reply_says_so() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("hidden").await;
    let device = app.device(&admin, "hidden-laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "github.com/acme/hidden-notes", "name": "E2E Hidden notes"}),
            &device,
        )
        .await;
    let context = json!({"project_id": project["project_id"]});

    let mut weak = note(
        "fact",
        "Queue retries",
        "Retries wait for the queue to drain first.",
    );
    weak["context"] = context.clone();
    let saved = app.post("remember", weak, &device).await;
    let last = saved["hints"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last, "Not shown automatically: its title is too weak.");
    assert_eq!(rank_of(&app, &saved).await, "candidate");

    let mut first = note(
        "fact",
        "Webhook handlers suppress repeat deliveries",
        "An event ID table prevents double billing.",
    );
    first["context"] = context.clone();
    let original = app.post("remember", first.clone(), &device).await;
    assert!(original.get("hints").is_none(), "{original}");
    assert_eq!(rank_of(&app, &original).await, "normal");
    first["summary"] = json!("The event ID table prevents double billing.");
    let twin = app.post("remember", first, &device).await;
    let hints = twin["hints"].as_array().unwrap();
    assert_eq!(hints.len(), 2, "{twin}");
    assert!(hints[0].as_str().unwrap().starts_with("Looks like "));
    assert_eq!(
        hints[1],
        "Not shown automatically: it looks like a duplicate of another note."
    );
    assert_eq!(rank_of(&app, &twin).await, "candidate");
    app.finish().await;
}

/// A project save from a group chat is not pushed on its own, and the reply says why.
#[tokio::test]
async fn a_group_chat_save_is_a_candidate_and_the_reply_says_so() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("group-chat").await;
    let device = app.device(&admin, "hermes-gateway").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "github.com/acme/group-chat", "name": "E2E Group chat"}),
            &device,
        )
        .await;
    let mut body = note(
        "fact",
        "Webhook handlers suppress repeat deliveries",
        "An event ID table prevents double billing.",
    );
    body["scope"] = json!("project");
    body["context"] = json!({
        "project_id": project["project_id"],
        "chat": {"platform": "matrix", "kind": "group", "chat_id_hash": "a".repeat(64)},
    });
    let saved = app.post("remember", body, &device).await;
    assert_eq!(
        saved["hints"].as_array().unwrap().last().unwrap(),
        "Not shown automatically: it came from a group chat and waits for a helpful vote."
    );
    assert_eq!(rank_of(&app, &saved).await, "candidate");
    app.finish().await;
}

/// A short reason and missing gotcha fields are advice: the reply keeps them, the note is not hidden.
#[tokio::test]
async fn advice_hints_stay_in_the_reply_and_do_not_hide_the_note() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("advice").await;
    let device = app.device(&admin, "advice-laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "github.com/acme/advice-notes", "name": "E2E Advice notes"}),
            &device,
        )
        .await;
    let context = json!({"project_id": project["project_id"]});
    let mut gotcha = note(
        "gotcha",
        "Queue workers stall on a full disk",
        "Workers stop claiming jobs once the disk is full.",
    );
    gotcha["context"] = context.clone();
    let mut rule = note(
        "rule",
        "Never retry a billing webhook inline",
        "Billing webhooks are retried by the queue, not by the handler.",
    );
    rule["reason"] = json!("User asked.");
    rule["context"] = context;
    for body in [gotcha, rule] {
        let saved = app.post("remember", body, &device).await;
        let hints = saved["hints"].as_array().unwrap();
        assert!(!hints.is_empty(), "{saved}");
        assert!(
            hints
                .iter()
                .all(|hint| !hint.as_str().unwrap().starts_with("Not shown")),
            "{saved}"
        );
        assert!(saved["improve"].is_string(), "{saved}");
        assert_eq!(rank_of(&app, &saved).await, "normal", "{saved}");
    }
    app.finish().await;
}

/// `applies_when` adds no entity: a selector the note's own text and evidence never answer is never pushed.
#[tokio::test]
async fn an_applies_when_with_no_matching_entity_says_so_and_a_library_save_says_it_is_not_pushed()
{
    let Some(app) = App::new().await else { return };
    let admin = app.admin("trap").await;
    let device = app.device(&admin, "trap-laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "github.com/acme/trap-notes", "name": "E2E Trap notes"}),
            &device,
        )
        .await;
    let line = "Not shown automatically: its applies_when matches none of the note's own files or commands, and applies_when adds none: name them in the text or evidence.";
    let trapped = |extra: Value| {
        let mut body = json!({
            "kind": "gotcha",
            "title": "Queue workers stall on a full disk",
            "summary": "Workers stop claiming jobs once the disk is full.",
            "reason": "Seen twice in production before the alert existed.",
            "fields": {"symptom": "Jobs sit queued", "cause": "The disk is full", "fix": "Free space"},
            "context": {"project_id": project["project_id"]},
        });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body
    };
    let saved = app
        .post(
            "remember",
            trapped(json!({"applies_when": {"commands": ["npm test"]}})),
            &device,
        )
        .await;
    assert_eq!(saved["hints"], json!([line]), "{saved}");
    assert_eq!(rank_of(&app, &saved).await, "normal");

    let saved = app
        .post(
            "remember",
            trapped(json!({
                "title": "Cache warmers need a jittered start",
                "summary": "Warmers that start together hit the origin in one burst.",
                "fields": {"symptom": "Origin spikes", "cause": "Same start time", "fix": "Add jitter"},
                "applies_when": {"agents": ["codex"]},
            })),
            &device,
        )
        .await;
    assert!(saved.get("hints").is_none(), "{saved}");

    let library = app
        .post(
            "remember",
            json!({
                "kind": "fact",
                "scope": "global",
                "title": "Retries need a backoff and a cap",
                "summary": "A retry loop without a cap hammers the service it waits for.",
                "reason": "Seen in more than one outage of unrelated services.",
            }),
            &device,
        )
        .await;
    assert_eq!(
        library["hints"].as_array().unwrap().last().unwrap(),
        "Not shown automatically: a Library entry is found by search, never pushed."
    );
    assert_eq!(rank_of(&app, &library).await, "candidate");

    let rule = app
        .post(
            "remember",
            json!({
                "kind": "rule",
                "scope": "global",
                "title": "Cap every retry loop",
                "summary": "Cap retries and add a backoff before calling a service again.",
                "reason": "A loop without a cap took down a service.",
            }),
            &device,
        )
        .await;
    assert_eq!(
        rule["hints"].as_array().unwrap().last().unwrap(),
        "Not shown automatically: a Library rule can arrive as a new-rule or command card once it leaves candidate rank; other Library entries are found by search."
    );
    app.finish().await;
}

/// A repeated save gets the reason the first save would get, from the stored row; a normal note gets none.
#[tokio::test]
async fn a_repeated_save_says_when_the_note_is_not_shown_automatically() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("repeat").await;
    let device = app.device(&admin, "repeat-laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "github.com/acme/repeat-notes", "name": "E2E Repeat notes"}),
            &device,
        )
        .await;
    let context = json!({"project_id": project["project_id"]});
    let last_hint = |saved: &Value| {
        saved["hints"]
            .as_array()
            .and_then(|hints| hints.last())
            .cloned()
            .unwrap_or_default()
    };

    // The Library.
    let library = json!({
        "kind": "fact", "scope": "global",
        "title": "Retries need a backoff and a cap",
        "summary": "A retry loop without a cap hammers the service it waits for.",
        "reason": "Seen in more than one outage of unrelated services.",
    });
    app.post("remember", library.clone(), &device).await;
    let again = app.post("remember", library, &device).await;
    assert_eq!(again["status"], "active", "{again}");
    assert_eq!(again["deduplicated"], true, "{again}");
    assert_eq!(
        last_hint(&again),
        "Not shown automatically: a Library entry is found by search, never pushed."
    );

    // A group chat save in the project.
    let mut group = note(
        "fact",
        "Webhook handlers suppress repeat deliveries",
        "An event ID table prevents double billing.",
    );
    group["scope"] = json!("project");
    group["context"] = json!({
        "project_id": project["project_id"],
        "chat": {"platform": "matrix", "kind": "group", "chat_id_hash": "a".repeat(64)},
    });
    app.post("remember", group.clone(), &device).await;
    let again = app.post("remember", group, &device).await;
    assert_eq!(again["deduplicated"], true, "{again}");
    assert_eq!(
        last_hint(&again),
        "Not shown automatically: it came from a group chat and waits for a helpful vote."
    );

    // A selector no entity of the note answers.
    let mut trapped = note(
        "gotcha",
        "Queue workers stall on a full disk",
        "Workers stop claiming jobs once the disk is full.",
    );
    trapped["reason"] = json!("Seen twice in production before the alert existed.");
    trapped["fields"] =
        json!({"symptom": "Jobs sit queued", "cause": "The disk is full", "fix": "Free space"});
    trapped["context"] = context.clone();
    trapped["applies_when"] = json!({"commands": ["npm test"]});
    app.post("remember", trapped.clone(), &device).await;
    let again = app.post("remember", trapped, &device).await;
    assert_eq!(again["deduplicated"], true, "{again}");
    assert_eq!(
        last_hint(&again),
        "Not shown automatically: its applies_when matches none of the note's own files or commands, and applies_when adds none: name them in the text or evidence."
    );

    // A normal note says nothing, and an old candidate with no other reason waits for a vote.
    let mut normal = note(
        "fact",
        "Cache warmers need a jittered start",
        "Warmers that start together hit the origin in one burst.",
    );
    normal["context"] = context;
    let first = app.post("remember", normal.clone(), &device).await;
    let again = app.post("remember", normal.clone(), &device).await;
    assert_eq!(again["deduplicated"], true, "{again}");
    assert!(again.get("hints").is_none(), "{again}");
    sqlx::query("UPDATE memories SET rank = 'candidate' WHERE memory_id = $1")
        .bind(first["id"].as_str().unwrap())
        .execute(app.db.store.pool())
        .await
        .unwrap();
    let again = app.post("remember", normal, &device).await;
    assert_eq!(
        last_hint(&again),
        "Not shown automatically: it is new and waits for a helpful vote."
    );
    app.finish().await;
}

/// A symbol pushes a note on any file that reads it, so a `paths` selector on a symbol-only note is possible.
#[tokio::test]
async fn a_symbol_note_with_an_applies_when_path_is_not_called_unmatchable() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("symbol").await;
    let device = app.device(&admin, "symbol-laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "github.com/acme/symbol-notes", "name": "E2E Symbol notes"}),
            &device,
        )
        .await;
    let mut body = note(
        "gotcha",
        "Queue workers ignore retry_budget",
        "Workers that read `retry_budget` stop claiming jobs once the disk is full.",
    );
    body["reason"] = json!("Seen twice in production before the alert existed.");
    body["fields"] =
        json!({"symptom": "Jobs sit queued", "cause": "The disk is full", "fix": "Free space"});
    body["context"] = json!({"project_id": project["project_id"]});
    body["applies_when"] = json!({"paths": ["apps/web/app.ts"]});
    let saved = app.post("remember", body, &device).await;
    assert!(saved.get("hints").is_none(), "{saved}");
    app.finish().await;
}

/// A group-chat note a helpful vote made normal is pushed, so a repeated save does not say it is hidden.
#[tokio::test]
async fn a_repeated_group_chat_save_of_a_voted_note_does_not_say_it_is_hidden() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("voted").await;
    let device = app.device(&admin, "voted-laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "github.com/acme/voted-notes", "name": "E2E Voted notes"}),
            &device,
        )
        .await;
    let mut group = note(
        "fact",
        "Webhook handlers suppress repeat deliveries",
        "An event ID table prevents double billing.",
    );
    group["scope"] = json!("project");
    group["context"] = json!({
        "project_id": project["project_id"],
        "chat": {"platform": "matrix", "kind": "group", "chat_id_hash": "a".repeat(64)},
    });
    let saved = app.post("remember", group.clone(), &device).await;
    assert_eq!(rank_of(&app, &saved).await, "candidate");
    app.post(
        "feedback",
        json!({"id": saved["id"], "vote": "helpful"}),
        &device,
    )
    .await;
    assert_eq!(rank_of(&app, &saved).await, "normal");
    let again = app.post("remember", group, &device).await;
    assert_eq!(again["deduplicated"], true, "{again}");
    assert!(again.get("hints").is_none(), "{again}");
    app.finish().await;
}
