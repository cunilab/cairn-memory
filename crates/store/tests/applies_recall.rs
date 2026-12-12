//! Automatic L2 recall applies `cairn_applies_when` before channel limits and the ledger.

use cairn_core::capture::WorkContext;
use cairn_core::retrieve::brief::BriefBudget;
use cairn_core::retrieve::filter::Filter;
use cairn_core::retrieve::hybrid::CANDIDATES_PER_CHANNEL;
use cairn_store::Store;
use cairn_store::retrieve::RecallFacts;
use cairn_store::testing::{TestDb, save_input};
use serde_json::{Value, json};

async fn shown(store: &Store, session: &str) -> Vec<String> {
    let mut ids: Vec<String> = sqlx::query_scalar(
        "SELECT memory_id FROM session_shown WHERE session_id = $1 ORDER BY memory_id",
    )
    .bind(session)
    .fetch_all(store.pool())
    .await
    .unwrap();
    ids.sort();
    ids
}

fn command_fact(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

async fn applies(
    store: &Store,
    selector: Option<Value>,
    path: Option<&str>,
    command: Option<&str>,
    agent: Option<&str>,
) -> bool {
    sqlx::query_scalar("SELECT cairn_applies_when($1::jsonb, $2, $3, $4)")
        .bind(selector.map(|value| value.to_string()))
        .bind(path)
        .bind(command)
        .bind(agent)
        .fetch_one(store.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn unmatched_rows_do_not_spend_l2() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("applies-l2").await;
    let (project, _) = store
        .init_project(&me, "local:applies-l2", Some("Applies L2"))
        .await
        .unwrap();
    let (other, _) = store
        .init_project(&me, "local:applies-l2-other", Some("Applies other"))
        .await
        .unwrap();
    let project = project.project_id;
    let other = other.project_id;
    let cap = (CANDIDATES_PER_CHANNEL + 1) as i32;

    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary, reason,
                               evidence_hash, identity_hash, applies_when, created_at, updated_at)
         SELECT 'cap_u_' || i, $1, $2, 'project', 'rule',
                'Keep violet quartz scheduler',
                'Keep violet quartz scheduler isolation for this build.',
                'The scheduler shares one queue across services.',
                'eu' || i, 'iu' || i, '{\"agents\":[\"codex\"]}'::jsonb, now(), now()
           FROM generate_series(1, $3) i",
    )
    .bind(&me)
    .bind(&project)
    .bind(cap)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary, reason,
                               evidence_hash, identity_hash, applies_when, created_at, updated_at)
         VALUES ('cap_match', $1, $2, 'project', 'rule',
                 'Keep violet quartz scheduler',
                 'Keep violet quartz scheduler isolation for this build.',
                 'The scheduler shares one queue across services.',
                 'ematch', 'imatch', '{\"agents\":[\"grok\"]}'::jsonb,
                 now() - interval '2 days', now() - interval '2 days')",
    )
    .bind(&me)
    .bind(&project)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary, reason,
                               evidence_hash, identity_hash, applies_when)
         VALUES ('cap_match_b', $1, $2, 'project', 'rule',
                 'Keep violet quartz scheduler',
                 'Keep violet quartz scheduler isolation for this build.',
                 'The scheduler shares one queue across services.',
                 'ematchb', 'imatchb', '{\"agents\":[\"grok\"]}'::jsonb)",
    )
    .bind(&me)
    .bind(&other)
    .execute(store.pool())
    .await
    .unwrap();

    let recall_prompt = |project_id: &str| WorkContext {
        project_id: Some(project_id.to_owned()),
        ..WorkContext::default()
    };
    let (text, _) = store
        .prompt_recall_in(
            &me,
            "prompt-a",
            recall_prompt(&project),
            "Keep violet quartz scheduler",
            None,
            &[],
            Some("grok"),
        )
        .await
        .unwrap();
    assert!(text.contains("violet quartz"), "{text}");
    assert_eq!(shown(store, "prompt-a").await, vec!["cap_match".to_owned()]);
    let (other_text, _) = store
        .prompt_recall_in(
            &me,
            "prompt-b",
            recall_prompt(&other),
            "Keep violet quartz scheduler",
            None,
            &[],
            Some("grok"),
        )
        .await
        .unwrap();
    assert!(other_text.contains("violet quartz"), "{other_text}");
    assert_eq!(
        shown(store, "prompt-b").await,
        vec!["cap_match_b".to_owned()]
    );

    let insert_channel = |prefix: &str,
                          kind: &str,
                          selector: &str,
                          project_id: &str,
                          entity_kind: &str,
                          entity_name: &str,
                          summary: &str,
                          age: &str| {
        let (prefix, kind, selector, project_id, entity_kind, entity_name, summary, age) = (
            prefix.to_owned(),
            kind.to_owned(),
            selector.to_owned(),
            project_id.to_owned(),
            entity_kind.to_owned(),
            entity_name.to_owned(),
            summary.to_owned(),
            age.to_owned(),
        );
        let me = me.clone();
        async move {
            let id = format!("{prefix}_match");
            sqlx::query(&format!(
                "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary, reason,
                                       evidence_hash, identity_hash, applies_when, created_at, updated_at)
                 VALUES ($1, $2, $3, 'project', $4, $5, $6,
                         'A specific recovery step is recorded for this command.',
                         $7, $8, $9::jsonb, now() - interval '{age}', now() - interval '{age}')"
            ))
            .bind(&id)
            .bind(&me)
            .bind(&project_id)
            .bind(&kind)
            .bind(format!("{prefix} matching row"))
            .bind(&summary)
            .bind(format!("e-{id}"))
            .bind(format!("i-{id}"))
            .bind(&selector)
            .execute(store.pool())
            .await
            .unwrap();
            sqlx::query("INSERT INTO entities (memory_id, kind, name) VALUES ($1, $2, $3)")
                .bind(&id)
                .bind(&entity_kind)
                .bind(&entity_name)
                .execute(store.pool())
                .await
                .unwrap();
            for n in 1..=3 {
                let unmatched = format!("{prefix}_u{n}");
                sqlx::query(
                    "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary, reason,
                                           evidence_hash, identity_hash, applies_when, created_at, updated_at)
                     VALUES ($1, $2, $3, 'project', 'gotcha', $4, $5,
                             'A specific recovery step is recorded for this command.',
                             $6, $7, $8::jsonb, now(), now())",
                )
                .bind(&unmatched)
                .bind(&me)
                .bind(&project_id)
                .bind(format!("{prefix} unmatched {n}"))
                .bind(&summary)
                .bind(format!("e-{unmatched}"))
                .bind(format!("i-{unmatched}"))
                .bind(if entity_kind == "file" {
                    r#"{"paths":["src/other.rs"]}"#
                } else {
                    r#"{"commands":["npm test"]}"#
                })
                .execute(store.pool())
                .await
                .unwrap();
                sqlx::query("INSERT INTO entities (memory_id, kind, name) VALUES ($1, $2, $3)")
                    .bind(&unmatched)
                    .bind(&entity_kind)
                    .bind(&entity_name)
                    .execute(store.pool())
                    .await
                    .unwrap();
            }
            id
        }
    };

    let command_summary = "Clear the quartz target before retrying.";
    let command_match = insert_channel(
        "cmd",
        "procedure",
        r#"{"commands":["cargo test"]}"#,
        &project,
        "command",
        "cargo test",
        command_summary,
        "2 days",
    )
    .await;
    let command_other = insert_channel(
        "cmdb",
        "procedure",
        r#"{"commands":["cargo test"]}"#,
        &other,
        "command",
        "cargo test",
        command_summary,
        "2 days",
    )
    .await;
    let error_summary = "Error: poisoned target directory";
    let facts = RecallFacts {
        command: Some("cargo   test -p a".into()),
        agent: Some("grok".into()),
        ..RecallFacts::default()
    };
    let warning = store
        .command_recall_in(&me, "cmd", Some(&project), "cargo test", None, None, &facts)
        .await
        .unwrap();
    assert!(warning.contains("cmd matching row"), "{warning}");
    assert!(!warning.contains("unmatched"), "{warning}");
    assert_eq!(shown(store, "cmd").await, vec![command_match]);
    let leaked = store
        .command_recall_in(&me, "cmd-b", Some(&other), "cargo test", None, None, &facts)
        .await
        .unwrap();
    assert!(leaked.contains("cmdb matching row"), "{leaked}");
    assert!(!leaked.contains("cmd matching row"), "{leaked}");
    assert_eq!(shown(store, "cmd-b").await, vec![command_other]);

    let error_match = insert_channel(
        "err",
        "procedure",
        r#"{"commands":["cargo check"]}"#,
        &project,
        "command",
        "cargo check",
        error_summary,
        "2 days",
    )
    .await;
    let error_other = insert_channel(
        "errb",
        "procedure",
        r#"{"commands":["cargo check"]}"#,
        &other,
        "command",
        "cargo check",
        error_summary,
        "2 days",
    )
    .await;
    let error_facts = RecallFacts {
        command: Some("cargo   check -p a".into()),
        agent: Some("grok".into()),
        ..RecallFacts::default()
    };
    let failed = store
        .command_recall_in(
            &me,
            "err",
            Some(&project),
            "cargo check",
            Some("build starting\nError: poisoned target directory\nnext line"),
            None,
            &error_facts,
        )
        .await
        .unwrap();
    assert!(failed.contains("err matching row"), "{failed}");
    assert!(!failed.contains("unmatched"), "{failed}");
    assert_eq!(shown(store, "err").await, vec![error_match]);
    let error_leak = store
        .command_recall_in(
            &me,
            "err-b",
            Some(&other),
            "cargo check",
            Some("build starting\nError: poisoned target directory\nnext line"),
            None,
            &error_facts,
        )
        .await
        .unwrap();
    assert!(error_leak.contains("errb matching row"), "{error_leak}");
    assert!(!error_leak.contains("err matching row"), "{error_leak}");
    assert_eq!(shown(store, "err-b").await, vec![error_other]);

    let topic_summary = "Hold the apply lock before the topic lookup.";
    let topic_match = insert_channel(
        "topic",
        "procedure",
        r#"{"paths":["src/apply.rs"]}"#,
        &project,
        "file",
        "src/apply.rs",
        topic_summary,
        "2 days",
    )
    .await;
    let outsider = db.person("topic-outsider").await;
    let (outside, _) = store
        .init_project(&outsider, "local:topic-outsider", Some("Outside"))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, project_id, scope, kind, title, summary, reason,
                               evidence_hash, identity_hash, applies_when, created_at, updated_at)
         VALUES ('topic_out', $1, $2, 'project', 'procedure', 'topic outside row', $3,
                 'A specific recovery step is recorded for this command.',
                 'e-topic-out', 'i-topic-out', '{\"paths\":[\"src/apply.rs\"]}'::jsonb,
                 now() - interval '2 days', now() - interval '2 days')",
    )
    .bind(&outsider)
    .bind(&outside.project_id)
    .bind(topic_summary)
    .execute(store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO entities (memory_id, kind, name) VALUES ('topic_out', 'file', 'src/apply.rs')",
    )
    .execute(store.pool())
    .await
    .unwrap();
    let work = |project_id: &str| WorkContext {
        project_id: Some(project_id.to_owned()),
        ..WorkContext::default()
    };
    let topic = store
        .topic_in(
            &me,
            "src/apply.rs",
            &work(&project),
            Some("topic"),
            Some("grok"),
        )
        .await
        .unwrap();
    assert_eq!(topic.memory_ids, vec![topic_match.clone()]);
    assert_eq!(shown(store, "topic").await, topic.memory_ids);
    let topic_leak = store
        .topic_in(
            &outsider,
            "src/apply.rs",
            &work(&outside.project_id),
            Some("topic-out"),
            Some("grok"),
        )
        .await
        .unwrap();
    assert_eq!(topic_leak.memory_ids, vec!["topic_out".to_owned()]);
    assert!(!topic_leak.memory_ids.contains(&topic_match));
    db.finish().await;
}

