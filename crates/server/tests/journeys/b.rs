//! Batch B journeys: upgrade, a model-off search, and a pile of devices.
//! D11-UP-7 stays on `instructions.rs::an_older_hook_is_told_to_ask_for_cairn_update`.

use super::common::{App, PASSWORD};
use super::require_db;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use cairn_server::{AppState, router};
use cairn_store::Store;
use serde_json::{Value, json};
use tower::ServiceExt;

struct Upgraded {
    store: Store,
    router: Router,
    schema: String,
    web: String,
    device: String,
}

/// `(id, kind, title, status, cause)` rows inserted at 0034, then migrated.
async fn upgraded_with(
    tag: &str,
    rows: &[(&str, &str, &str, &str, Option<&str>)],
) -> Option<Upgraded> {
    let url = std::env::var("CAIRN_TEST_DATABASE_URL").ok()?;
    let schema = format!(
        "t_{tag}_{}",
        &cairn_core::id::sha256_hex(&[&cairn_core::id::new_id("t")])[..12]
    );
    let store = Store::connect(&url, &schema).await.expect("connect");
    for sql in [
        format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
        format!("CREATE SCHEMA {schema}"),
    ] {
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
    }
    let mut tx = store.pool().begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(0x6361_6972_i64)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS vector SCHEMA public")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations");
    let mut files: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".sql") && name.as_str() < "0035")
        .collect();
    files.sort();
    assert_eq!(files.len(), 34, "{files:?}");
    for file in &files {
        let sql = std::fs::read_to_string(dir.join(file)).unwrap();
        sqlx::raw_sql(&sql).execute(store.pool()).await.unwrap();
        sqlx::query("INSERT INTO schema_version (version) VALUES ($1)")
            .bind(file.trim_end_matches(".sql"))
            .execute(store.pool())
            .await
            .unwrap();
    }
    let hash = cairn_core::account::hash_password(PASSWORD).unwrap();
    sqlx::query(
        "INSERT INTO accounts (person_id, email, password_hash, is_admin)
         VALUES ('p', 'legacy-upgrade@example.test', $1, true)",
    )
    .bind(&hash)
    .execute(store.pool())
    .await
    .unwrap();
    for (id, kind, title, status, cause) in rows {
        sqlx::query(
            "INSERT INTO memories (
                memory_id, owner_id, scope, kind, title, summary, evidence_hash, identity_hash,
                status, stale_cause
             ) VALUES ($1, 'p', 'personal', $2, $3, $4, $5, $5, $6, $7)",
        )
        .bind(id)
        .bind(kind)
        .bind(title)
        .bind(format!("Summary for {id} stays put through the upgrade."))
        .bind(format!("hash-{id}"))
        .bind(status)
        .bind(cause)
        .execute(store.pool())
        .await
        .unwrap();
    }
    store.migrate().await.expect("0035");
    let state = AppState::new(store.clone(), None);
    let router = router(state);
    let mut upgraded = Upgraded {
        store,
        router,
        schema,
        web: String::new(),
        device: String::new(),
    };
    let login = upgraded
        .ok(
            "POST",
            "auth/login",
            json!({"email": "legacy-upgrade@example.test", "password": PASSWORD}),
            None,
        )
        .await;
    upgraded.web = login["token"].as_str().unwrap().to_owned();
    let web = upgraded.web.clone();
    let registered = upgraded
        .ok(
            "POST",
            "devices/register",
            json!({"name": "legacy-laptop"}),
            Some(&web),
        )
        .await;
    upgraded.device = registered["token"].as_str().unwrap().to_owned();
    Some(upgraded)
}

impl Upgraded {
    async fn send(
        &self,
        method: &str,
        path: &str,
        body: Value,
        token: Option<&str>,
    ) -> (u16, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(format!("/cairn-memory/{path}"))
            .header("content-type", "application/json");
        if let Some(token) = token {
            builder = builder.header("authorization", format!("Bearer {token}"));
        }
        let response = self
            .router
            .clone()
            .oneshot(builder.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, value)
    }

    async fn ok(&self, method: &str, path: &str, body: Value, token: Option<&str>) -> Value {
        let (status, body) = self.send(method, path, body, token).await;
        assert!(
            (200..300).contains(&status),
            "{method} {path}: {status} {body}"
        );
        body
    }

