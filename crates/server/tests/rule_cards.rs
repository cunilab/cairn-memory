//! Confirmed rule cards. A card is reserved by the poll and counted as shown only when it is
//! acknowledged. The tests play the client.
mod common;

use common::App;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use std::time::Duration;

const PROOF: &str = "test-installation-proof-01-test-installation-proof-01";

struct Env {
    app: App,
    web: String,
    token: String,
    person: String,
}

async fn env() -> Option<Env> {
    // These tests run side by side on one database, so the 400 ms the product allows a poll can
    // pass before it commits. `retrieve.rs` holds the deadline's own test. Debug builds only; set
    // once, before any request.
    static PATIENT: std::sync::Once = std::sync::Once::new();
    PATIENT.call_once(|| unsafe {
        std::env::set_var("CAIRN_TEST_RECALL_TIMEOUT_MS", "30000");
    });
    let app = App::new().await?;
    let web = app.admin("owner").await;
    let token = app.device(&web, "laptop").await;
    let person = app.get("auth/me", &web).await["person_id"]
        .as_str()
        .unwrap()
        .to_owned();
    Some(Env {
        app,
        web,
        token,
        person,
    })
}

impl Env {
    async fn brief(&self, session: &str, context: Value) -> Value {
        self.app
            .post(
                "session/brief",
                json!({"session_id": session, "context": context}),
                &self.token,
            )
            .await
    }

    /// A personal rule saved by no session, so every session can be offered it.
    async fn rule(&self, title: &str) -> String {
        self.app
            .db
            .store
            .save(
                &self.person,
                cairn_store::testing::rule(title),
                &Default::default(),
            )
            .await
            .unwrap()
            .id
    }

    async fn project_rule(&self, title: &str, project: &str) -> String {
        self.app
            .save(
                &self.token,
                json!({"kind": "rule", "scope": "project", "title": title,
                       "summary": format!("{title} summary for the test"),
                       "reason": "because the test needs one", "context": {"project_id": project}}),
            )
            .await
    }

    /// A global rule that may be pushed: an agent's own global save waits as a candidate.
    async fn global_rule(&self, title: &str) -> String {
        let id = self
            .app
            .db
            .store
            .save(
                &self.person,
                cairn_store::testing::save_input(json!({
                    "kind": "rule", "scope": "global", "title": title,
                    "summary": format!("{title} summary for the test"),
                    "reason": "because the test needs one"
                })),
                &Default::default(),
            )
            .await
            .unwrap()
            .id;
        self.sql(
            "UPDATE memories SET rank = 'normal' WHERE memory_id = $1",
            &[&id],
        )
        .await;
        id
    }

    /// Sets the session's rule cursor two hours back, so the test can date rules after it.
    async fn cursor_back(&self, session: &str) {
        self.sql(
            "UPDATE sessions SET rule_recall_after = now() - interval '2 hours' WHERE session_id = $1",
            &[session],
        )
        .await;
    }

    async fn age(&self, memory: &str, ago: &str) {
        self.sql(
            "UPDATE memories SET created_at = now() - $2::interval WHERE memory_id = $1",
            &[memory, ago],
        )
        .await;
    }

