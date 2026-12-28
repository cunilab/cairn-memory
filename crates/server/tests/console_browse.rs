//! Console browse: literal search, numbered pages, and pin quotas.

mod common;
use common::App;
use serde_json::{Value, json};

fn rule(title: &str, summary: &str) -> Value {
    json!({
        "kind": "rule",
        "title": title,
        "summary": summary,
        "reason": "the test needs a reason that is long enough"
    })
}

fn ids(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn exact_search_is_literal_and_related_still_stems() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let member = app.member(&admin, "member").await;
    let device = app.device(&admin, "laptop").await;
    let member_device = app.device(&member, "member-laptop").await;

    let worker = app
        .save(
            &device,
            rule(
                "retry worker budget",
                "A singular worker budget stays stored.",
            ),
        )
        .await;
    let workers = app
        .save(
            &device,
            rule(
                "retry workers budget",
                "The plural form is a different phrase.",
            ),
        )
        .await;
    app.save(
        &device,
        json!({
            "kind": "fact",
            "title": "Percent stored literally",
            "summary": "The gauge reads 100% after deploy.",
            "reason": "operators asked for the raw figure",
            "fields": {"source": "the run book"}
        }),
    )
    .await;
    let cafe = app
        .save(
            &device,
            rule("Café menu item", "The café keeps its accent in the title."),
        )
        .await;
    app.save(
        &device,
        rule(
            "keep  two spaces",
            "Internal whitespace is part of the phrase.",
        ),
    )
    .await;
    let secret = app
        .save(
            &member_device,
            rule(
                "member private budget",
                "Only the member should see this note.",
            ),
        )
        .await;
    let forgotten = app
        .save(
            &device,
            rule(
                "forgotten budget phrase",
                "This one gets forgotten after the save.",
            ),
        )
        .await;
    app.post("forget", json!({"id": forgotten}), &admin).await;
    let steps = app
        .save(
            &device,
            json!({
                "kind": "procedure",
                "title": "Release steps stay separate",
                "summary": "Each step is its own field value.",
                "reason": "a joined string would be a false match",
                "fields": {"steps": ["alpha", "beta"], "when": "during release"}
            }),
        )
        .await;
    let detail = app
        .save(
            &device,
            json!({
                "kind": "fact",
                "scope": "personal",
                "title": "Detail only phrase holder",
                "summary": "The summary does not contain the marker.",
                "reason": "The marker is stored in detail so exact search can find it.",
                "detail": "needle lives in the detail field only"
            }),
        )
        .await;

    let exact = |q: &str| format!("console/memories?match=exact&q={}", urlencoding(q));
    let workers_page = app.get(&exact("retry workers budget"), &admin).await;
    assert_eq!(ids(&workers_page), vec![workers.clone()], "{workers_page}");
    assert_eq!(workers_page["items"][0]["matched"]["field"], "title");
    assert!(
        workers_page["items"][0]["matched"]["segments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|segment| segment["hit"] == true)
    );

    let stemmed = app
        .get(
            &format!(
                "console/memories?match=related&q={}",
                urlencoding("retry workers budget")
            ),
            &admin,
        )
        .await;
    let stemmed_ids = ids(&stemmed);
    assert!(
        stemmed_ids.contains(&worker),
        "related keeps the english stem: {stemmed}"
    );
    assert!(stemmed_ids.contains(&workers));

    let percent = app.get(&exact("%"), &admin).await;
    assert!(percent["total"].as_i64().unwrap() >= 1, "{percent}");
    assert!(
        percent["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["title"] == "Percent stored literally")
    );

    let accent = app.get(&exact("café"), &admin).await;
    assert_eq!(ids(&accent), vec![cafe], "{accent}");
    assert!(
        app.get(&exact("cafe"), &admin).await["total"]
            .as_i64()
            .unwrap()
            == 0
    );

    let spaces = app.get(&exact("  two"), &admin).await;
    assert_eq!(spaces["items"][0]["title"], "keep  two spaces");
    assert_eq!(
        app.get(&exact("keep two"), &admin).await["total"]
            .as_i64()
            .unwrap(),
        0
    );

    let joined = app.get(&exact("alphabeta"), &admin).await;
    assert_eq!(joined["total"].as_i64().unwrap(), 0, "{joined}");
    let step = app.get(&exact("beta"), &admin).await;
    assert_eq!(ids(&step), vec![steps], "{step}");
    assert_eq!(step["items"][0]["matched"]["label"], "Steps");

    let in_detail = app.get(&exact("needle lives"), &admin).await;
    assert_eq!(ids(&in_detail), vec![detail], "{in_detail}");
    assert_eq!(in_detail["items"][0]["matched"]["field"], "detail");
    assert!(
        in_detail["items"][0].get("detail").is_none(),
        "list rows omit full detail"
    );

    let stop = app.get(&exact("the"), &admin).await;
    assert!(
        stop["total"].as_i64().unwrap() >= 1,
        "exact keeps stop words: {stop}"
    );

    let admin_ids = ids(&app.get("console/memories?pageSize=100", &admin).await);
    assert!(
        !admin_ids.contains(&secret),
        "a personal memory stays with its owner"
    );
    assert!(!admin_ids.contains(&forgotten));
    let member_ids = ids(&app.get("console/memories?pageSize=100", &member).await);
    assert!(member_ids.contains(&secret));
    assert!(!member_ids.contains(&worker));
    let forgotten_page = app.get("console/memories?status=forgotten", &admin).await;
    assert_eq!(ids(&forgotten_page), vec![forgotten]);
    assert_eq!(
        app.get("console/memories?status=forgotten", &member).await["total"]
            .as_i64()
            .unwrap(),
        0
    );

    let (status, body) = app
        .send(
            "GET",
            "console/memories?pageSize=10",
            json!(null),
            Some(&admin),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    let (status, _) = app
        .send("GET", "console/memories?page=0", json!(null), Some(&admin))
        .await;
    assert_eq!(status, 400);
    let (status, _) = app
        .send(
            "GET",
            "console/memories?sort=title",
            json!(null),
            Some(&admin),
        )
        .await;
    assert_eq!(status, 400);
    let (status, _) = app
        .send(
            "GET",
            "console/memories?match=fuzzy",
            json!(null),
            Some(&admin),
        )
        .await;
    assert_eq!(status, 400);
    let (status, body) = app
        .send("GET", "console/memories", json!(null), Some(&device))
        .await;
    assert_eq!(status, 401, "{body}");
    assert_eq!(body["code"], "session_required");

    app.finish().await;
}

#[tokio::test]
async fn pages_cover_the_filtered_set_once() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let mut saved = Vec::new();
    for n in 0..30 {
        saved.push(
            app.save(
                &device,
                rule(
                    &format!("Paged memory number {n:02} rule"),
                    &format!("Summary for paged memory number {n:02} only."),
                ),
            )
            .await,
        );
    }
    let older = &saved[0];
    let newer = &saved[1];
    sql(
        &app,
        &format!("UPDATE memories SET title = 'Exact title phrase' WHERE memory_id = '{older}'"),
    )
    .await;
    sql(
        &app,
        &format!("UPDATE memories SET summary = 'mentions Exact title phrase inside', updated_at = now() WHERE memory_id = '{newer}'"),
    )
    .await;
    sql(
        &app,
        &format!(
            "UPDATE memories SET updated_at = now() - interval '2 days' WHERE memory_id = '{older}'"
        ),
    )
    .await;

    let first = app.get("console/memories?page=1&pageSize=25", &admin).await;
    let second = app.get("console/memories?page=2&pageSize=25", &admin).await;
    assert_eq!(first["total"].as_i64().unwrap(), 30);
    assert_eq!(first["page"].as_i64().unwrap(), 1);
    assert_eq!(first["page_size"].as_i64().unwrap(), 25);
    assert_eq!(ids(&first).len(), 25);
    assert_eq!(ids(&second).len(), 5);
    assert_eq!(second["page"].as_i64().unwrap(), 2);
    let mut all = ids(&first);
    all.extend(ids(&second));
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 30);

    let clamped = app.get("console/memories?page=9&pageSize=25", &admin).await;
    assert_eq!(clamped["page"].as_i64().unwrap(), 2);
    assert_eq!(ids(&clamped), ids(&second));

    let ordered = app
        .get(
            &format!(
                "console/memories?match=exact&q={}",
                urlencoding("Exact title phrase")
            ),
            &admin,
        )
        .await;
    assert_eq!(
        ordered["items"][0]["id"], *older,
        "exact title leads: {ordered}"
    );
    assert_eq!(ordered["total"].as_i64().unwrap(), 2);

    app.finish().await;
}

#[tokio::test]
async fn pinned_tab_reports_quotas_without_changing_filters() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let member = app.member(&admin, "member").await;
    let device = app.device(&admin, "laptop").await;
    let member_device = app.device(&member, "member-laptop").await;
    let project = app.project(&device, "github.com/acme/widgets").await;
    app.post(
        "projects/init",
        json!({"project_id": project, "repository": "x"}),
        &member_device,
    )
    .await;

    let personal_a = app
        .save(
            &device,
            rule(
                "Personal pin alpha rule",
                "First personal pin for the quota.",
            ),
        )
        .await;
    let personal_b = app
        .save(
            &device,
            rule(
                "Personal pin bravo rule",
                "Second personal pin for the quota.",
            ),
        )
        .await;
    let project_pin = app
        .save(
            &device,
            json!({
                "kind": "rule",
                "title": "Project pin cache rule",
                "summary": "Shared with the project members.",
                "reason": "the team needs this one pinned",
                "context": {"project_id": project, "repository": "github.com/acme/widgets", "branch": "main"}
            }),
        )
        .await;
    let fact = app
        .save(
            &device,
            json!({
                "kind": "fact",
                "title": "Unpinned fact stays out",
                "summary": "This fact is not pinned.",
                "reason": "it only checks the pinned filter",
                "fields": {"source": "notes"}
            }),
        )
        .await;
    for id in [&personal_a, &personal_b, &project_pin] {
        app.post(
            &format!("memories/{id}/pin"),
            json!({"pinned": true}),
            &admin,
        )
        .await;
    }
    sql(&app, &format!("UPDATE memories SET pinned_at = now() - interval '1 hour' WHERE memory_id = '{personal_a}'")).await;
    sql(
        &app,
        &format!("UPDATE memories SET status = 'superseded' WHERE memory_id = '{personal_b}'"),
    )
    .await;

    let pinned = app
        .get("console/memories?pinned=true&pageSize=25", &admin)
        .await;
    assert_eq!(
        ids(&pinned),
        vec![personal_a.clone(), personal_b.clone(), project_pin.clone()],
        "{pinned}"
    );
    assert!(!ids(&pinned).contains(&fact));
    let quotas = pinned["quotas"].as_array().unwrap();
    assert_eq!(quotas[0]["name"], "Personal");
    assert_eq!(quotas[0]["used"].as_i64().unwrap(), 2);
    assert_eq!(quotas[0]["limit"].as_i64().unwrap(), 3);
    let project_quota = quotas
        .iter()
        .find(|quota| quota["project_id"] == project)
        .unwrap();
    assert_eq!(project_quota["used"].as_i64().unwrap(), 1);
    assert_eq!(project_quota["limit"].as_i64().unwrap(), 4);

    let narrowed = app
        .get("console/memories?pinned=true&kind=fact", &admin)
        .await;
    assert!(ids(&narrowed).is_empty(), "{narrowed}");
    assert_eq!(
        narrowed["quotas"][0]["used"].as_i64().unwrap(),
        2,
        "filters do not shrink the quota"
    );

    let seen = app.get("console/memories?pinned=true", &member).await;
    assert_eq!(ids(&seen), vec![project_pin.clone()], "{seen}");
    assert_eq!(seen["items"][0]["owner_is_me"], false);
    let (status, _) = app
        .send(
            "POST",
            &format!("memories/{project_pin}/pin"),
            json!({"pinned": false}),
            Some(&member),
        )
        .await;
    assert_eq!(status, 404);

    app.post(&format!("projects/{project}/archive"), json!({}), &admin)
        .await;
    let (status, body) = app
        .send(
            "POST",
            &format!("memories/{project_pin}/pin"),
            json!({"pinned": false}),
            Some(&admin),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    let still = app
        .get(
            &format!("console/memories?pinned=true&projectId={project}"),
            &admin,
        )
        .await;
    assert_eq!(
        ids(&still),
        vec![project_pin],
        "archived pins stay explainable: {still}"
    );
    assert_eq!(still["quotas"][0]["limit"].as_i64().unwrap(), 4);

    app.finish().await;
}

#[tokio::test]
async fn test_project_memory_is_listed_with_other_memories() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let project = app
        .post(
            "projects/init",
            json!({"repository": "github.com/acme/e2e-list", "name": "E2E List"}),
            &device,
        )
        .await["project_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let listed = app
        .save(
            &device,
            json!({
                "kind": "rule",
                "title": "Listed test memory",
                "summary": "This memory lives in a test project.",
                "reason": "the console lists it with every other memory",
                "context": {"project_id": project, "repository": "github.com/acme/e2e-list", "branch": "main"}
            }),
        )
        .await;

    let open = ids(&app.get("console/memories?pageSize=100", &admin).await);
    assert!(
        open.contains(&listed),
        "a test-project memory is on the unfiltered list: {open:?}"
    );
    let chosen = ids(&app
        .get(
            &format!("console/memories?pageSize=100&projectId={project}"),
            &admin,
        )
        .await);
    assert_eq!(chosen, vec![listed]);
    app.finish().await;
}

#[tokio::test]
async fn personal_view_reports_where_it_applies() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let project = app.project(&device, "github.com/acme/widgets").await;
    let context =
        json!({"project_id": project, "repository": "github.com/acme/widgets", "branch": "main"});
    let decision = app
        .save(
            &device,
            json!({
                "kind": "decision",
                "scope": "personal",
                "title": "Personal decision saved in a project",
                "summary": "This decision applies only in the project where it was saved.",
                "reason": "the test needs a reason that is long enough",
                "fields": {"context": "Saved while the project was initialized."},
                "context": context
            }),
        )
        .await;
    let rule = app
        .save(
            &device,
            json!({
                "kind": "rule",
                "scope": "personal",
                "title": "Personal rule saved in a project",
                "summary": "A personal rule saved in a project still applies everywhere.",
                "reason": "the test needs a reason that is long enough",
                "context": context
            }),
        )
        .await;
    let decision_view = app.get(&format!("memories/{decision}"), &admin).await;
    let rule_view = app.get(&format!("memories/{rule}"), &admin).await;
    assert_eq!(decision_view["scope"], "personal", "{decision_view}");
    assert_eq!(decision_view["applies_here"], true, "{decision_view}");
    assert_eq!(rule_view["scope"], "personal", "{rule_view}");
    assert_eq!(rule_view["applies_here"], false, "{rule_view}");
    app.finish().await;
}