#[tokio::test]
async fn pinned_conditional_memory_is_visible_in_the_brief() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("pin-when").await;
    let (project, _) = db
        .store
        .init_project(&me, "local:pin-when", Some("Pin when"))
        .await
        .unwrap();
    let id = db
        .store
        .save(
            &me,
            save_input(json!({
                "kind": "rule",
                "scope": "project",
                "title": "Pin the codex scheduler rule",
                "summary": "Pin the codex scheduler rule for the brief.",
                "reason": "because the test needs one",
                "applies_when": {"agents": ["codex"]}
            })),
            &WorkContext {
                project_id: Some(project.project_id.clone()),
                ..WorkContext::default()
            },
        )
        .await
        .unwrap()
        .id;
    db.store.set_pinned(&me, &id, true).await.unwrap();
    let brief = db
        .store
        .brief(
            &me,
            &WorkContext {
                project_id: Some(project.project_id),
                ..WorkContext::default()
            },
            Some("brief"),
            BriefBudget::Extended,
        )
        .await
        .unwrap();
    assert!(
        brief.memory_ids.contains(&id),
        "pinned conditional rule missing from the brief: {}",
        brief.text
    );
    db.finish().await;
}

#[tokio::test]
async fn manual_search_and_get_return_unmatched_rows() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let me = db.person("search-when").await;
    let (project, _) = db
        .store
        .init_project(&me, "local:search-when", Some("Search when"))
        .await
        .unwrap();
    let work = WorkContext {
        project_id: Some(project.project_id),
        ..WorkContext::default()
    };
    let id = db
        .store
        .save(
            &me,
            save_input(json!({
                "kind": "rule",
                "scope": "project",
                "title": "Codex only quartz rule",
                "summary": "Codex only quartz rule stays available to search.",
                "reason": "because the test needs one",
                "applies_when": {"agents": ["codex"]}
            })),
            &work,
        )
        .await
        .unwrap()
        .id;
    let (text, _) = db
        .store
        .prompt_recall_in(
            &me,
            "skip",
            work.clone(),
            "Codex only quartz rule",
            None,
            &[],
            Some("grok"),
        )
        .await
        .unwrap();
    assert!(!text.contains("Codex only"), "{text}");
    assert!(shown(&db.store, "skip").await.is_empty());
    let found = db
        .store
        .search(
            &me,
            "Codex only quartz rule",
            None,
            5,
            1200,
            &Filter {
                context: Some(work),
                ..Filter::default()
            },
        )
        .await
        .unwrap();
    assert!(
        found.results.iter().any(|card| card.id == id),
        "{:?}",
        found
            .results
            .iter()
            .map(|card| &card.id)
            .collect::<Vec<_>>()
    );
    assert_eq!(db.store.get(&me, &id).await.unwrap().id, id);
    db.finish().await;
}

