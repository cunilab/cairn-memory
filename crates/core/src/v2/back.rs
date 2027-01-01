//! The way back: how a memory of 0.2.0 stands in the table of 0.1, and what the next move makes of a change
//! that somebody made there.

use super::older::title;
use super::{Reason, State};
use crate::account::AGENTS;
use crate::memory::Kind;
use crate::memory::identity::{evidence_hash, identity_hash};
use crate::memory::validate::DETAIL_MAX;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// The columns of `items` that become text in 0.1.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Item {
    pub code: String,
    pub answer: String,
    pub more: String,
    pub rule: bool,
    pub said: Option<String>,
    pub for_role: Option<String>,
    pub instead_of: Vec<String>,
    pub proof: Vec<String>,
    /// What a program of 0.1 sent, when one saved it.
    pub record: Option<Value>,
}

/// The same words as columns of `memories`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    pub code: String,
    pub kind: Kind,
    pub title: String,
    pub summary: String,
    pub reason: String,
    pub detail: String,
    pub fields: Value,
    pub evidence: Vec<String>,
    pub applies_when: Option<Value>,
    pub evidence_hash: String,
    pub identity_hash: String,
}

pub fn row(item: &Item) -> Row {
    let sent = item.record.as_ref().filter(|it| it["kind"].is_string());
    let text = |name: &str| sent.and_then(|it| it[name].as_str()).map(str::to_owned);
    let kind = sent
        .and_then(|it| serde_json::from_value(it["kind"].clone()).ok())
        .unwrap_or(match (item.rule, item.instead_of.is_empty()) {
            (true, _) => Kind::Rule,
            (_, false) => Kind::Gotcha,
            _ => Kind::Fact,
        });
    let agent = item
        .for_role
        .as_deref()
        .filter(|role| AGENTS.contains(role));
    // 0.1 knows agents and no other roles, so the words say who the rule is for.
    let summary = match item.for_role.as_deref().filter(|_| agent.is_none()) {
        Some(role) => format!("Only for {role}: {}", item.answer),
        None => item.answer.clone(),
    };
    let (title, summary) = (
        text("title").unwrap_or_else(|| title(&item.answer)),
        text("summary").unwrap_or(summary),
    );
    let fields = sent
        .map(|it| it["fields"].clone())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let when = (agent.is_some() || (!item.rule && !item.instead_of.is_empty())).then(|| {
        let mut when = json!({});
        if let Some(agent) = agent {
            when["agents"] = json!([agent]);
        }
        if !item.rule && !item.instead_of.is_empty() {
            when["commands"] = json!(item.instead_of);
        }
        when
    });
    Row {
        code: item.code.clone(),
        reason: text("reason").unwrap_or_else(|| match &item.said {
            Some(said) => format!("The person said: {said}"),
            None => String::new(),
        }),
        detail: text("detail")
            .unwrap_or_else(|| item.more.clone())
            .chars()
            .take(DETAIL_MAX)
            .collect(),
        evidence_hash: evidence_hash(&item.proof),
        identity_hash: identity_hash(kind, &title, &summary, &fields),
        evidence: item.proof.clone(),
        applies_when: when,
        kind,
        title,
        summary,
        fields,
    }
}

/// `status` and `stale_cause` of 0.1. Nothing for what only 0.2.0 knows: history that the move made.
pub fn standing(
    state: State,
    reason: Option<Reason>,
) -> Option<(&'static str, Option<&'static str>)> {
    Some(match (state, reason) {
        (State::Retired, Some(Reason::Moved)) => return None,
        // Its end date is in the past, so 0.1 doesn't show it either.
        (State::Current, _) | (State::Retired, Some(Reason::Until)) => ("active", None),
        (State::Waiting, _) => ("held", None),
        (State::Disputed, Some(Reason::Check)) => ("active", Some("missing")),
        (State::Disputed, _) => ("active", Some("feedback")),
        (State::Replaced, _) => ("superseded", None),
        (State::Retired, _) => ("forgotten", None),
    })
}

/// What somebody changed in 0.1 after the way back. `replaced` is true when the newer one is known.
pub fn again(status: &str, stale_cause: Option<&str>, replaced: bool) -> (State, Option<Reason>) {
    match (status, stale_cause) {
        ("forgotten", _) => (State::Retired, Some(Reason::Forgotten)),
        ("superseded", _) if replaced => (State::Replaced, None),
        ("superseded", _) => (State::Retired, Some(Reason::Moved)),
        ("held", _) => (State::Waiting, Some(Reason::Automated)),
        ("stale", _) | (_, Some(_)) => (State::Disputed, Some(Reason::Wrong)),
        _ => (State::Current, None),
    }
}

#[cfg(test)]
mod tests;