fn urlencoding(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

async fn sql(app: &App, query: &str) {
    sqlx::query(query)
        .execute(app.db.store.pool())
        .await
        .unwrap();
}

fn with_scope(mut body: Value, scope: &str) -> Value {
    body["scope"] = json!(scope);
    body
}

#[tokio::test]
async fn scopes_are_counted_and_grouped() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let member = app.member(&admin, "member").await;
    let device = app.device(&admin, "laptop").await;
    let member_device = app.device(&member, "member-laptop").await;
    let mut personal = Vec::new();
    for n in 0..7 {
        personal.push(
            app.save(
                &device,
                with_scope(
                    rule(
                        &format!("Personal grouped rule {n}"),
                        &format!("Personal text number {n} for the groups."),
                    ),
                    "personal",
                ),
            )
            .await,
        );
    }

    // One scope with rows: the numbered pages stay.
    let alone = app
        .get("console/memories?grouped=true&pageSize=25", &admin)
        .await;
    assert_eq!(alone["grouped"], false, "{alone}");
    assert_eq!(ids(&alone).len(), 7);

    let global = app
        .save(
            &device,
            with_scope(
                rule(
                    "Shared grouped rule",
                    "Everyone on the server can read this.",
                ),
                "global",
            ),
        )
        .await;
    app.save(
        &member_device,
        with_scope(
            rule("Member grouped rule", "Only the member can read this one."),
            "personal",
        ),
    )
    .await;

    let page = app
        .get("console/memories?grouped=true&page=3&pageSize=25", &admin)
        .await;
    assert_eq!(page["grouped"], true, "{page}");
    assert_eq!(page["page"], 1);
    assert_eq!(page["total"], 8);
    assert_eq!(
        page["scopes"],
        json!({"personal": 7, "project": 0, "global": 1})
    );
    let shown = ids(&page);
    assert_eq!(shown.len(), 6, "five personal rows, then the global one");
    let mut newest: Vec<String> = personal[2..].to_vec();
    newest.reverse();
    assert_eq!(shown[..5], newest[..]);
    assert_eq!(shown[5], global);

    // A chosen scope pages its own rows, and the counts still cover every scope.
    let chosen = app
        .get("console/memories?grouped=true&scope=personal", &admin)
        .await;
    assert_eq!(chosen["grouped"], false);
    assert_eq!(chosen["total"], 7);
    assert_eq!(chosen["scopes"], page["scopes"]);
    // The counts follow the other filters.
    let searched = app.get("console/memories?q=Shared%20grouped", &admin).await;
    assert_eq!(
        searched["scopes"],
        json!({"personal": 0, "project": 0, "global": 1})
    );
    app.finish().await;
}