#[tokio::test]
async fn null_applies_when_rows_stay_eligible() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let me = db.person("null-when").await;
    let (project, _) = store
        .init_project(&me, "local:null-when", Some("Null when"))
        .await
        .unwrap();
    let project = project.project_id;
    let work = WorkContext {
        project_id: Some(project.clone()),
        files: vec!["src/null.rs".into()],
        commands: vec!["cargo check".into()],
        ..WorkContext::default()
    };
    let id = store
        .save(
            &me,
            save_input(json!({
                "kind": "procedure",
                "scope": "project",
                "title": "Check the null quartz row",
                "summary": "Check the null quartz row before the build.",
                "reason": "because the test needs one",
                "fields": {"steps": ["Run the check", "Read the row"], "when": "before the build"}
            })),
            &work,
        )
        .await
        .unwrap()
        .id;
    let column: Option<Value> =
        sqlx::query_scalar("SELECT applies_when FROM memories WHERE memory_id = $1")
            .bind(&id)
            .fetch_one(store.pool())
            .await
            .unwrap();
    assert!(column.is_none());
    let (text, _) = store
        .prompt_recall_in(
            &me,
            "null-prompt",
            work.clone(),
            "Check the null quartz row",
            None,
            &[],
            Some("grok"),
        )
        .await
        .unwrap();
    assert!(text.contains("null quartz"), "{text}");
    let topic = store
        .topic_in(&me, "src/null.rs", &work, Some("null-topic"), Some("codex"))
        .await
        .unwrap();
    assert_eq!(topic.memory_ids, vec![id.clone()]);
    let warning = store
        .command_recall_in(
            &me,
            "null-cmd",
            Some(&project),
            "cargo check",
            None,
            None,
            &RecallFacts {
                command: Some("cargo check --workspace".into()),
                agent: Some("hermes".into()),
                ..RecallFacts::default()
            },
        )
        .await
        .unwrap();
    assert!(warning.contains("null quartz"), "{warning}");
    db.finish().await;
}

