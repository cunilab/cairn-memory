//! Batch C journeys: text budget, scale, lifecycle, and the web seams.

use super::common::App;
use super::require_db;
use serde_json::{Value, json};
use std::time::Instant;

async fn project(app: &App, device: &str) -> String {
    app.post(
        "projects/init",
        json!({"repository": "local:e2e-journey", "name": "E2E Journey"}),
        device,
    )
    .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// D13-BOUND-9. 600 UTF-8 bytes of mixed text are stored. 601 is refused.
#[tokio::test]
async fn d13_bound_9_instruction_byte_cap_keeps_the_first_value() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("bound9").await;
    let rtl = "\u{0627}";
    let emoji = "\u{1F600}";
    let ok_text = format!("{}{}", rtl.repeat(150), emoji.repeat(75));
    assert_eq!(ok_text.len(), 600, "{}", ok_text.len());
    let saved = app
        .post(
            "agent-instructions",
            json!({"session_instruction": ok_text}),
            &admin,
        )
        .await;
    assert!(saved.to_string().contains(&ok_text), "{saved}");
    let mut too_long = ok_text.clone();
    too_long.push('x');
    assert_eq!(too_long.len(), 601);
    let (status, body) = app
        .send(
            "POST",
            "agent-instructions",
            json!({"session_instruction": too_long}),
            Some(&admin),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    let kept = app.get("agent-instructions", &admin).await;
    assert!(kept.to_string().contains(&ok_text), "{kept}");
    assert!(!kept.to_string().contains(&too_long), "{kept}");
    app.finish().await;
}

/// D15-TEAM-1. Two thousand facts do not inflate the rule overflow count.
#[tokio::test]
async fn d15_team_1_distractors_do_not_inflate_rule_overflow() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("team1").await;
    let device = app.device(&admin, "laptop").await;
    let person = app.get("auth/me", &admin).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let started = Instant::now();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, evidence_hash, identity_hash)
         SELECT 'mem_d' || g, $1, 'personal', 'fact', 'Distractor ' || g,
                'Unrelated fact ' || g || ' stays out of the overflow.',
                'ed' || g, 'id' || g
           FROM generate_series(1, 2000) AS g",
    )
    .bind(&person)
    .execute(app.db.store.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, reason, evidence_hash, identity_hash)
         SELECT 'mem_r' || g, $1, 'personal', 'rule', 'Identity rule ' || g,
                'Eligible identity rule ' || g || ' belongs in the overflow count.',
                'The journey keeps this rule eligible.',
                'er' || g, 'ir' || g
           FROM generate_series(1, 40) AS g",
    )
    .bind(&person)
    .execute(app.db.store.pool())
    .await
    .unwrap();
    let brief = app
        .post(
            "session/brief",
            json!({"session_id": "d15-team-1-day1", "extended_brief": true}),
            &device,
        )
        .await;
    let elapsed = started.elapsed();
    let text = brief["brief"].as_str().unwrap_or("");
    assert!(!text.contains("Distractor"), "{text}");
    let not_shown = text
        .split("\"rules_not_shown\":")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(0);
    let shown = (1..=40)
        .filter(|n| text.contains(&format!("mem_r{n}")))
        .count();
    assert_eq!(
        shown + not_shown,
        40,
        "shown {shown} omitted {not_shown} {text}"
    );
    println!(
        "D15-TEAM-1 elapsed_ms={} rules_not_shown={not_shown} shown={shown}",
        elapsed.as_millis()
    );
    assert!(
        elapsed.as_secs() < 20,
        "seeding and the brief took {} ms",
        elapsed.as_millis()
    );
    app.finish().await;
}