#[tokio::test]
async fn use_filter_matches_the_dashboard_numbers() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let fetched = app
        .save(
            &device,
            rule("Fetched once rule", "An agent opened this one."),
        )
        .await;
    let shown = app
        .save(
            &device,
            rule("Shown only rule", "Cairn showed it and nobody used it."),
        )
        .await;
    let helped = app
        .save(
            &device,
            rule(
                "Card that helped rule",
                "Its card stopped an error without a fetch.",
            ),
        )
        .await;
    let quiet = app
        .save(
            &device,
            rule("Never shown rule", "Nothing has asked for this one yet."),
        )
        .await;
    app.post("get", json!({"ids": [fetched]}), &device).await;
    for (id, used) in [(&shown, 0), (&helped, 1)] {
        sql(
            &app,
            &format!(
                "INSERT INTO push_usage (person_id, memory_id, pushed, used)
                 SELECT owner_id, memory_id, 4, {used} FROM memories WHERE memory_id = '{id}'
                 ON CONFLICT (person_id, memory_id) DO UPDATE SET pushed = 4, used = {used}"
            ),
        )
        .await;
    }

    let list = async |used: &str| {
        let page = app
            .get(&format!("console/memories?use={used}"), &admin)
            .await;
        let mut found = ids(&page);
        found.sort();
        found
    };
    let sorted = |mut ids: Vec<String>| {
        ids.sort();
        ids
    };
    assert_eq!(list("used").await, sorted(vec![fetched, helped]));
    assert_eq!(
        list("never").await,
        sorted(vec![shown.clone(), quiet.clone()])
    );
    assert_eq!(list("shown").await, vec![shown]);
    let stats = app.get("stats", &admin).await;
    assert_eq!(stats["usage"]["never_fetched"], 2);
    assert_eq!(stats["usage"]["never_used_shown"], 1);
    let (status, _) = app
        .send(
            "GET",
            "console/memories?use=sometimes",
            json!(null),
            Some(&admin),
        )
        .await;
    assert_eq!(status, 400);
    app.finish().await;
}

