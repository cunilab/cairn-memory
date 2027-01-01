use super::*;
use serde_json::json;

fn save(fields: serde_json::Value) -> Result<Save, Refusal> {
    let mut all = json!({"answer": "Uploads are limited to 50 MB.", "topic": "Uploads"});
    all.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    serde_json::from_value::<Save>(all).unwrap().checked()
}

fn why(fields: serde_json::Value) -> Why {
    let shown = fields.to_string();
    match save(fields) {
        Ok(saved) => panic!("{shown}: {saved:?}"),
        Err(refusal) => refusal.why,
    }
}

#[test]
fn text_that_is_too_long_is_refused_with_its_length_and_never_cut() {
    let limits = [
        ("answer", json!("ä".repeat(240)), json!("ä".repeat(241))),
        ("topic", json!("x".repeat(40)), json!("x".repeat(41))),
        ("more", json!("x".repeat(8000)), json!("x".repeat(8001))),
        ("said", json!("x".repeat(300)), json!("x".repeat(301))),
        (
            "instead_of",
            json!(["x".repeat(128)]),
            json!(["x".repeat(129)]),
        ),
        (
            "instead_of",
            json!(["a", "b", "c"]),
            json!(["a", "b", "c", "d"]),
        ),
        ("proof", json!(["x".repeat(300)]), json!(["x".repeat(301)])),
        ("proof", json!(["a"].repeat(5)), json!(["a"].repeat(6))),
        ("asks", json!(["x".repeat(120)]), json!(["x".repeat(121)])),
        ("asks", json!(["abc"].repeat(3)), json!(["abc"].repeat(4))),
        (
            "because",
            json!(["k7fq"].repeat(5)),
            json!(["k7fq"].repeat(6)),
        ),
        (
            "check",
            json!([{"path": "a", "has": "x".repeat(200)}]),
            json!([{"path": "a", "has": "x".repeat(201)}]),
        ),
        (
            "check",
            json!([{"path": "a"}, {"path": "b"}, {"path": "c"}]),
            json!([{"path": "a"}, {"path": "b"}, {"path": "c"}, {"path": "d"}]),
        ),
    ];
    for (field, fits, over) in limits {
        save(json!({field: fits})).unwrap_or_else(|refusal| panic!("{field}: {refusal}"));
        assert_eq!(why(json!({field: over})), Why::TooLong, "{field}");
    }
    let refusal = save(json!({"answer": "x".repeat(250)})).unwrap_err();
    assert!(
        refusal.text.contains("250") && refusal.text.contains("240"),
        "{refusal}"
    );
}

#[test]
fn an_answer_is_one_line_and_holds_no_secret() {
    let saved = save(json!({
        "answer": " Sign in\n with  password=hunter2hunter2 ",
        "more": "first\nsecond\u{7}",
        "instead_of": ["npm   test", "npm test"],
    }))
    .unwrap();
    assert!(saved.answer.starts_with("Sign in with ") && !saved.answer.contains("hunter2"));
    assert_eq!(saved.more, "first\nsecond");
    assert_eq!(saved.instead_of, ["npm test"]);
}

#[test]
fn a_check_stays_in_the_project_and_holds_no_secret() {
    let saved =
        save(json!({"check": [{"path": ".\\src\\limits.toml", "has": " upload_max  = \"50MB\""}]}));
    assert_eq!(
        saved.unwrap().check,
        [Check {
            path: "src/limits.toml".into(),
            has: Some("upload_max = \"50MB\"".into())
        }]
    );
    for path in [
        "../x",
        "a/../../x",
        "/etc/passwd",
        "C:\\x",
        "c:/x",
        "",
        "a\nb",
    ] {
        assert_eq!(
            why(json!({"check": [{"path": path}]})),
            Why::Validation,
            "{path}"
        );
    }
    assert_eq!(
        why(json!({"check": [{"path": "a", "has": "two\nlines"}]})),
        Why::Validation
    );
    let secret = json!({"check": [{"path": ".env", "has": "password = hunter2hunter2"}]});
    assert_eq!(why(secret), Why::CheckHasSecret);
    assert_eq!(
        Check::parse("a.toml: b: c"),
        Check {
            path: "a.toml".into(),
            has: Some("b: c".into())
        }
    );
    assert_eq!(
        Check::parse("Cargo.lock"),
        Check {
            path: "Cargo.lock".into(),
            has: None
        }
    );
}

#[test]
fn only_a_rule_blocks_or_is_for_somebody() {
    assert_eq!(why(json!({"for": "main"})), Why::Validation);
    assert_eq!(
        why(json!({"stop": true, "instead_of": ["npm"]})),
        Why::Validation
    );
    assert_eq!(why(json!({"rule": true, "stop": true})), Why::Validation);
    save(json!({"rule": true, "stop": true, "instead_of": ["npm"], "for": "Codex"})).unwrap();
    for fields in [json!({"rule": true}), json!({"general": true})] {
        let mut fields = fields;
        fields["outside"] = json!(true);
        assert_eq!(why(fields), Why::FromOutside);
    }
    assert_eq!(
        why(json!({"project": "Shop", "check": [{"path": "a"}]})),
        Why::Validation
    );
}

#[test]
fn the_same_words_have_one_name() {
    let hash = |answer: &str, rule| answer_hash(answer, rule);
    assert_eq!(hash("Use  pnpm.", false), hash("use PNPM", false));
    assert_ne!(hash("Use pnpm", false), hash("Use npm", false));
    assert_ne!(
        hash("Use pnpm", false),
        hash("Use pnpm", true),
        "a person made it a rule"
    );
}

#[test]
fn a_lesson_that_travels_is_bare() {
    let bare = json!({"general": true, "about": "SQLx"});
    assert_eq!(save(bare.clone()).unwrap().keeps_it_here(), None);
    assert_eq!(save(bare.clone()).unwrap().about.as_deref(), Some("sqlx"));
    for (field, value) in [
        ("more", json!("x")),
        ("proof", json!(["x"])),
        ("said", json!("x")),
        ("rule", json!(true)),
    ] {
        let mut fields = bare.clone();
        fields[field] = value;
        assert!(save(fields).unwrap().keeps_it_here().is_some(), "{field}");
    }
}

#[test]
fn days_subjects_and_codes_are_real_ones() {
    for day in ["2027-01-31", "2028-02-29", "2000-02-29"] {
        assert!(is_day(day), "{day}");
    }
    for day in [
        "2027-02-29",
        "1900-02-29",
        "2027-13-01",
        "2027-00-10",
        "2027-1-31",
        "tomorrow",
        "2027-01-32",
        "2027-01-00",
    ] {
        assert!(!is_day(day), "{day}");
    }
    for name in ["sqlx", "@acme/pay", "c++", "github-actions", "Dr Ivan"] {
        subject(name).unwrap();
    }
    for name in ["", "-x", "a b\u{e9}", &"x".repeat(81)] {
        assert!(subject(name).is_err(), "{name}");
    }
    assert_eq!(why(json!({"replaces": "main"})), Why::NotFound);
    save(json!({"replaces": "mem_abc", "because": ["k7fq"]})).unwrap();
}