/// D15-TEAM-6. Eight prompt cards spend the session. The failed command waits for a new one.
#[tokio::test]
async fn d15_team_6_spent_session_cannot_take_a_ninth_card() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("team6").await;
    let device = app.device(&admin, "laptop").await;
    let person = app.get("auth/me", &admin).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let warning = "Quartz nightly cache warning";
    app.save(
        &device,
        json!({
            "kind": "gotcha",
            "scope": "personal",
            "title": warning,
            "summary": "The quartz latch failed because the nightly cache was stale and locked.",
            "reason": "The failed command should surface this once a session has budget.",
            "fields": {"symptom": "nightly cache locked", "cause": "stale quartz latch", "fix": "Clear the cache"},
            "context": {"commands": ["cargo quartz nightly"]}
        }),
    )
    .await;
    for index in 0..8 {
        let id = app
            .save(
                &device,
                json!({
                    "kind": "rule",
                    "scope": "personal",
                    "title": format!("Budget rule {index}"),
                    "summary": format!("Budget rule {index} spends one automatic card."),
                    "reason": "The session ledger needs eight separate cards."
                }),
            )
            .await;
        sqlx::query(
            "INSERT INTO session_shown (person_id, session_id, memory_id, source)
             VALUES ($1, 'd15-team-6-day1', $2, 'prompt')",
        )
        .bind(&person)
        .bind(id)
        .execute(app.db.store.pool())
        .await
        .unwrap();
    }
    let spent = app
        .post(
            "session/command-recall",
            json!({
                "session_id": "d15-team-6-day1",
                "command": "cargo quartz nightly",
                "error_tail": "The quartz latch failed because the nightly cache was stale and locked."
            }),
            &device,
        )
        .await;
    assert_eq!(spent["text"], "", "{spent}");
    let fresh = app
        .post(
            "session/command-recall",
            json!({
                "session_id": "d15-team-6-day2",
                "command": "cargo quartz nightly",
                "error_tail": "The quartz latch failed because the nightly cache was stale and locked."
            }),
            &device,
        )
        .await;
    assert!(
        fresh["text"].as_str().unwrap_or("").contains(warning),
        "{fresh}"
    );
    app.finish().await;
}

/// D16-CUR-1. A missing file stays on the stale list across days, then the same id clears.
#[tokio::test]
async fn d16_cur_1_missing_file_clears_on_the_same_id() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("cur1").await;
    let device = app.device(&admin, "laptop").await;
    let project = project(&app, &device).await;
    let id = app
        .save(
            &device,
            json!({
                "kind": "fact",
                "scope": "project",
                "title": "Journey quartz file",
                "summary": "Journey quartz file cites a path the checkout can lose.",
                "reason": "The file check needs a cited path.",
                "fields": {"source": "the journey note"},
                "context": {
                    "project_id": project,
                    "repository": "local:e2e-journey",
                    "branch": "main",
                    "files": ["src/quartz.rs"]
                }
            }),
        )
        .await;
    app.post(
        "session/repo-state",
        json!({"project_id": project, "branch": "main", "files_missing": ["src/quartz.rs"]}),
        &device,
    )
    .await;
    for day in 1..=2 {
        sqlx::query(
            "UPDATE memories SET updated_at = updated_at - $1 * interval '1 day' WHERE memory_id = $2",
        )
        .bind(day)
        .bind(&id)
        .execute(app.db.store.pool())
        .await
        .unwrap();
        let page = app.get("console/memories?status=stale", &admin).await;
        let row = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == id)
            .unwrap_or_else(|| panic!("day {day}: {page}"));
        assert_eq!(row["stale_cause"], "missing", "{row}");
    }
    app.post(
        "session/repo-state",
        json!({"project_id": project, "branch": "main", "files_present": ["src/quartz.rs"]}),
        &device,
    )
    .await;
    let back = app.get(&format!("memories/{id}"), &admin).await;
    assert_eq!(back["id"], id, "{back}");
    assert!(back["stale_cause"].is_null(), "{back}");
    let page = app.get("console/memories?status=stale", &admin).await;
    assert!(
        !page["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == id),
        "{page}"
    );
    app.finish().await;
}