/// The ids a use filter lists, and the scope counts it reports.
async fn use_list(app: &App, token: &str, used: &str) -> (Vec<String>, Value) {
    let page = app
        .get(&format!("console/memories?use={used}"), token)
        .await;
    let mut found = ids(&page);
    found.sort();
    (found, page["scopes"].clone())
}

fn sorted(ids: &[&String]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(|id| (*id).clone()).collect();
    ids.sort();
    ids
}

/// `(fetched, pushed, push_used)` of one row of the plain list.
async fn counts(app: &App, token: &str, id: &str) -> (i64, i64, i64) {
    let page = app.get("console/memories", token).await;
    let item = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == id)
        .unwrap_or_else(|| panic!("{id} is not listed: {page}"));
    let number = |name: &str| item["usage"][name].as_i64().unwrap();
    (number("fetched"), number("pushed"), number("push_used"))
}

/// Automatic showings and uses of one memory in one account's sessions.
async fn pushed(app: &App, account: &str, id: &str, pushed: i32, used: i32) {
    sql(
        app,
        &format!(
            "INSERT INTO push_usage (person_id, memory_id, pushed, used)
             SELECT person_id, '{id}', {pushed}, {used} FROM accounts
              WHERE email = '{account}@example.test'
             ON CONFLICT (person_id, memory_id) DO UPDATE SET pushed = {pushed}, used = {used}"
        ),
    )
    .await;
}