#[tokio::test]
async fn cairn_applies_when_matches_the_selector_vectors() {
    let Some(db) = TestDb::new().await else {
        return;
    };
    let store = &db.store;
    let cases = [
        (
            json!({"paths":["src/a.rs"]}),
            Some("src/a.rs"),
            None,
            None,
            true,
        ),
        (
            json!({"paths":["src/a.rs"]}),
            Some("SRC/a.rs"),
            None,
            None,
            false,
        ),
        (json!({"paths":["src/"]}), Some("src/a/b"), None, None, true),
        (json!({"paths":["src/"]}), Some("src2/a"), None, None, false),
        (
            json!({"commands":["cargo test"]}),
            None,
            Some("cargo   test -p a"),
            None,
            true,
        ),
        (
            json!({"commands":["cargo test"]}),
            None,
            Some("cargo tester"),
            None,
            false,
        ),
        (
            json!({"commands":["cargo test"]}),
            None,
            Some("env cargo test"),
            None,
            false,
        ),
        (
            json!({"commands":["cargo test -p foo"]}),
            None,
            Some("cargo test -p bar"),
            None,
            false,
        ),
        (json!({"agents":["codex"]}), None, None, Some("codex"), true),
        (json!({"agents":["codex"]}), None, None, Some("grok"), false),
    ];
    for (selector, path, command, agent, expect) in cases {
        let bound = command.map(command_fact);
        let got = applies(store, Some(selector), path, bound.as_deref(), agent).await;
        assert_eq!(got, expect, "{path:?} {bound:?} {agent:?}");
    }
    // The shipped function compares the bound command. Extra spaces are collapsed first.
    assert!(
        !applies(
            store,
            Some(json!({"commands":["cargo test"]})),
            None,
            Some("cargo   test -p a"),
            None
        )
        .await
    );
    assert!(
        applies(store, None, Some("other"), Some("npm test"), Some("grok")).await,
        "a null selector stays unrestricted"
    );
    db.finish().await;
}