/// D16-CUR-2. Two wrong votes label the row. One of those people voting helpful clears it.
#[tokio::test]
async fn d16_cur_2_one_withdrawal_clears_the_feedback_label() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("cur2-admin").await;
    let owner_web = app.member(&admin, "cur2-owner").await;
    let first_web = app.member(&admin, "cur2-first").await;
    let second_web = app.member(&admin, "cur2-second").await;
    let owner = app.device(&owner_web, "owner").await;
    let first = app.device(&first_web, "first").await;
    let second = app.device(&second_web, "second").await;
    let project = project(&app, &owner).await;
    for token in [&first, &second] {
        app.post(
            "projects/init",
            json!({"project_id": project, "repository": "local:e2e-journey"}),
            token,
        )
        .await;
    }
    let id = app
        .save(
            &owner,
            json!({
                "kind": "fact",
                "scope": "project",
                "title": "Journey vote threshold",
                "summary": "Journey vote threshold needs two current wrong votes.",
                "reason": "The label follows the distinct current voters.",
                "context": {"project_id": project, "repository": "local:e2e-journey", "branch": "main"}
            }),
        )
        .await;
    app.post("feedback", json!({"id": id, "vote": "wrong"}), &first)
        .await;
    let vote = app
        .post("feedback", json!({"id": id, "vote": "wrong"}), &second)
        .await;
    assert_eq!(vote["stale_cause"], "feedback", "{vote}");
    let labelled = app.get("console/memories?status=stale", &owner_web).await;
    assert!(
        labelled["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == id && item["stale_cause"] == "feedback"),
        "{labelled}"
    );
    let withdrawn = app
        .post("feedback", json!({"id": id, "vote": "helpful"}), &first)
        .await;
    println!("D16-CUR-2 after withdrawal {withdrawn}");
    assert!(withdrawn["stale_cause"].is_null(), "{withdrawn}");
    let page = app.get("console/memories?status=stale", &owner_web).await;
    assert!(
        !page["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == id),
        "{page}"
    );
    app.finish().await;
}

/// D16-CUR-8. A merged project rule stays on the next day's brief. The handoff stays on its branch.
#[tokio::test]
async fn d16_cur_8_promoted_rule_outlives_the_branch_handoff() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("cur8").await;
    let device = app.device(&admin, "laptop").await;
    let person = app.get("auth/me", &admin).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let project = project(&app, &device).await;
    let rule = "Journey promoted quartz rule";
    let handoff = "Journey feature handoff";
    app.save(
        &device,
        json!({
            "kind": "rule",
            "scope": "project",
            "title": rule,
            "summary": "Journey promoted quartz rule survives the merge.",
            "reason": "The review kept this rule for every branch.",
            "context": {
                "project_id": project,
                "repository": "local:e2e-journey",
                "branch": "feat",
                "files": ["src/quartz.rs"]
            }
        }),
    )
    .await;
    sqlx::query(
        "INSERT INTO memories (
            memory_id, owner_id, project_id, scope, kind, title, summary, reason,
            evidence_hash, identity_hash, repo, repo_branch, origin
         ) VALUES (
            'mem_hand_feat', $1, $2, 'personal', 'handoff', $3,
            'The feature checkout handoff stays on that branch.',
            'Distilled from the feature checkout.',
            'eh', 'ih', 'local:e2e-journey', 'feat', 'system'
         )",
    )
    .bind(&person)
    .bind(&project)
    .bind(handoff)
    .execute(app.db.store.pool())
    .await
    .unwrap();
    let report = app
        .post(
            "session/repo-state",
            json!({
                "project_id": project,
                "branch": "main",
                "merged_branches": ["feat"]
            }),
            &device,
        )
        .await;
    assert!(report["promoted"].as_u64().unwrap_or(0) >= 1, "{report}");
    sqlx::query(
        "UPDATE memories SET created_at = created_at - interval '1 day', updated_at = updated_at - interval '1 day'
          WHERE project_id = $1 OR memory_id = 'mem_hand_feat'",
    )
    .bind(&project)
    .execute(app.db.store.pool())
    .await
    .unwrap();
    let brief = |session: &str, branch: &str| {
        let app = &app;
        let device = device.clone();
        let project = project.clone();
        let session = session.to_owned();
        let branch = branch.to_owned();
        async move {
            app.post(
                "session/brief",
                json!({
                    "session_id": session,
                    "context": {
                        "project_id": project,
                        "repository": "local:e2e-journey",
                        "branch": branch
                    }
                }),
                &device,
            )
            .await
        }
    };
    let on_main = brief("d16-cur-8-main", "main").await;
    let main_text = on_main["brief"].as_str().unwrap_or("");
    assert!(main_text.contains(rule), "{on_main}");
    assert!(!main_text.contains(handoff), "{on_main}");
    let on_feat = brief("d16-cur-8-feat", "feat").await;
    let feat_text = on_feat["brief"].as_str().unwrap_or("");
    assert!(feat_text.contains(rule), "{on_feat}");
    println!(
        "D16-CUR-8 old_checkout_handoff_present={}",
        feat_text.contains(handoff)
    );
    app.finish().await;
}

