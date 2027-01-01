use super::*;
use crate::memory::Fields;
use crate::v2::moved::{self, Beside, Old};

fn item(more: Value) -> Item {
    let mut all = json!({
        "code": "a2cd", "answer": "Staging runs on port 4100. Ask Sam.", "more": "Seen in compose.yaml.", "rule": false,
        "said": null, "for_role": null, "instead_of": [], "proof": ["compose.yaml"], "record": null
    });
    all.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    serde_json::from_value(all).unwrap()
}

#[test]
fn a_lesson_a_warning_and_a_rule() {
    let fact = row(&item(json!({})));
    assert_eq!(fact.kind, Kind::Fact);
    assert_eq!(fact.title, "Staging runs on port 4100");
    assert_eq!(fact.summary, "Staging runs on port 4100. Ask Sam.");
    assert_eq!(fact.detail, "Seen in compose.yaml.");
    assert_eq!(fact.applies_when, None);

    let warning = row(&item(json!({"instead_of": ["npm test"]})));
    assert_eq!(warning.kind, Kind::Gotcha);
    assert_eq!(
        warning.applies_when,
        Some(json!({"commands": ["npm test"]}))
    );
    assert_ne!(warning.identity_hash, fact.identity_hash);

    let rule = json!({"rule": true, "said": "never push to main", "instead_of": ["git push"]});
    let rule = row(&item(rule));
    assert_eq!(rule.kind, Kind::Rule);
    assert_eq!(rule.reason, "The person said: never push to main");
    // A rule counts always, not only for one command.
    assert_eq!(rule.applies_when, None);
    for row in [&fact, &warning, &rule] {
        assert!(Fields::parse(row.kind, Some(row.fields.clone())).is_ok());
    }
}

#[test]
fn who_a_rule_is_for_stays_readable() {
    let codex = row(&item(json!({"rule": true, "for_role": "codex"})));
    assert_eq!(codex.applies_when, Some(json!({"agents": ["codex"]})));
    assert!(!codex.summary.contains("Only for"));
    let worker = row(&item(json!({"rule": true, "for_role": "worker"})));
    assert_eq!(worker.applies_when, None);
    assert!(worker.summary.starts_with("Only for worker: Staging"));
}

#[test]
fn what_a_program_of_0_1_sent_comes_back_as_it_was() {
    let record = json!({
        "kind": "decision", "title": "Port", "summary": "We use port 4100.", "reason": "4000 was taken.", "detail": "",
        "fields": {"alternatives": ["4000"]}, "evidence": ["compose.yaml"], "scope": "project"
    });
    let back = row(&item(json!({"record": record})));
    assert_eq!(back.kind, Kind::Decision);
    assert_eq!(
        (&back.title[..], &back.reason[..]),
        ("Port", "4000 was taken.")
    );
    assert_eq!(back.fields, record["fields"]);
    assert_eq!(back.detail, "");
}

/// There and back again is the same standing, for each that 0.1 knows.
#[test]
fn a_standing_survives_both_ways() {
    for (status, cause) in [
        ("active", None),
        ("held", None),
        ("active", Some("feedback")),
        ("superseded", None),
        ("forgotten", None),
    ] {
        let (state, reason) = again(status, cause, true);
        assert_eq!(standing(state, reason), Some((status, cause)));
        // And the move reads it in the same way.
        let old = Old {
            kind: "fact".into(),
            status: status.into(),
            stale_cause: cause.map(str::to_owned),
            ..Old::default()
        };
        let new = moved::item(&old, &Beside::default());
        assert_eq!(
            (new.state, new.state_reason),
            (state, reason),
            "{status} {cause:?}"
        );
    }
    assert_eq!(standing(State::Retired, Some(Reason::Moved)), None);
    assert_eq!(
        standing(State::Retired, Some(Reason::Until)),
        Some(("active", None))
    );
    assert_eq!(
        again("superseded", None, false),
        (State::Retired, Some(Reason::Moved))
    );
}