    async fn finish(self) {
        let schema = self.schema;
        sqlx::raw_sql(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
            .execute(self.store.pool())
            .await
            .unwrap();
        self.store.pool().close().await;
    }
}

fn causes(page: &Value) -> Vec<(String, String)> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["id"].as_str().unwrap().to_owned(),
                item["stale_cause"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect()
}

/// D11-UP-4. After 0035, both labelled rows are on the stale filter with their original causes.
#[tokio::test]
async fn d11_up_4_migrated_stale_rows_keep_their_causes() {
    require_db();
    let Some(app) = upgraded_with(
        "up4",
        &[
            (
                "m_fb",
                "fact",
                "Feedback quartz cause",
                "stale",
                Some("feedback"),
            ),
            (
                "m_ms",
                "fact",
                "Missing quartz cause",
                "stale",
                Some("missing"),
            ),
        ],
    )
    .await
    else {
        return;
    };
    let page = app
        .ok(
            "GET",
            "console/memories?status=stale",
            Value::Null,
            Some(&app.web),
        )
        .await;
    let mut got = causes(&page);
    got.sort();
    assert_eq!(
        got,
        vec![
            ("m_fb".to_owned(), "feedback".to_owned()),
            ("m_ms".to_owned(), "missing".to_owned()),
        ],
        "{page}"
    );
    app.finish().await;
}

/// D11-UP-5. A legacy preference keeps its id and kind, and the prompt still names it.
#[tokio::test]
async fn d11_up_5_legacy_preference_keeps_its_id() {
    require_db();
    let Some(app) = upgraded_with(
        "up5",
        &[("m_pref", "preference", "Quartzsol keeper", "active", None)],
    )
    .await
    else {
        return;
    };
    let got = app
        .ok(
            "POST",
            "get",
            json!({"ids": ["m_pref"], "detail": true}),
            Some(&app.device),
        )
        .await;
    assert_eq!(got["memories"][0]["id"], "m_pref", "{got}");
    assert_eq!(got["memories"][0]["kind"], "preference", "{got}");
    sqlx::query(
        "INSERT INTO entities (memory_id, kind, name) VALUES ('m_pref', 'term', 'quartzsol')",
    )
    .execute(app.store.pool())
    .await
    .unwrap();
    // The route stops at 750ms and reports no note. Parallel migrations on this
    // database made that deadline miss a hit that was already stored (769ms).
    let (text, _) = app
        .store
        .prompt_recall(
            "p",
            "d11-up-5",
            cairn_core::capture::WorkContext::default(),
            "Please run this with quartzsol",
            None,
        )
        .await
        .unwrap();
    assert!(
        text.to_ascii_lowercase().contains("quartzsol") || text.contains("m_pref"),
        "{text}"
    );
    let still = app
        .ok("POST", "get", json!({"ids": ["m_pref"]}), Some(&app.device))
        .await;
    assert_eq!(still["memories"][0]["kind"], "preference", "{still}");
    app.finish().await;
}

/// D11-UP-6. An admin rewrite without a reason still returns the legacy note.
#[tokio::test]
async fn d11_up_6_legacy_note_survives_a_reasonless_rewrite() {
    require_db();
    let Some(app) = upgraded_with(
        "up6",
        &[("m_note", "note", "Migration review note", "active", None)],
    )
    .await
    else {
        return;
    };
    let rewritten = app
        .ok(
            "POST",
            "admin/memories/m_note/rewrite",
            json!({
                "title": "Migration review note",
                "summary": "Summary for m_note stays put through the upgrade.",
                "reason": ""
            }),
            Some(&app.web),
        )
        .await;
    let id = rewritten["memory_id"].as_str().unwrap();
    let got = app
        .ok(
            "POST",
            "get",
            json!({"ids": [id], "detail": true}),
            Some(&app.device),
        )
        .await;
    assert_eq!(got["memories"][0]["kind"], "note", "{got}");
    assert_eq!(
        got["memories"][0]["summary"], "Summary for m_note stays put through the upgrade.",
        "{got}"
    );
    app.finish().await;
}

/// D11-UP-8. A check-in at the server version is recorded on that device. F5 targets only an older one.
/// Dashboard rendering is whatever `GET devices` returns for that id.
#[tokio::test]
async fn d11_up_8_check_in_versions_match_fixes_by_device() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("up8").await;
    let current = app.device(&admin, "sixteen").await;
    let older = app.device(&admin, "ancient").await;
    let devices = app.get("devices", &admin).await;
    let id_of = |name: &str| {
        devices
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == name)
            .unwrap()["device_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let sixteen = id_of("sixteen");
    let ancient = id_of("ancient");
    let check_in = |token: &str, session: &str, agent: &str| {
        let app = &app;
        let token = token.to_owned();
        let session = session.to_owned();
        let agent = agent.to_owned();
        async move {
            app.send_with(
                "POST",
                "session/brief",
                json!({"session_id": session, "context": {}}),
                Some(&token),
                &[("user-agent", &agent)],
            )
            .await
        }
    };
    let server = cairn_server::VERSION;
    let current_agent = format!("cairn/{server} (claude; hook)");
    check_in(&current, "d11-up-8-current", &current_agent).await;
    check_in(&older, "d11-up-8-old", "cairn/0.0.1 (claude; hook)").await;
    app.db.store.fixes_nightly(false, server).await.unwrap();
    let fixes = app.get("admin/fixes?detector=F5", &admin).await;
    let f5: Vec<String> = fixes
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["detector"] == "F5")
        .map(|row| row["device_id"].as_str().unwrap_or("").to_owned())
        .collect();
    let listed = app.get("devices", &admin).await;
    let by_id = |id: &str| {
        listed
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["device_id"] == id)
            .unwrap()
            .clone()
    };
    let current_row = by_id(&sixteen);
    let old_row = by_id(&ancient);
    assert_eq!(current_row["client_version"], server, "{current_row}");
    assert_eq!(old_row["client_version"], "0.0.1", "{old_row}");
    assert!(f5.contains(&ancient), "F5 devices {f5:?}");
    assert!(
        !f5.contains(&sixteen),
        "{server} equals the server, so it is not an F5 target: {f5:?}"
    );
    println!(
        "D11-UP-8 dashboard sixteen health={} reason={} ancient health={} reason={} f5={f5:?}",
        current_row["health"],
        current_row["health_reason"],
        old_row["health"],
        old_row["health_reason"]
    );
    app.finish().await;
}