/// D16-CUR-9. Dismissing a suggestion does not publish a skill. Immediate reload stays empty.
#[tokio::test]
async fn d16_cur_9_dismissed_suggestion_is_not_published() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("cur9").await;
    let device = app.device(&admin, "laptop").await;
    let id = app
        .save(
            &device,
            json!({
                "kind": "procedure",
                "scope": "personal",
                "title": "Journey quartz procedure",
                "summary": "Journey quartz procedure is ready to become a skill.",
                "reason": "The suggestion needs repeated use.",
                "fields": {"steps": ["Clear the cache", "Run the nightly check"]}
            }),
        )
        .await;
    sqlx::query(
        "INSERT INTO usage (memory_id, fetched) VALUES ($1, 5)
         ON CONFLICT (memory_id) DO UPDATE SET fetched = 5",
    )
    .bind(&id)
    .execute(app.db.store.pool())
    .await
    .unwrap();
    let before = app.get("skills/suggestions", &admin).await;
    assert!(before.to_string().contains(&id), "{before}");
    app.post(
        &format!("skills/suggestions/{id}/dismiss"),
        json!({}),
        &admin,
    )
    .await;
    let after = app.get("skills/suggestions", &admin).await;
    assert!(!after.to_string().contains(&id), "{after}");
    let skills = app.get("skills", &admin).await;
    assert!(
        !skills.to_string().contains("Journey quartz procedure"),
        "{skills}"
    );
    let again = app.get("skills/suggestions", &admin).await;
    println!(
        "D16-CUR-9 reappearance={}",
        if again.to_string().contains(&id) {
            "present"
        } else {
            "absent"
        }
    );
    assert!(!again.to_string().contains(&id), "{again}");
    app.finish().await;
}