fn in_project(mut body: Value, project: &str) -> Value {
    body["scope"] = json!("project");
    body["context"] = json!({"project_id": project});
    body
}

async fn join(app: &App, device: &str, project: &str, repository: &str) {
    app.post(
        "projects/init",
        json!({"project_id": project, "repository": repository}),
        device,
    )
    .await;
}

#[tokio::test]
async fn shared_memories_count_each_account_apart() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let member = app.member(&admin, "member").await;
    let device = app.device(&admin, "laptop").await;
    let member_device = app.device(&member, "member-laptop").await;
    let project = app.project(&device, "shared-counts").await;
    join(&app, &member_device, &project, "shared-counts").await;
    let opened = app
        .save(
            &device,
            in_project(
                rule(
                    "Opened by the admin",
                    "The admin's agent opens this shared rule.",
                ),
                &project,
            ),
        )
        .await;
    let carded = app
        .save(
            &device,
            in_project(
                rule(
                    "Card used by the member",
                    "Nobody opens it, the member's card helped.",
                ),
                &project,
            ),
        )
        .await;
    let quiet = app
        .save(
            &device,
            in_project(
                rule("Nobody touched this", "No agent has asked for this one."),
                &project,
            ),
        )
        .await;
    app.post("get", json!({"ids": [opened]}), &device).await;
    pushed(&app, "member", &opened, 4, 1).await;
    pushed(&app, "member", &carded, 2, 1).await;
    pushed(&app, "admin", &carded, 3, 0).await;
    let of_project = |count: i64| json!({"personal": 0, "project": count, "global": 0});

    // The open is everyone's; showings and card uses are each account's own.
    assert_eq!(counts(&app, &admin, &opened).await, (1, 0, 0));
    assert_eq!(counts(&app, &member, &opened).await, (1, 4, 1));
    assert_eq!(counts(&app, &admin, &carded).await, (0, 3, 0));
    assert_eq!(counts(&app, &member, &carded).await, (0, 2, 1));
    assert_eq!(counts(&app, &admin, &quiet).await, (0, 0, 0));
    assert_eq!(counts(&app, &member, &quiet).await, (0, 0, 0));

    assert_eq!(
        use_list(&app, &admin, "used").await,
        (sorted(&[&opened]), of_project(1))
    );
    assert_eq!(
        use_list(&app, &admin, "never").await,
        (sorted(&[&carded, &quiet]), of_project(2))
    );
    assert_eq!(
        use_list(&app, &admin, "shown").await,
        (sorted(&[&carded]), of_project(1))
    );
    assert_eq!(
        use_list(&app, &member, "used").await,
        (sorted(&[&opened, &carded]), of_project(2))
    );
    assert_eq!(
        use_list(&app, &member, "never").await,
        (sorted(&[&quiet]), of_project(1))
    );
    assert_eq!(
        use_list(&app, &member, "shown").await,
        (vec![], of_project(0))
    );

    for (token, never, shown) in [(&admin, 2, 1), (&member, 1, 0)] {
        let stats = app.get("stats", token).await;
        assert_eq!(stats["usage"]["never_fetched"], never, "{stats}");
        assert_eq!(stats["usage"]["never_used_shown"], shown, "{stats}");
    }
    app.finish().await;
}