/// D12-OFF-8. No embedding model: lexical hits and the semantic flag are separate.
#[tokio::test]
async fn d12_off_8_lexical_search_without_a_model() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("off8").await;
    let device = app.device(&admin, "laptop").await;
    let health = app.get("health", &admin).await;
    assert_eq!(health["semantic_search"], "disabled", "{health}");
    let id = app
        .save(
            &device,
            json!({
                "kind": "fact",
                "scope": "personal",
                "title": "Zqxvort latch token",
                "summary": "The zqxvort latch token is the lexical needle.",
                "reason": "The search has to find this exact token."
            }),
        )
        .await;
    let hits = app
        .post("search", json!({"query": "zqxvort"}), &device)
        .await;
    let ids: Vec<&str> = hits["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    assert_eq!(ids, vec![id.as_str()], "{hits}");
    let other = app
        .post("search", json!({"query": "unrelated marigold"}), &device)
        .await;
    let other_ids: Vec<&str> = other["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    assert!(!other_ids.contains(&id.as_str()), "{other}");
    println!(
        "D12-OFF-8 lexical_hits={} semantic_status={}",
        ids.len(),
        health["semantic_search"]
    );
    app.finish().await;
}

/// D15-TEAM-4. Revoking the middle device leaves the other registrations and the web session.
#[tokio::test]
async fn d15_team_4_one_revoked_device_keeps_the_web_session() {
    require_db();
    let Some(app) = App::new().await else { return };
    let admin = app.admin("team4").await;
    let mut ids = Vec::new();
    for index in 0..40 {
        let registered = app
            .post(
                "devices/register",
                json!({"name": format!("desk-{index:02}")}),
                &admin,
            )
            .await;
        ids.push(
            registered["device"]["device_id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    let middle = ids[20].clone();
    app.post("devices/revoke", json!({"device_id": middle}), &admin)
        .await;
    let listed = app.get("devices", &admin).await;
    let rows = listed.as_array().unwrap();
    assert_eq!(rows.len(), 40, "{listed}");
    let revoked: Vec<_> = rows
        .iter()
        .filter(|row| row["status"] == "revoked")
        .map(|row| row["device_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(revoked, vec![middle]);
    let me = app.get("auth/me", &admin).await;
    assert!(me["email"].as_str().unwrap().contains("team4"), "{me}");
    app.finish().await;
}