/// D18-WEB-3. The stale filter keeps the missing memory, and its sheet names the cause.
#[tokio::test]
async fn d18_web_3_stale_filter_keeps_the_missing_memory() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("web3").await;
    let device = app.device(&admin, "laptop").await;
    let project = project(&app, &device).await;
    let id = app
        .save(
            &device,
            json!({
                "kind": "fact",
                "scope": "project",
                "title": "Journey missing sheet",
                "summary": "Journey missing sheet cites a file that is gone.",
                "reason": "The sheet needs a missing cause.",
                "fields": {"source": "the journey note"},
                "context": {
                    "project_id": project,
                    "repository": "local:e2e-journey",
                    "branch": "main",
                    "files": ["src/missing.rs"]
                }
            }),
        )
        .await;
    app.post(
        "session/repo-state",
        json!({"project_id": project, "branch": "main", "files_missing": ["src/missing.rs"]}),
        &device,
    )
    .await;
    let page = app.get("console/memories?status=stale", &admin).await;
    assert!(
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == id),
        "{page}"
    );
    let sheet = app.get(&format!("memories/{id}"), &admin).await;
    assert_eq!(sheet["stale_cause"], "missing", "{sheet}");
    assert!(
        sheet["missing_entities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "src/missing.rs"),
        "{sheet}"
    );
    let reloaded = app.get("console/memories?status=stale", &admin).await;
    assert!(
        reloaded["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == id),
        "{reloaded}"
    );
    app.finish().await;
}

/// D18-WEB-4. The superseding sheet's lineage matches the detail endpoint.
#[tokio::test]
async fn d18_web_4_lineage_matches_the_detail() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("web4").await;
    let device = app.device(&admin, "laptop").await;
    let earlier = app
        .save(
            &device,
            json!({
                "kind": "fact",
                "scope": "personal",
                "title": "Journey lineage predecessor",
                "summary": "Journey lineage predecessor is the older claim.",
                "reason": "The sheet follows this link."
            }),
        )
        .await;
    let later = app
        .save(
            &device,
            json!({
                "kind": "fact",
                "scope": "personal",
                "title": "Journey lineage successor",
                "summary": "Journey lineage successor replaces the older claim.",
                "reason": "The sheet follows this link.",
                "supersedes": earlier
            }),
        )
        .await;
    let sheet = app.get(&format!("memories/{later}"), &admin).await;
    let links = sheet["links"].to_string();
    assert!(
        sheet["origin"].is_string() || sheet.get("origin").is_some(),
        "{sheet}"
    );
    assert!(sheet.get("usage").is_some(), "{sheet}");
    assert!(links.contains(&earlier), "{sheet}");
    app.finish().await;
}

/// D18-WEB-5. A saved session instruction arrives on the next brief.
#[tokio::test]
async fn d18_web_5_saved_instruction_arrives_on_the_next_brief() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("web5").await;
    let device = app.device(&admin, "laptop").await;
    let project = project(&app, &device).await;
    let text = "Keep the quartz latch note in the journey session.";
    app.post(
        &format!("projects/{project}/agent-instructions"),
        json!({"session_instruction": text}),
        &admin,
    )
    .await;
    let brief = app
        .post(
            "session/brief",
            json!({
                "session_id": "d18-web-5-day2",
                "context": {"project_id": project, "repository": "local:e2e-journey", "branch": "main"}
            }),
            &device,
        )
        .await;
    let instruction = brief["instructions"]["session_instruction"]
        .as_str()
        .unwrap_or("");
    assert!(instruction.contains(text), "{brief}");
    app.finish().await;
}

/// D18-WEB-7. Apply after the secret is already gone resolves and keeps the new summary.
#[tokio::test]
async fn d18_web_7_apply_after_the_secret_is_gone_keeps_the_summary() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("web7").await;
    let device = app.device(&admin, "laptop").await;
    let id = app
        .save(
            &device,
            json!({
                "kind": "fact",
                "scope": "personal",
                "title": "Journey secret fixture",
                "summary": "A useful fact for this test",
                "reason": "Verified test evidence"
            }),
        )
        .await;
    sqlx::query("UPDATE memories SET summary = 'password=bad-secret-value' WHERE memory_id = $1")
        .bind(&id)
        .execute(app.db.store.pool())
        .await
        .unwrap();
    app.db.store.fixes_nightly(true, "0.1.16").await.unwrap();
    let (fix, fingerprint): (String, String) = sqlx::query_as(
        "SELECT fix_id, fingerprint FROM fixes WHERE detector = 'F9' AND subject_id = $1 AND status = 'pending'",
    )
    .bind(&id)
    .fetch_one(app.db.store.pool())
    .await
    .unwrap();
    let cleaned = "No secret remains in the journey summary.";
    sqlx::query("UPDATE memories SET summary = $2 WHERE memory_id = $1")
        .bind(&id)
        .bind(cleaned)
        .execute(app.db.store.pool())
        .await
        .unwrap();
    let result = app
        .post(
            &format!("admin/fixes/{fix}/apply"),
            json!({"fingerprint": fingerprint}),
            &admin,
        )
        .await;
    assert_eq!(result["status"], "resolved", "{result}");
    let summary: String = sqlx::query_scalar("SELECT summary FROM memories WHERE memory_id = $1")
        .bind(&id)
        .fetch_one(app.db.store.pool())
        .await
        .unwrap();
    assert_eq!(summary, cleaned);
    app.finish().await;
}