#[tokio::test]
async fn outsiders_see_no_project_rows_or_private_notes() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let member = app.member(&admin, "member").await;
    let outsider = app.member(&admin, "outsider").await;
    let device = app.device(&admin, "laptop").await;
    let member_device = app.device(&member, "member-laptop").await;
    let outsider_device = app.device(&outsider, "outsider-laptop").await;
    let project = app.project(&device, "members-only").await;
    let shared = app
        .save(
            &device,
            in_project(
                rule("Members only rule", "Only the project's members read this."),
                &project,
            ),
        )
        .await;
    let global = app
        .save(
            &device,
            with_scope(
                rule(
                    "Rule for every account",
                    "Everyone on the server reads this.",
                ),
                "global",
            ),
        )
        .await;
    app.save(
        &member_device,
        with_scope(
            rule(
                "Member personal rule",
                "Only the member reads this personal one.",
            ),
            "personal",
        ),
    )
    .await;
    let mut chat = with_scope(
        rule("Member chat rule", "This one stays in the member's chat."),
        "personal",
    );
    chat["context"] = json!({"chat": {
        "kind": "group", "platform": "telegram", "chat_id_hash": "c".repeat(64)
    }});
    let (status, reply) = app
        .send_with(
            "POST",
            "remember",
            chat,
            Some(&member_device),
            &[("user-agent", "cairn/0.1.20 (hermes; hook)")],
        )
        .await;
    assert_eq!(status, 200, "{reply}");
    let chat_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM memories WHERE chat_id_hash IS NOT NULL")
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
    assert_eq!(chat_rows, 1, "the chat note must carry its chat");
    let own = app
        .save(
            &outsider_device,
            with_scope(
                rule(
                    "Outsider personal rule",
                    "The outsider's own personal note.",
                ),
                "personal",
            ),
        )
        .await;
    pushed(&app, "outsider", &global, 1, 0).await;

    let page = app.get("console/memories?grouped=true", &outsider).await;
    assert_eq!(ids(&page), [own.clone(), global.clone()]);
    assert_eq!(
        page["scopes"],
        json!({"personal": 1, "project": 0, "global": 1})
    );
    assert_eq!(page["total"], 2);
    assert_eq!(
        use_list(&app, &outsider, "never").await.0,
        sorted(&[&own, &global])
    );
    assert_eq!(
        use_list(&app, &outsider, "shown").await.0,
        sorted(&[&global])
    );
    let stats = app.get("stats", &outsider).await;
    assert_eq!(stats["usage"]["never_fetched"], 2, "{stats}");
    assert_eq!(stats["usage"]["never_used_shown"], 1, "{stats}");

    // A member of the project reads it, and still not the other person's notes.
    let page = app.get("console/memories?grouped=true", &admin).await;
    assert_eq!(ids(&page), [shared, global]);
    assert_eq!(
        page["scopes"],
        json!({"personal": 0, "project": 1, "global": 1})
    );
    let stats = app.get("stats", &admin).await;
    assert_eq!(stats["usage"]["never_fetched"], 2, "{stats}");
    app.finish().await;
}