    /// The person's push ledger lock, as another request of theirs holds it.
    async fn hold_ledger(&self) -> Transaction<'static, Postgres> {
        let mut held = self.app.db.store.pool().begin().await.unwrap();
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtext(current_schema() || ':session_shown'), hashtext($1))",
        )
        .bind(&self.person)
        .execute(&mut *held)
        .await
        .unwrap();
        held
    }

    /// Waits until a request waits for the lock named by `lock`, a condition on `pg_locks`.
    async fn until_waiting(&self, lock: &str) {
        let statement =
            format!("SELECT EXISTS (SELECT 1 FROM pg_locks WHERE NOT granted AND {lock})");
        for _ in 0..500 {
            let waiting: bool = sqlx::query_scalar(&statement)
                .fetch_one(self.app.db.store.pool())
                .await
                .unwrap();
            if waiting {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("nothing waits for {lock}");
    }

    async fn until_waiting_for_ledger(&self) {
        self.until_waiting(&format!(
            "locktype = 'advisory' AND objid = hashtext('{}')::oid",
            self.person
        ))
        .await;
    }

    /// What a 0.1.21 server writes when a brief of its shows a memory: the ledger row and a count.
    async fn shown_by_an_older_server(&self, session: &str, memory: &str) {
        self.sql(
            "INSERT INTO session_shown (person_id, session_id, memory_id, source)
             VALUES ($1, $2, $3, 'brief')",
            &[&self.person, session, memory],
        )
        .await;
        self.sql(
            "INSERT INTO push_usage (person_id, memory_id, pushed) VALUES ($1, $2, 1)
             ON CONFLICT (person_id, memory_id) DO UPDATE SET pushed = push_usage.pushed + 1",
            &[&self.person, memory],
        )
        .await;
        self.sql(
            "INSERT INTO usage (memory_id, shown, last_shown_at) VALUES ($1, 1, now())
             ON CONFLICT (memory_id) DO UPDATE SET shown = usage.shown + 1",
            &[memory],
        )
        .await;
    }

    async fn poll(&self, token: &str, session: &str, context: Value) -> (u16, Value) {
        self.app
            .send(
                "POST",
                "session/rule-cards",
                json!({"session_id": session, "context": context}),
                Some(token),
            )
            .await
    }

    /// The offered block and its receipt IDs.
    async fn cards(&self, token: &str, session: &str, context: Value) -> (String, Vec<String>) {
        let (status, reply) = self.poll(token, session, context).await;
        assert_eq!(status, 200, "{reply}");
        let receipts = reply["receipts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap().to_owned())
            .collect();
        (reply["text"].as_str().unwrap().to_owned(), receipts)
    }

    async fn old_poll(&self, session: &str, context: Value) -> String {
        self.app
            .post(
                "session/new-rules",
                json!({"session_id": session, "context": context}),
                &self.token,
            )
            .await["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn ack(
        &self,
        token: &str,
        session: &str,
        context: Value,
        receipts: &[String],
    ) -> (u16, Value) {
        self.app
            .send(
                "POST",
                "session/rule-cards/ack",
                json!({"session_id": session, "context": context, "receipts": receipts}),
                Some(token),
            )
            .await
    }

    /// The terminal status of every acknowledged receipt, in request order.
    async fn acked(
        &self,
        token: &str,
        session: &str,
        context: Value,
        receipts: &[String],
    ) -> Vec<String> {
        let (status, reply) = self.ack(token, session, context, receipts).await;
        assert_eq!(status, 200, "{reply}");
        let done = reply["receipts"].as_array().unwrap();
        assert_eq!(
            done.iter()
                .map(|r| r["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            receipts.iter().map(String::as_str).collect::<Vec<_>>(),
            "{reply}"
        );
        done.iter()
            .map(|r| r["status"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn sql(&self, statement: &str, binds: &[&str]) {
        let mut query = sqlx::query(statement);
        for bind in binds {
            query = query.bind(*bind);
        }
        query.execute(self.app.db.store.pool()).await.unwrap();
    }

    async fn count(&self, statement: &str, bind: &str) -> i64 {
        sqlx::query_scalar(statement)
            .bind(bind)
            .fetch_one(self.app.db.store.pool())
            .await
            .unwrap()
    }

    /// `(pushed, used)` for this person and memory.
    async fn push_usage(&self, memory: &str) -> (i32, i32) {
        sqlx::query_as(
            "SELECT coalesce(max(pushed), 0), coalesce(max(used), 0)
               FROM push_usage WHERE memory_id = $1",
        )
        .bind(memory)
        .fetch_one(self.app.db.store.pool())
        .await
        .unwrap()
    }

    async fn shown(&self, memory: &str) -> i64 {
        self.count(
            "SELECT coalesce(max(shown), 0)::bigint FROM usage WHERE memory_id = $1",
            memory,
        )
        .await
    }

    /// Other memories already pushed to the session, to fill the shared cap.
    async fn fill(&self, session: &str, count: usize) {
        for n in 0..count {
            let id = self
                .app
                .db
                .store
                .save(
                    &self.person,
                    cairn_store::testing::save_input(json!({
                        "kind": "fact", "title": format!("Filler fact {session} {n}"),
                        "summary": "Fills one slot of the shared cap", "reason": "Test setup."
                    })),
                    &Default::default(),
                )
                .await
                .unwrap()
                .id;
            self.sql(
                "INSERT INTO session_shown (person_id, session_id, memory_id, source)
                 VALUES ($1, $2, $3, 'prompt')",
                &[&self.person, session, &id],
            )
            .await;
        }
    }

    async fn cap_reached(&self, session: &str) -> bool {
        self.app
            .db
            .store
            .push_budget_spent(&self.person, session)
            .await
            .unwrap()
    }

    /// Enrolls a device of this person and returns its ID.
    async fn enroll(&self, token: &str) -> String {
        self.app
            .post(
                "hook-writer/enroll",
                json!({"installation_proof": PROOF}),
                token,
            )
            .await["device_id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// A capture, which binds the session to its context's project.
    async fn capture(&self, session: &str, context: Value) {
        // Distinct per move: a capture that repeats an earlier one is dropped and moves nothing.
        let id = format!("moved-{session}-{}", context["project_id"]);
        self.app
            .post(
                "observe",
                json!({"event_id": id, "session_id": session,
                       "kind": "prompt", "content": id, "context": context}),
                &self.token,
            )
            .await;
    }

    async fn reword(&self, memory: &str, summary: &str) {
        self.sql(
            "UPDATE memories SET summary = $2, updated_at = now() WHERE memory_id = $1",
            &[memory, summary],
        )
        .await;
    }
}

#[tokio::test]
async fn lost_replies_repeat_the_receipts_and_credit_once() {
    let Some(env) = env().await else { return };
    env.brief("s1", json!({})).await;
    let id = env.rule("Amber lantern rule").await;

    let (text, receipts) = env.cards(&env.token, "s1", json!({})).await;
    assert!(text.contains(&id) && text.len() <= 300, "{text}");
    assert_eq!(receipts.len(), 1, "{receipts:?}");
    // The reply was lost: the same card, under the same receipt.
    let again = env.cards(&env.token, "s1", json!({})).await;
    assert_eq!(again, (text, receipts.clone()));
    // Nothing counts as shown before the acknowledgement.
    assert_eq!(
        (env.push_usage(&id).await, env.shown(&id).await),
        ((0, 0), 0)
    );
    assert_eq!(env.old_poll("s1", json!({})).await, "");

    for _lost_reply in 0..2 {
        assert_eq!(
            env.acked(&env.token, "s1", json!({}), &receipts).await,
            ["confirmed"]
        );
    }
    assert_eq!(
        (env.push_usage(&id).await, env.shown(&id).await),
        ((1, 0), 1)
    );
    assert_eq!(
        env.cards(&env.token, "s1", json!({})).await,
        (String::new(), Vec::new())
    );
    assert_eq!(env.old_poll("s1", json!({})).await, "");
    env.app.finish().await;
}

#[tokio::test]
async fn a_second_device_takes_over_the_card_and_it_is_credited_once() {
    let Some(env) = env().await else { return };
    let phone = env.app.device(&env.web, "phone").await;
    env.brief("s1", json!({})).await;
    let first = env.rule("Basalt orchard rule").await;
    let (text, receipts) = env.cards(&env.token, "s1", json!({})).await;
    assert_eq!(
        env.cards(&phone, "s1", json!({})).await,
        (text, receipts.clone())
    );
    // The earlier device keeps its right to acknowledge and wins here.
    assert_eq!(
        env.acked(&env.token, "s1", json!({}), &receipts).await,
        ["confirmed"]
    );
    assert_eq!(
        env.acked(&phone, "s1", json!({}), &receipts).await,
        ["confirmed"]
    );
    assert_eq!(env.push_usage(&first).await, (1, 0));

    // Both acknowledge at once.
    let second = env.rule("Cedar quarry rule").await;
    let (_, receipts) = env.cards(&env.token, "s1", json!({})).await;
    env.cards(&phone, "s1", json!({})).await;
    let (a, b) = tokio::join!(
        env.acked(&env.token, "s1", json!({}), &receipts),
        env.acked(&phone, "s1", json!({}), &receipts)
    );
    assert_eq!((a, b), (vec!["confirmed".into()], vec!["confirmed".into()]));
    assert_eq!(env.push_usage(&second).await, (1, 0));
    assert_eq!(env.shown(&second).await, 1);
    env.app.finish().await;
}

#[tokio::test]
async fn wrong_callers_get_a_denial_without_text_or_state() {
    let Some(env) = env().await else { return };
    let member = env.app.member(&env.web, "stranger").await;
    let stranger = env.app.device(&member, "their-laptop").await;
    let unrelated = env.app.device(&env.web, "never-offered").await;
    env.brief("s1", json!({})).await;
    env.rule("Delta furnace rule").await;
    let (_, receipts) = env.cards(&env.token, "s1", json!({})).await;

    let chat = |id: char, thread: Option<char>| {
        let mut chat = json!({"platform": "matrix", "kind": "dm",
                              "chat_id_hash": id.to_string().repeat(64)});
        if let Some(thread) = thread {
            chat["thread_id_hash"] = json!(thread.to_string().repeat(64));
        }
        json!({"chat": chat})
    };
    let hermes = format!("hchat_{}", "a".repeat(32));
    env.brief(&hermes, chat('a', None)).await;
    env.app
        .db
        .store
        .save(
            &env.person,
            cairn_store::testing::rule("Ember thicket rule"),
            &serde_json::from_value(chat('a', None)).unwrap(),
        )
        .await
        .unwrap();
    let (text, chat_receipts) = env.cards(&env.token, &hermes, chat('a', None)).await;
    assert!(text.contains("Ember thicket"), "{text}");

    let denied = [
        env.ack(&stranger, "s1", json!({}), &receipts).await,
        env.ack(&unrelated, "s1", json!({}), &receipts).await,
        env.ack(&env.token, "other", json!({}), &receipts).await,
        env.ack(&env.token, &hermes, chat('b', None), &chat_receipts)
            .await,
        env.ack(&env.token, &hermes, chat('a', Some('c')), &chat_receipts)
            .await,
        env.poll(&env.token, &hermes, chat('b', None)).await,
        env.poll(&env.token, &hermes, chat('a', Some('c'))).await,
    ];
    for (status, reply) in denied {
        assert_eq!(status, 403, "{reply}");
        let reply = reply.to_string();
        assert!(
            !reply.contains("receipts") && !reply.contains("confirmed"),
            "{reply}"
        );
        for secret in [
            "Delta furnace",
            "Ember thicket",
            &receipts[0],
            &chat_receipts[0],
        ] {
            assert!(!reply.contains(secret), "{reply}");
        }
    }
    // A stranger's own poll of the same session ID sees nothing of it.
    assert_eq!(
        env.cards(&stranger, "s1", json!({})).await,
        (String::new(), Vec::new())
    );
    assert_eq!(
        env.count(
            "SELECT count(*) FROM rule_deliveries WHERE state = 'pending' AND person_id = $1",
            &env.person
        )
        .await,
        2
    );
    assert_eq!(
        env.acked(&env.token, &hermes, chat('a', None), &chat_receipts)
            .await,
        ["confirmed"]
    );
    env.app.finish().await;
}

/// The old device's token was replaced after it printed a card and before it acknowledged.
#[tokio::test]
async fn take_over_and_rebind_move_the_right_to_acknowledge() {
    let Some(env) = env().await else { return };
    let new = env.app.device(&env.web, "laptop again").await;
    let third = env.app.device(&env.web, "third").await;
    let old_id = env.enroll(&env.token).await;
    let new_id = env.enroll(&new).await;
    let third_id = env.enroll(&third).await;

    // This session only polled: it has no stream.
    env.brief("s1", json!({})).await;
    let id = env.rule("Fennel bridge rule").await;
    let (_, receipts) = env.cards(&env.token, "s1", json!({})).await;
    env.app
        .post("devices/revoke", json!({"device_id": old_id}), &env.web)
        .await;
    assert_eq!(env.ack(&new, "s1", json!({}), &receipts).await.0, 403);
    let take_over = json!({"source_device_id": old_id, "installation_proof": PROOF,
                           "session_id": "s1"});
    for _repeat in 0..2 {
        env.app
            .post("hook-writer/take-over", take_over.clone(), &new)
            .await;
    }
    assert_eq!(
        env.acked(&new, "s1", json!({}), &receipts).await,
        ["confirmed"]
    );
    assert_eq!(env.push_usage(&id).await, (1, 0));

    // A web rebind moves it with the stream.
    let claimed = env
        .app
        .post(
            "hook-writer/claim",
            json!({"session_id": "s2", "installation_proof": PROOF}),
            &new,
        )
        .await;
    env.app
        .post(
            "session/brief",
            json!({"session_id": "s2", "context": {}}),
            &new,
        )
        .await;
    let other = env.rule("Ginger ledger rule").await;
    let (_, receipts) = env.cards(&new, "s2", json!({})).await;
    assert_eq!(env.ack(&third, "s2", json!({}), &receipts).await.0, 403);
    env.app
        .post(
            "hook-writer/rebind",
            json!({"source_device_id": new_id, "destination_device_id": third_id,
                   "destination_installation_epoch":
                       env.app.post("hook-writer/discover", json!({}), &third).await["installation_epoch"],
                   "sessions": [{"session_id": "s2", "writer_epoch": claimed["writer_epoch"],
                                 "committed_through": claimed["committed_through"]}]}),
            &env.web,
        )
        .await;
    assert_eq!(
        env.acked(&third, "s2", json!({}), &receipts).await,
        ["confirmed"]
    );
    assert_eq!(env.push_usage(&other).await, (1, 0));
    env.app.finish().await;
}

#[tokio::test]
async fn end_sweep_and_a_long_gap_keep_the_reservation_and_one_cap_charge() {
    let Some(env) = env().await else { return };
    env.brief("s1", json!({})).await;
    env.fill("s1", 7).await;
    let id = env.rule("Harbor juniper rule").await;
    let (text, receipts) = env.cards(&env.token, "s1", json!({})).await;
    assert_eq!(receipts.len(), 1, "{text}");
    assert!(env.cap_reached("s1").await, "the pending card takes a slot");

    env.app
        .post("session/end", json!({"sessionId": "s1"}), &env.token)
        .await;
    env.sql(
        "UPDATE session_shown SET shown_at = now() - interval '8 days' WHERE person_id = $1",
        &[&env.person],
    )
    .await;
    env.sql(
        "UPDATE rule_deliveries SET offered_at = now() - interval '8 days' WHERE person_id = $1",
        &[&env.person],
    )
    .await;
    env.app.db.store.sweep().await.unwrap();
    assert_eq!(
        env.count(
            "SELECT count(*) FROM session_shown WHERE person_id = $1",
            &env.person
        )
        .await,
        0
    );
    // The reservation still holds exactly one slot.
    env.fill("s1", 6).await;
    assert!(!env.cap_reached("s1").await);
    assert_eq!(
        env.cards(&env.token, "s1", json!({})).await,
        (text, receipts.clone())
    );
    assert_eq!(
        env.acked(&env.token, "s1", json!({}), &receipts).await,
        ["confirmed"]
    );
    assert_eq!(env.push_usage(&id).await, (1, 0));
    assert!(!env.cap_reached("s1").await, "one charge for one card");
    env.app.finish().await;
}

#[tokio::test]
async fn a_project_change_or_lost_membership_cancels_in_either_order() {
    let Some(env) = env().await else { return };
    let p = env.app.project(&env.token, "github.com/example/p").await;
    let q = env.app.project(&env.token, "github.com/example/q").await;
    let (in_p, in_q) = (json!({"project_id": p}), json!({"project_id": q}));

    // The change commits before the acknowledgement, whose marker still names P.
    env.brief("s1", in_p.clone()).await;
    let moved = env.project_rule("Iris kettle rule", &p).await;
    let (_, receipts) = env.cards(&env.token, "s1", in_p.clone()).await;
    assert_eq!(receipts.len(), 1);
    env.capture("s1", in_q.clone()).await;
    assert_eq!(
        env.acked(&env.token, "s1", in_p.clone(), &receipts).await,
        ["cancelled"]
    );
    assert_eq!(env.push_usage(&moved).await, (0, 0));

    // The acknowledgement commits before the change.
    // One delivery takes one use, also when the session leaves its project and returns.
    env.brief("s9", in_p.clone()).await;
    let carried = env.rule("Sorrel winch rule").await;
    let (_, receipts) = env.cards(&env.token, "s9", in_p.clone()).await;
    env.acked(&env.token, "s9", in_p.clone(), &receipts).await;
    for context in [&in_q, &in_p] {
        env.capture("s9", context.clone()).await;
        env.app
            .post(
                "get",
                json!({"ids": [carried], "session_id": "s9"}),
                &env.token,
            )
            .await;
        assert_eq!(env.push_usage(&carried).await, (1, 1));
    }

    env.brief("s2", in_p.clone()).await;
    let kept = env.project_rule("Juniper lathe rule", &p).await;
    let (_, receipts) = env.cards(&env.token, "s2", in_p.clone()).await;
    assert_eq!(
        env.acked(&env.token, "s2", in_p.clone(), &receipts).await,
        ["confirmed"]
    );
    env.capture("s2", in_q.clone()).await;
    assert_eq!(
        env.acked(&env.token, "s2", in_p.clone(), &receipts).await,
        ["confirmed"]
    );
    assert_eq!(env.push_usage(&kept).await, (1, 0));

    // The change commits before the poll: P's rule stays in P, and a personal rule offered in P
    // is offered again under Q.
    env.brief("s3", in_p.clone()).await;
    let only_p = env.project_rule("Kelp mortar rule", &p).await;
    let (_, old) = env.cards(&env.token, "s3", in_p.clone()).await;
    let anywhere = env.rule("Larch anvil rule").await;
    env.capture("s3", in_q.clone()).await;
    // A poll still naming P is refused: the session is in Q now.
    assert_eq!(env.poll(&env.token, "s3", in_p.clone()).await.0, 403);
    let (text, new) = env.cards(&env.token, "s3", in_q.clone()).await;
    assert!(
        text.contains(&anywhere) && !text.contains(&only_p),
        "{text}"
    );
    assert!(!new.contains(&old[0]), "{new:?}");
    assert_eq!(
        env.acked(&env.token, "s3", in_q.clone(), &old).await,
        ["cancelled"]
    );

    // Change and poll, change and acknowledgement, with the change still uncommitted.
    env.brief("s4", in_p.clone()).await;
    env.project_rule("Myrtle beacon rule", &p).await;
    let (_, receipts) = env.cards(&env.token, "s4", in_p.clone()).await;
    let pool = env.app.db.store.pool();
    let mut change = pool.begin().await.unwrap();
    sqlx::query("UPDATE sessions SET project_id = $1 WHERE session_id = 's4'")
        .bind(&q)
        .execute(&mut *change)
        .await
        .unwrap();
    let commit = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        change.commit().await.unwrap();
    };
    let (status, ()) = tokio::join!(env.acked(&env.token, "s4", in_p.clone(), &receipts), commit);
    assert_eq!(status, ["cancelled"]);

    env.brief("s5", in_p.clone()).await;
    env.project_rule("Nettle harbor rule", &p).await;
    let mut change = pool.begin().await.unwrap();
    sqlx::query("UPDATE sessions SET project_id = $1 WHERE session_id = 's5'")
        .bind(&q)
        .execute(&mut *change)
        .await
        .unwrap();
    let commit = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        change.commit().await.unwrap();
    };
    let ((status, reply), ()) = tokio::join!(env.poll(&env.token, "s5", in_p.clone()), commit);
    assert!(status == 403, "{status} {reply}");

    // Lost membership. Before the loss: one card confirmed, one pending, one not yet answered.
    for session in ["s6", "s7", "s8"] {
        env.brief(session, in_p.clone()).await;
    }
    let settled = env.project_rule("Olive turbine rule", &p).await;
    let (_, done) = env.cards(&env.token, "s6", in_p.clone()).await;
    env.acked(&env.token, "s6", in_p.clone(), &done).await;
    env.project_rule("Poplar signal rule", &p).await;
    let (_, pending) = env.cards(&env.token, "s6", in_p.clone()).await;
    let (_, late) = env.cards(&env.token, "s7", in_p.clone()).await;
    assert_eq!((done.len(), pending.len(), late.len()), (1, 1, 2));
    let mut removal = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM project_members WHERE person_id = $1 AND project_id = $2")
        .bind(&env.person)
        .bind(&p)
        .execute(&mut *removal)
        .await
        .unwrap();
    let commit = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        removal.commit().await.unwrap();
    };
    let ((status, reply), ()) = tokio::join!(env.poll(&env.token, "s8", in_p.clone()), commit);
    assert_eq!(status, 403, "{reply}");
    // The poll of the revoked thread reconciles and is then denied.
    assert_eq!(env.poll(&env.token, "s6", in_p.clone()).await.0, 403);
    assert_eq!(
        env.count(
            "SELECT count(*) FROM rule_deliveries WHERE session_id = $1 AND state = 'pending'",
            "s6"
        )
        .await,
        0
    );
    assert_eq!(
        env.acked(&env.token, "s6", in_p.clone(), &pending).await,
        ["cancelled"]
    );
    assert_eq!(
        env.acked(&env.token, "s6", in_p.clone(), &done).await,
        ["confirmed"]
    );
    assert_eq!(env.push_usage(&settled).await.0, 1);
    assert_eq!(
        env.acked(&env.token, "s7", in_p.clone(), &late).await,
        ["cancelled", "cancelled"]
    );
    env.app.finish().await;
}

/// The rule is older than the cursor, an older wording of it was shown, and nothing else is due.
#[tokio::test]
async fn a_sole_replacement_reaches_the_selector_on_both_polls() {
    for confirmed in [false, true] {
        let Some(env) = env().await else { return };
        let id = env.rule("Raven compass rule").await;
        env.sql(
            "UPDATE memories SET created_at = now() - interval '1 hour' WHERE memory_id = $1",
            &[&id],
        )
        .await;
        let brief = env.brief("s1", json!({})).await;
        assert!(brief["brief"].as_str().unwrap().contains(&id), "{brief}");
        assert_eq!(env.old_poll("s1", json!({})).await, "");
        assert_eq!(env.cards(&env.token, "s1", json!({})).await.0, "");
        env.reword(&id, "Point the raven compass south").await;
        let text = if confirmed {
            let (text, receipts) = env.cards(&env.token, "s1", json!({})).await;
            assert_eq!(receipts.len(), 1, "{text}");
            assert_eq!(
                env.acked(&env.token, "s1", json!({}), &receipts).await,
                ["confirmed"]
            );
            text
        } else {
            env.old_poll("s1", json!({})).await
        };
        assert!(text.contains("compass south"), "{confirmed}: {text}");
        // Once only, on both routes.
        assert_eq!(env.old_poll("s1", json!({})).await, "");
        assert_eq!(env.cards(&env.token, "s1", json!({})).await.0, "");
        assert_eq!(env.push_usage(&id).await.0, 2);
        env.app.finish().await;
    }
}

#[tokio::test]
async fn a_new_wording_keeps_its_own_delivery_evidence() {
    let Some(env) = env().await else { return };
    let get = |session: &str, id: &str| {
        env.app.post(
            "get",
            json!({"ids": [id], "session_id": session}),
            &env.token,
        )
    };

    // First use is counted once per delivered wording.
    env.brief("s1", json!({})).await;
    let id = env.rule("Saffron pulley rule").await;
    let (_, first) = env.cards(&env.token, "s1", json!({})).await;
    env.acked(&env.token, "s1", json!({}), &first).await;
    get("s1", &id).await;
    get("s1", &id).await;
    assert_eq!(env.push_usage(&id).await, (1, 1));
    env.reword(&id, "Grease the saffron pulley weekly").await;
    let (text, second) = env.cards(&env.token, "s1", json!({})).await;
    assert!(text.contains("pulley weekly") && second != first, "{text}");
    // Reserved, not shown: no use yet, and the earlier row cannot stand in for it.
    get("s1", &id).await;
    assert_eq!(env.push_usage(&id).await, (1, 1));
    env.acked(&env.token, "s1", json!({}), &second).await;
    get("s1", &id).await;
    get("s1", &id).await;
    assert_eq!(env.push_usage(&id).await, (2, 2));

    // A late acknowledgement of the first wording stays terminal and credits nothing.
    env.brief("s2", json!({})).await;
    let other = env.rule("Tamarind gauge rule").await;
    let (_, stale) = env.cards(&env.token, "s2", json!({})).await;
    env.reword(&other, "Zero the tamarind gauge first").await;
    let (text, fresh) = env.cards(&env.token, "s2", json!({})).await;
    assert!(text.contains("gauge first") && fresh != stale, "{text}");
    assert_eq!(
        env.acked(&env.token, "s2", json!({}), &stale).await,
        ["cancelled"]
    );
    assert_eq!(env.push_usage(&other).await, (0, 0));
    assert_eq!(
        env.acked(&env.token, "s2", json!({}), &fresh).await,
        ["confirmed"]
    );
    assert_eq!(
        env.acked(&env.token, "s2", json!({}), &stale).await,
        ["cancelled"]
    );
    assert_eq!(env.push_usage(&other).await, (1, 0));
    env.app.finish().await;
}

#[tokio::test]
async fn pending_and_cancelled_cards_stay_out_of_restoration_recall_and_use() {
    let Some(env) = env().await else { return };
    env.brief("s1", json!({})).await;
    let id = env.rule("Umber sluice gate rule").await;
    let compact = |session: &str| {
        env.app.post(
            "session/brief",
            json!({"session_id": session, "context": {}, "compact": true}),
            &env.token,
        )
    };
    let recall = |session: &str| {
        env.app.post(
            "session/prompt-recall",
            json!({"session_id": session, "prompt": "What is the umber sluice gate rule summary?"}),
            &env.token,
        )
    };
    // A brief answers in `brief`, a recall in `text`.
    let has = |reply: &Value| {
        let text = reply.get("brief").unwrap_or(&reply["text"]);
        text.as_str().unwrap().contains(&id)
    };

    // A control session shows that the brief and the prompt both reach this rule.
    env.brief("control", json!({})).await;
    assert!(has(&compact("control").await));
    env.brief("control-2", json!({})).await;
    env.sql(
        "DELETE FROM session_shown WHERE session_id = $1",
        &["control-2"],
    )
    .await;
    assert!(
        has(&recall("control-2").await),
        "the prompt matches the rule"
    );

    let (_, receipts) = env.cards(&env.token, "s1", json!({})).await;
    assert!(!has(&compact("s1").await), "pending");
    assert!(!has(&recall("s1").await), "pending");
    env.acked(&env.token, "s1", json!({}), &receipts).await;
    assert!(has(&compact("s1").await), "confirmed cards are restored");

    // Forgotten between the offer and a late acknowledgement, then visible again.
    env.brief("s2", json!({})).await;
    // Its own brief showed the rule; drop that so the poll offers it.
    env.sql("DELETE FROM session_shown WHERE session_id = $1", &["s2"])
        .await;
    env.sql(
        "UPDATE sessions SET rule_recall_after = now() - interval '1 hour' WHERE session_id = $1",
        &["s2"],
    )
    .await;
    let (_, receipts) = env.cards(&env.token, "s2", json!({})).await;
    assert_eq!(receipts.len(), 1);
    env.app.post("forget", json!({"id": id}), &env.token).await;
    let (status, reply) = env.ack(&env.token, "s2", json!({}), &receipts).await;
    assert_eq!(status, 200, "{reply}");
    assert_eq!(
        reply,
        json!({"receipts": [{"id": receipts[0], "status": "cancelled"}]})
    );
    env.sql(
        "UPDATE memories SET status = 'active' WHERE memory_id = $1",
        &[&id],
    )
    .await;
    assert!(!has(&compact("s2").await), "cancelled in this scope");
    assert!(!has(&recall("s2").await), "cancelled in this scope");
    let used = env.push_usage(&id).await.1;
    env.app
        .post("get", json!({"ids": [id], "session_id": "s2"}), &env.token)
        .await;
    assert_eq!(
        env.push_usage(&id).await.1,
        used,
        "no use for a cancelled card"
    );
    env.app.finish().await;
}

/// The same wording delivered in another project neither restores a cancelled card in its own
/// project nor lets a use count there; a delivery there, by either poll, does.
#[tokio::test]
async fn only_a_delivery_in_the_same_scope_clears_a_cancelled_card() {
    for confirmed in [false, true] {
        let Some(env) = env().await else { return };
        let p = env.app.project(&env.token, "github.com/example/p").await;
        let q = env.app.project(&env.token, "github.com/example/q").await;
        let (in_p, in_q) = (json!({"project_id": p}), json!({"project_id": q}));
        // The route under test delivers: the old poll at once, the confirmed poll at its ack.
        let deliver = async |env: &Env, context: &Value| {
            if !confirmed {
                return env.old_poll("s1", context.clone()).await;
            }
            let (text, receipts) = env.cards(&env.token, "s1", context.clone()).await;
            if !receipts.is_empty() {
                env.acked(&env.token, "s1", context.clone(), &receipts)
                    .await;
            }
            text
        };
        env.brief("s1", in_p.clone()).await;
        let id = env.rule("Ochre granary rule").await;
        let (_, receipts) = env.cards(&env.token, "s1", in_p.clone()).await;
        assert_eq!(receipts.len(), 1);
        env.capture("s1", in_q.clone()).await;
        assert!(deliver(&env, &in_q).await.contains(&id), "{confirmed}");
        env.capture("s1", in_p.clone()).await;

        let restored = async || {
            env.app
                .post(
                    "session/brief",
                    json!({"session_id": "s1", "context": in_p, "compact": true}),
                    &env.token,
                )
                .await["brief"]
                .as_str()
                .unwrap()
                .contains(&id)
        };
        let used = async || {
            env.app
                .post("get", json!({"ids": [id], "session_id": "s1"}), &env.token)
                .await;
            env.push_usage(&id).await.1
        };
        assert!(!restored().await, "{confirmed}");
        assert_eq!(used().await, 0, "{confirmed}");
        // The seven-day sweep lets the rule be offered again; it stays held back until it is.
        env.sql("DELETE FROM session_shown WHERE session_id = $1", &["s1"])
            .await;
        assert!(!restored().await, "{confirmed}");
        assert_eq!(used().await, 0, "{confirmed}");
        assert!(deliver(&env, &in_p).await.contains(&id), "{confirmed}");
        assert!(restored().await, "{confirmed}");
        assert_eq!((used().await, used().await), (1, 1), "{confirmed}");
        env.app.finish().await;
    }
}

#[tokio::test]
async fn overflow_ties_older_rules_and_a_late_commit() {
    for confirmed in [false, true] {
        let Some(env) = env().await else { return };
        let poll = async |env: &Env| {
            if !confirmed {
                return env.old_poll("s1", json!({})).await;
            }
            let (text, receipts) = env.cards(&env.token, "s1", json!({})).await;
            if !receipts.is_empty() {
                env.acked(&env.token, "s1", json!({}), &receipts).await;
            }
            text
        };
        env.brief("s1", json!({})).await;
        // Three rules with one timestamp: two fit, the third is not lost.
        let mut ids = Vec::new();
        for name in ["Vetch", "Willow", "Xylem"] {
            ids.push(env.rule(&format!("{name} equal time rule")).await);
        }
        env.sql(
            "UPDATE memories SET created_at = now() WHERE owner_id = $1",
            &[&env.person],
        )
        .await;
        let first = poll(&env).await;
        assert!(first.len() <= 300, "{first}");
        assert!(first.contains("1 more: memory_search kind=rule"), "{first}");
        let second = poll(&env).await;
        for id in &ids {
            assert_eq!(
                usize::from(first.contains(id)) + usize::from(second.contains(id)),
                1,
                "{confirmed}: {first}\n{second}"
            );
        }
        assert_eq!(poll(&env).await, "");

        // A save that began 8 s before the newest rule shown commits after the poll.
        let late = env.rule("Yarrow late commit rule").await;
        env.sql(
            "UPDATE memories SET created_at =
                 (SELECT max(created_at) FROM memories WHERE memory_id <> $1) - interval '8 seconds'
              WHERE memory_id = $1",
            &[&late],
        )
        .await;
        assert!(poll(&env).await.contains(&late), "{confirmed}");

        // Older than the newest two by more than the overlap: the cursor stays below it.
        env.sql(
            "UPDATE sessions SET rule_recall_after = now() - interval '1 hour' WHERE person_id = $1",
            &[&env.person],
        )
        .await;
        let old = env.rule("Zinnia waiting rule").await;
        env.sql(
            "UPDATE memories SET created_at = now() - interval '5 minutes' WHERE memory_id = $1",
            &[&old],
        )
        .await;
        env.rule("Aster newer rule").await;
        env.rule("Borage newer rule").await;
        let first = poll(&env).await;
        assert!(!first.contains(&old) && first.contains("1 more"), "{first}");
        assert!(poll(&env).await.contains(&old), "{confirmed}");
        env.app.finish().await;
    }
}

#[tokio::test]
async fn a_cancelled_card_holds_one_cap_slot_for_seven_days() {
    let Some(env) = env().await else { return };
    env.brief("s1", json!({})).await;
    env.fill("s1", 7).await;
    let id = env.rule("Cress valve rule").await;
    let (_, receipts) = env.cards(&env.token, "s1", json!({})).await;
    env.reword(&id, "Close the cress valve slowly").await;
    let other = env.rule("Dill vent rule").await;
    // The cap is full, yet the new wording of the same memory still fits: it is charged once.
    let (text, fresh) = env.cards(&env.token, "s1", json!({})).await;
    assert!(
        text.contains("valve slowly") && !text.contains(&other),
        "{text}"
    );
    assert_eq!(fresh.len(), 1);
    assert_eq!(
        env.acked(&env.token, "s1", json!({}), &receipts).await,
        ["cancelled"]
    );
    env.sql(
        "DELETE FROM rule_deliveries WHERE person_id = $1 AND state = 'pending'",
        &[&env.person],
    )
    .await;
    assert!(
        env.cap_reached("s1").await,
        "the cancelled card still counts"
    );
    env.sql(
        "UPDATE rule_deliveries SET settled_at = now() - interval '8 days' WHERE person_id = $1",
        &[&env.person],
    )
    .await;
    assert!(!env.cap_reached("s1").await);
    env.app.finish().await;
}

#[tokio::test]
async fn discovery_and_the_brief_advertise_rule_cards() {
    let Some(env) = env().await else { return };
    let discovery = env
        .app
        .post("hook-writer/discover", json!({}), &env.token)
        .await;
    assert_eq!(discovery["rule_cards"], true, "{discovery}");
    let brief = env.brief("s1", json!({})).await;
    assert_eq!(brief["rule_cards"], true, "{brief}");
    env.app.finish().await;
}

/// A capture from a folder without a project stays in the session's project, so its cards do too.
#[tokio::test]
async fn a_folder_without_a_project_polls_for_the_sessions_project() {
    let Some(env) = env().await else { return };
    let p = env.app.project(&env.token, "github.com/example/p").await;
    let q = env.app.project(&env.token, "github.com/example/q").await;
    let in_p = json!({"project_id": p});
    let chat = json!({"platform": "matrix", "kind": "dm", "chat_id_hash": "a".repeat(64),
                      "thread_id_hash": "b".repeat(64)});
    let thread = format!("hchat_{}", "c".repeat(32));
    // A chat session gets its project from a capture, which names it.
    env.capture(&thread, json!({"chat": chat, "project_id": p}))
        .await;
    // Each with the context its brief names, and what the folder it moved to sends.
    let sessions = [
        ("s1", in_p.clone(), json!({})),
        (
            "s2",
            in_p.clone(),
            json!({"repository": "github.com/example/unknown"}),
        ),
        (
            thread.as_str(),
            json!({"chat": chat}),
            json!({"chat": chat}),
        ),
    ];
    for (session, bound, _) in &sessions {
        env.brief(session, bound.clone()).await;
    }
    let own = env.project_rule("Rowan harbor rule", &p).await;
    let global = env.global_rule("Sedge lantern rule").await;
    for (session, _, folder) in &sessions {
        let (text, receipts) = env.cards(&env.token, session, folder.clone()).await;
        assert!(
            text.contains(&own) && text.contains(&global),
            "{session}: {text}"
        );
        assert_eq!(
            env.acked(&env.token, session, folder.clone(), &receipts)
                .await,
            ["confirmed", "confirmed"]
        );
    }

    // Another project, named or resolved, and one that does not resolve stay refused. Something is
    // due each time, or the poll answers empty without a look at the context.
    env.brief("s3", in_p.clone()).await;
    env.global_rule("Tansy anvil rule").await;
    for context in [
        json!({"project_id": q}),
        json!({"repository": "github.com/example/q"}),
        json!({"project_id": "prj_unknown"}),
    ] {
        let (status, reply) = env.poll(&env.token, "s3", context).await;
        assert_eq!(status, 403, "{reply}");
    }
    // Without membership the folder gets nothing either.
    env.sql(
        "DELETE FROM project_members WHERE person_id = $1 AND project_id = $2",
        &[&env.person, &p],
    )
    .await;
    let (status, reply) = env.poll(&env.token, "s3", json!({})).await;
    assert_eq!(status, 403, "{reply}");
    env.app.finish().await;
}

/// A card that was cancelled before its delivery comes back, although a newer rule shown in
/// another project moved the cursor past it.
#[tokio::test]
async fn a_cancelled_card_that_was_not_delivered_comes_back_behind_the_cursor() {
    let Some((env, in_p, in_q)) = env_in_projects().await else {
        return;
    };
    env.brief("s1", in_p.clone()).await;
    env.cursor_back("s1").await;
    let lost = env
        .project_rule("Vetch lost rule", in_p["project_id"].as_str().unwrap())
        .await;
    env.age(&lost, "1 hour").await;
    // Its reply is lost.
    let (text, _) = env.cards(&env.token, "s1", in_p.clone()).await;
    assert!(text.contains(&lost), "{text}");
    env.capture("s1", in_q.clone()).await;
    let newer = env.rule("Willow newer rule").await;
    let (text, receipts) = env.cards(&env.token, "s1", in_q.clone()).await;
    assert!(text.contains(&newer) && !text.contains(&lost), "{text}");
    env.acked(&env.token, "s1", in_q.clone(), &receipts).await;
    env.capture("s1", in_p.clone()).await;
    let (text, receipts) = env.cards(&env.token, "s1", in_p.clone()).await;
    assert!(text.contains(&lost), "{text}");
    assert_eq!(
        env.acked(&env.token, "s1", in_p.clone(), &receipts).await,
        ["confirmed"]
    );
    assert_eq!(env.push_usage(&lost).await, (1, 0));
    assert_eq!(env.cards(&env.token, "s1", in_p.clone()).await.0, "");
    env.app.finish().await;
}

/// Of two cards in one update, the older one is behind the cursor their reservation set.
#[tokio::test]
async fn the_older_of_two_cancelled_cards_comes_back_too() {
    let Some((env, in_p, in_q)) = env_in_projects().await else {
        return;
    };
    env.brief("s1", in_p.clone()).await;
    env.cursor_back("s1").await;
    let older = env.rule("Xylem older rule").await;
    env.age(&older, "1 hour").await;
    let newer = env.rule("Yarrow newer rule").await;
    env.age(&newer, "30 minutes").await;
    assert_eq!(env.cards(&env.token, "s1", in_p.clone()).await.1.len(), 2);
    env.capture("s1", in_q.clone()).await;
    let (text, receipts) = env.cards(&env.token, "s1", in_q.clone()).await;
    assert!(text.contains(&older) && text.contains(&newer), "{text}");
    assert_eq!(
        env.acked(&env.token, "s1", in_q.clone(), &receipts).await,
        ["confirmed", "confirmed"]
    );
    env.app.finish().await;
}

/// A card confirmed in another project stays behind the cursor once the ledger row is swept.
#[tokio::test]
async fn a_card_confirmed_in_another_project_does_not_come_back() {
    let Some((env, in_p, in_q)) = env_in_projects().await else {
        return;
    };
    env.brief("s1", in_p.clone()).await;
    env.cursor_back("s1").await;
    let moved = env.rule("Zinnia moved rule").await;
    env.age(&moved, "1 hour").await;
    env.cards(&env.token, "s1", in_p.clone()).await;
    env.capture("s1", in_q.clone()).await;
    let (text, receipts) = env.cards(&env.token, "s1", in_q.clone()).await;
    assert!(text.contains(&moved), "{text}");
    env.acked(&env.token, "s1", in_q.clone(), &receipts).await;
    env.rule("Aster newer rule").await;
    let (_, receipts) = env.cards(&env.token, "s1", in_q.clone()).await;
    env.acked(&env.token, "s1", in_q.clone(), &receipts).await;
    env.sql("DELETE FROM session_shown WHERE session_id = $1", &["s1"])
        .await;
    env.capture("s1", in_p.clone()).await;
    let (text, _) = env.cards(&env.token, "s1", in_p.clone()).await;
    assert!(!text.contains(&moved), "{text}");
    env.app.finish().await;
}

/// `env` with two projects and the contexts that name them.
async fn env_in_projects() -> Option<(Env, Value, Value)> {
    let env = env().await?;
    let p = env.app.project(&env.token, "github.com/example/p").await;
    let q = env.app.project(&env.token, "github.com/example/q").await;
    Some((env, json!({"project_id": p}), json!({"project_id": q})))
}

/// A brief that waited for the ledger shows a rule saved meanwhile: the poll does not repeat it.
#[tokio::test]
async fn a_rule_saved_while_a_brief_waits_is_shown_once() {
    let Some(env) = env().await else { return };
    env.brief("s1", json!({})).await;
    let held = env.hold_ledger().await;
    let save = async {
        env.until_waiting_for_ledger().await;
        let id = env.rule("Ember lattice rule").await;
        held.commit().await.unwrap();
        id
    };
    let (brief, id) = tokio::join!(env.brief("s1", json!({})), save);
    assert!(brief["brief"].as_str().unwrap().contains(&id), "{brief}");
    assert_eq!(env.cards(&env.token, "s1", json!({})).await.0, "");
    assert_eq!(env.push_usage(&id).await, (1, 0));
    env.app.finish().await;
}

/// The brief read the old wording, so its ledger row does not cover the new one.
#[tokio::test]
async fn a_rule_edited_between_a_briefs_read_and_write_is_offered_again() {
    let Some(env) = env().await else { return };
    env.brief("s1", json!({})).await;
    let id = env.rule("Fern gauge rule").await;
    // Reads pass; the brief's ledger write waits.
    let mut held = env.app.db.store.pool().begin().await.unwrap();
    sqlx::query("LOCK TABLE session_shown IN EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    let edit = async {
        env.until_waiting("relation = to_regclass('session_shown')")
            .await;
        env.reword(&id, "Read the fern gauge twice").await;
        held.commit().await.unwrap();
    };
    let (brief, ()) = tokio::join!(env.brief("s1", json!({})), edit);
    let brief = brief["brief"].as_str().unwrap();
    assert!(
        brief.contains(&id) && !brief.contains("gauge twice"),
        "{brief}"
    );
    let (text, _) = env.cards(&env.token, "s1", json!({})).await;
    assert!(text.contains("gauge twice"), "{text}");
    env.app.finish().await;
}

/// Prompt recall reads its notes before it waits for the ledger: an edit in between is not lost.
#[tokio::test]
async fn a_rule_edited_while_a_prompt_recall_waits_is_offered_again() {
    let Some(env) = env().await else { return };
    env.brief("s1", json!({})).await;
    let id = env.rule("Harbour gate lantern rule").await;
    let held = env.hold_ledger().await;
    let edit = async {
        env.until_waiting_for_ledger().await;
        env.reword(&id, "Close the harbour gate at dusk").await;
        held.commit().await.unwrap();
    };
    let prompt = json!({"session_id": "s1", "context": {},
                        "prompt": "What is the harbour gate lantern rule?"});
    let (recall, ()) = tokio::join!(
        env.app.post("session/prompt-recall", prompt, &env.token),
        edit
    );
    let recall = recall["text"].as_str().unwrap();
    assert!(
        recall.contains(&id) && !recall.contains("at dusk"),
        "{recall}"
    );
    let (text, _) = env.cards(&env.token, "s1", json!({})).await;
    assert!(text.contains("at dusk"), "{text}");
    env.app.finish().await;
}

/// A push that held the ledger while the poll waited wrote its row after the poll began. It showed
/// the older wording, so it settles nothing.
#[tokio::test]
async fn a_ledger_row_written_before_the_card_was_reserved_does_not_settle_it() {
    let Some(env) = env().await else { return };
    env.brief("s1", json!({})).await;
    let id = env.rule("Ivy capstan rule").await;
    let mut held = env.hold_ledger().await;
    let push = async {
        env.until_waiting_for_ledger().await;
        sqlx::query(
            "INSERT INTO session_shown (person_id, session_id, memory_id, source, shown_at)
             VALUES ($1, 's1', $2, 'brief', clock_timestamp())",
        )
        .bind(&env.person)
        .bind(&id)
        .execute(&mut *held)
        .await
        .unwrap();
        env.reword(&id, "Turn the ivy capstan slowly").await;
        held.commit().await.unwrap();
    };
    let ((text, receipts), ()) = tokio::join!(env.cards(&env.token, "s1", json!({})), push);
    assert!(text.contains("capstan slowly"), "{text}");
    // The reply is lost: the card is still due, under the same receipt.
    assert_eq!(env.cards(&env.token, "s1", json!({})).await.1, receipts);
    env.app.finish().await;
}

/// After a rollback the older server shows a reserved rule and counts it. The upgraded one settles
/// the card without a second count.
#[tokio::test]
async fn a_card_an_older_server_showed_is_confirmed_without_a_second_count() {
    let Some(env) = env().await else { return };
    // The client's waiting record is acknowledged first, or a poll comes first.
    for (session, poll_first) in [("s1", false), ("s2", true)] {
        env.brief(session, json!({})).await;
        let id = env.rule(&format!("Juniper {session} lathe rule")).await;
        let (_, receipts) = env.cards(&env.token, session, json!({})).await;
        assert_eq!(receipts.len(), 1, "{session}");
        env.shown_by_an_older_server(session, &id).await;
        // The session used the rule there, too.
        env.sql(
            "UPDATE session_shown SET used_at = now() WHERE session_id = $1 AND memory_id = $2",
            &[session, &id],
        )
        .await;
        env.sql(
            "UPDATE push_usage SET used = used + 1 WHERE memory_id = $1",
            &[&id],
        )
        .await;
        if poll_first {
            assert_eq!(env.cards(&env.token, session, json!({})).await.0, "");
        }
        assert_eq!(
            env.acked(&env.token, session, json!({}), &receipts).await,
            ["confirmed"],
            "{session}"
        );
        env.app
            .post(
                "get",
                json!({"ids": [id], "session_id": session}),
                &env.token,
            )
            .await;
        assert_eq!(
            (env.push_usage(&id).await, env.shown(&id).await),
            ((1, 1), 1),
            "{session}"
        );
    }
    // A new wording since the offer is cancelled, whatever the older server showed.
    env.brief("s3", json!({})).await;
    let id = env.rule("Kelp mortar rule").await;
    let (_, receipts) = env.cards(&env.token, "s3", json!({})).await;
    env.shown_by_an_older_server("s3", &id).await;
    env.reword(&id, "Mix the kelp mortar wet").await;
    assert_eq!(
        env.acked(&env.token, "s3", json!({}), &receipts).await,
        ["cancelled"]
    );
    env.app.finish().await;
}
