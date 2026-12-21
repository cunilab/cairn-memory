use super::{Fields, Kind};
use crate::error::Error;
use serde_json::json;

fn message(result: Result<Fields, Error>) -> String {
    match result {
        Err(Error::Validation(text)) => text,
        other => panic!("{other:?}"),
    }
}

#[test]
fn decision_alternatives_must_be_a_list() {
    assert_eq!(
        message(Fields::parse(
            Kind::Decision,
            Some(json!({"alternatives": "A or B"}))
        )),
        "fields for decision: alternatives must be a list of texts, like [\"first\", \"second\"]. Decision fields: context (text), alternatives (list of texts), consequences (text)."
    );
}

#[test]
fn fact_rejects_an_unknown_field() {
    assert_eq!(
        message(Fields::parse(Kind::Fact, Some(json!({"analyst": "x"})))),
        "fields for fact: \"analyst\" is not a fact field. Fact fields: source (text). Put anything else in detail."
    );
}

#[test]
fn note_has_no_fields() {
    let text = message(Fields::parse(Kind::Note, Some(json!({"x": "y"}))));
    assert!(text.contains("Note fields: none."), "{text}");
}

#[test]
fn gotcha_fix_must_be_text() {
    let text = message(Fields::parse(Kind::Gotcha, Some(json!({"fix": 3}))));
    assert!(text.contains("fix must be text"), "{text}");
}

#[test]
fn decision_and_procedure_round_trip() {
    let decision = json!({
        "context": "release night",
        "alternatives": ["ship", "wait"],
        "consequences": "users see the change"
    });
    let parsed = Fields::parse(Kind::Decision, Some(decision.clone())).unwrap();
    assert_eq!(parsed.to_json(), decision);
    let procedure = json!({
        "steps": ["build", "ship"],
        "when": "on release"
    });
    let parsed = Fields::parse(Kind::Procedure, Some(procedure.clone())).unwrap();
    assert_eq!(parsed.to_json(), procedure);
}
#[test]
fn save_normalization_can_join_a_legacy_preference_field_without_changing_strict_parsing() {
    let raw = Some(json!({"example": ["first", "second"]}));
    assert!(Fields::parse(Kind::Preference, raw.clone()).is_err());
    let mut normalized = raw;
    Fields::normalize_save(Kind::Preference, &mut normalized);
    assert_eq!(normalized, Some(json!({"example": "first; second"})));
}