#[tokio::test]
async fn use_lists_with_non_durable_stale_and_superseded_rows() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let first = app.project(&device, "status-one").await;
    let second = app.project(&device, "status-two").await;
    // A status is not durable, and a project keeps one current status.
    let status = |title: &str, project: &str| {
        let mut body = in_project(rule(title, "Where the work stands right now."), project);
        body["kind"] = json!("status");
        body
    };
    let untouched_status = app
        .save(&device, status("Untouched status row", &first))
        .await;
    let opened_status = app
        .save(&device, status("Opened status row", &second))
        .await;
    let stale = app
        .save(
            &device,
            rule("Stale shown rule", "Marked stale after it was shown."),
        )
        .await;
    let old = app
        .save(
            &device,
            rule("Replaced rule, old text", "The deploy window is Monday."),
        )
        .await;
    let mut correction = rule("Replaced rule, new text", "The deploy window is Friday.");
    correction["supersedes"] = json!(old);
    let new = app.save(&device, correction).await;
    app.post("get", json!({"ids": [opened_status]}), &device)
        .await;
    pushed(&app, "admin", &stale, 3, 0).await;
    sql(
        &app,
        &format!("UPDATE memories SET stale_cause = 'feedback' WHERE memory_id = '{stale}'"),
    )
    .await;

    // Used holds any kind and state; a replacement counts as an open of the old row.
    assert_eq!(
        use_list(&app, &admin, "used").await.0,
        sorted(&[&opened_status, &old])
    );
    // Never and shown hold only current, durable rows: no status, stale or superseded one.
    assert_eq!(use_list(&app, &admin, "never").await.0, sorted(&[&new]));
    assert_eq!(
        use_list(&app, &admin, "shown").await.0,
        Vec::<String>::new()
    );
    // The row is still in the plain list, and says it was never used.
    assert_eq!(counts(&app, &admin, &untouched_status).await, (0, 0, 0));
    assert_eq!(counts(&app, &admin, &stale).await, (0, 3, 0));
    app.finish().await;
}

