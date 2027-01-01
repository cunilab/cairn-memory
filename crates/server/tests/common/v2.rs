//! People and agents for the tests of 0.2.0.
#![allow(dead_code)]

use super::App;
use serde_json::{Value, json};

/// An agent of somebody in one place, or a person in the app.
#[derive(Clone)]
pub struct Who {
    pub token: String,
    /// The header `cairn-at`. None in the app.
    pub at: Option<Value>,
}

impl Who {
    pub fn agent(token: &str, at: Value) -> Self {
        Self {
            token: token.into(),
            at: Some(at),
        }
    }

    pub fn app(token: &str) -> Self {
        Self {
            token: token.into(),
            at: None,
        }
    }

    /// The same agent, with other fields in its header.
    pub fn with(&self, more: Value) -> Self {
        let mut at = self.at.clone().unwrap_or_else(|| json!({}));
        at.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        Self {
            at: Some(at),
            ..self.clone()
        }
    }

    pub fn session(&self) -> &str {
        self.at.as_ref().unwrap()["session"].as_str().unwrap()
    }
}

impl App {
    pub async fn v2_send(&self, who: &Who, method: &str, path: &str, body: Value) -> (u16, Value) {
        let at = who.at.as_ref().map(Value::to_string);
        let headers: Vec<(&str, &str)> = at.iter().map(|at| ("cairn-at", at.as_str())).collect();
        self.send_with(
            method,
            &format!("v2/{path}"),
            body,
            Some(&who.token),
            &headers,
        )
        .await
    }

    /// A request that must succeed.
    pub async fn v2(&self, who: &Who, method: &str, path: &str, body: Value) -> Value {
        let (status, reply) = self.v2_send(who, method, path, body.clone()).await;
        assert_eq!(status, 200, "{method} {path} {body}: {reply}");
        reply
    }

    /// The code of a request that must be refused.
    pub async fn refused(&self, who: &Who, method: &str, path: &str, body: Value) -> String {
        let (status, reply) = self.v2_send(who, method, path, body.clone()).await;
        assert!(
            (400..500).contains(&status),
            "{method} {path} {body}: {status} {reply}"
        );
        reply["code"].as_str().unwrap_or_default().to_owned()
    }

    /// Saves a lesson with a topic of its own, and gives its code.
    pub async fn keep(&self, who: &Who, answer: &str, more: Value) -> String {
        let mut save = json!({"answer": answer, "topic": "Tests"});
        save.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        self.v2(who, "POST", "memories", save).await["code"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub async fn settle_v2(&self, who: &Who, code: &str, choice: &str, more: Value) -> Value {
        let mut body = json!({"choice": choice});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        self.v2(who, "POST", &format!("memories/{code}/settle"), body)
            .await
    }

    /// `current`, `waiting` and so on, as this person sees it.
    pub async fn state(&self, who: &Who, code: &str) -> String {
        self.v2(who, "GET", &format!("memories/{code}"), json!(null))
            .await["state"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// The person writes a message to their agent, and the hook sends it.
    pub async fn says(&self, who: &Who, text: &str) {
        let context = match who.at.as_ref().and_then(|at| at.get("project")) {
            Some(project) => json!({"project_id": project}),
            None => json!({}),
        };
        self.post(
            "observe",
            json!({"event_id": cairn_core::id::new_id("e"), "session_id": who.session(), "kind": "prompt",
                   "content": text, "context": context}),
            &who.token,
        )
        .await;
    }
}

/// Ann owns Shop and Farm, and Bob works in Shop.
pub struct World {
    pub app: App,
    pub ann: Who,
    pub ann_app: Who,
    pub bob: Who,
    pub shop: String,
    pub farm: String,
}

pub async fn world() -> Option<World> {
    let app = App::new_v2().await?;
    let ann_web = app.admin("ann").await;
    let bob_web = app.member(&ann_web, "bob").await;
    let (ann, bob) = (
        app.device(&ann_web, "laptop").await,
        app.device(&bob_web, "desk").await,
    );
    let project = async |name: &str| {
        let body = json!({"repository": format!("git.example.test/{name}"), "name": name});
        app.post("projects/init", body, &ann).await["project_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (shop, farm) = (project("Shop").await, project("Farm").await);
    let ann = Who::agent(
        &ann,
        json!({"session": "ann-1", "project": shop, "agent": "claude-code"}),
    );
    let bob = Who::agent(
        &bob,
        json!({"session": "bob-1", "project": shop, "agent": "codex"}),
    );
    app.says(&bob, "Let's look at the shop").await;
    Some(World {
        ann_app: Who::app(&ann_web),
        app,
        ann,
        bob,
        shop,
        farm,
    })
}