/// D18-WEB-9. A dry-run import creates nothing. The rows appear only after commit.
#[tokio::test]
async fn d18_web_9_dry_run_import_creates_nothing_until_commit() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("web9-admin").await;
    let source = app.member(&admin, "web9-source").await;
    let fresh = app.member(&admin, "web9-fresh").await;
    let device = app.device(&source, "laptop").await;
    app.save(
        &device,
        json!({
            "kind": "fact",
            "scope": "personal",
            "title": "Journey export quartz",
            "summary": "Journey export quartz is the row the dry run must not create.",
            "reason": "The import preview is not a write."
        }),
    )
    .await;
    let (_status, _headers, bytes) = app
        .send_raw("GET", "memories/export", Value::Null, Some(&source), &[])
        .await;
    let export: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(export["version"], 1, "{export}");
    let preview = app
        .post("memories/import?dry_run=1", export.clone(), &fresh)
        .await;
    assert_eq!(preview["new"], 1, "{preview}");
    let empty = app.get("memories", &fresh).await;
    assert_eq!(empty.as_array().unwrap().len(), 0, "{empty}");
    let committed = app.post("memories/import", export, &fresh).await;
    assert_eq!(committed["new"], 1, "{committed}");
    let listed = app.get("console/memories", &fresh).await;
    assert!(
        listed.to_string().contains("Journey export quartz"),
        "{listed}"
    );
    app.finish().await;
}

/// D18-WEB-10. Colon-bearing endpoint ids stay two edges.
#[tokio::test]
async fn d18_web_10_colon_ids_stay_distinct_edges() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("web10").await;
    let person = app.get("auth/me", &admin).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    for (id, title) in [
        ("a", "Journey edge a"),
        ("b:causes:c", "Journey edge bc"),
        ("a:relates:b", "Journey edge ab"),
        ("c", "Journey edge c"),
    ] {
        sqlx::query(
            "INSERT INTO memories (memory_id, owner_id, scope, kind, title, summary, evidence_hash, identity_hash)
             VALUES ($1, $2, 'personal', 'fact', $3, $4, $5, $5)",
        )
        .bind(id)
        .bind(&person)
        .bind(title)
        .bind(format!("{title} is a graph endpoint."))
        .bind(format!("hash-{id}"))
        .execute(app.db.store.pool())
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO links (source_id, target_id, relation, origin) VALUES
         ('a', 'b:causes:c', 'relates', 'agent'),
         ('a:relates:b', 'c', 'causes', 'agent')",
    )
    .execute(app.db.store.pool())
    .await
    .unwrap();
    let graph = app.get("graph", &admin).await;
    let edges = graph["edges"].as_array().unwrap();
    let has = |source: &str, relation: &str, target: &str| {
        edges.iter().any(|edge| {
            edge["source_id"] == source
                && edge["relation"] == relation
                && edge["target_id"] == target
        })
    };
    assert!(has("a", "relates", "b:causes:c"), "{graph}");
    assert!(has("a:relates:b", "causes", "c"), "{graph}");
    assert_eq!(edges.len(), 2, "{graph}");
    app.finish().await;
}