#[tokio::test]
async fn row_counts_come_from_the_snapshot_of_the_filter() {
    let Some(app) = App::new().await else { return };
    let admin = app.admin("admin").await;
    let device = app.device(&admin, "laptop").await;
    let id = app
        .save(
            &device,
            rule(
                "Shown while the page loads",
                "Its counts change mid-request.",
            ),
        )
        .await;
    pushed(&app, "admin", &id, 1, 0).await;

    // Only the read after the list's transaction joins `devices`, so this holds the request
    // between the filter and the response.
    let mut lock = app.db.store.pool().begin().await.unwrap();
    sqlx::query("LOCK TABLE devices IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let change = async {
        let mut waited = 0;
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks
                  WHERE NOT granted AND relation = 'devices'::regclass",
            )
            .fetch_one(app.db.store.pool())
            .await
            .unwrap();
            if waiting > 0 {
                break;
            }
            waited += 1;
            assert!(waited < 500, "the request never reached the second read");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        pushed(&app, "admin", &id, 9, 9).await;
        lock.commit().await.unwrap();
    };
    let (page, ()) = tokio::join!(app.get("console/memories?use=never", &admin), change);
    assert_eq!(ids(&page), [id]);
    assert_eq!(page["items"][0]["usage"]["pushed"], 1, "{page}");
    assert_eq!(page["items"][0]["usage"]["push_used"], 0, "{page}");
    app.finish().await;
}
