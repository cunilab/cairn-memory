use super::*;
use crate::v2::recall::Opening;

fn input(more: Value) -> SaveInput {
    let mut input = json!({
        "kind": "gotcha", "title": "npm test hangs", "summary": "npm test waits for a port. Use npm run test:ci.",
        "reason": "The watcher keeps port 9229."
    });
    input
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    serde_json::from_value(input).unwrap()
}

#[test]
fn a_save_of_0_1_is_a_lesson_and_keeps_its_own_record() {
    let save = save(&input(json!({
        "fields": {"symptom": "hangs", "fix": "test:ci"}, "scope": "project", "evidence": ["ci.yml"],
        "aliases": ["a b c", "d e f", "g h i", "j k l"], "supersedes": "a2cd",
        "applies_when": {"commands": ["npm test"], "agents": ["codex"]}
    })));
    let checked = save.clone().checked().unwrap();
    assert_eq!(
        checked.answer,
        "npm test waits for a port. Use npm run test:ci."
    );
    assert!(
        checked
            .more
            .starts_with("Title: npm test hangs\nReason: The watcher keeps port 9229.")
    );
    assert_eq!(checked.instead_of, ["npm test"]);
    assert_eq!(checked.space, Some(Space::Project));
    assert_eq!(checked.replaces.as_deref(), Some("a2cd"));
    assert_eq!((checked.asks.len(), checked.proof.len()), (3, 1));
    assert!(!checked.topic.is_empty());
    let older = checked.older.unwrap();
    assert!(!older.waits);
    assert_eq!(older.record["kind"], "gotcha");
    assert_eq!(older.record["fields"]["fix"], "test:ci");

    // Also a rule. What was for everybody waits, as it did in 0.1.
    let rule = super::save(&input(
        json!({"kind": "rule", "fields": null, "scope": "global"}),
    ));
    assert!(!rule.rule && rule.said.is_none() && rule.for_role.is_none());
    assert_eq!(rule.space, Some(Space::Me));
    assert!(rule.older.unwrap().waits);
}

#[test]
fn secrets_and_size_are_looked_at_before_anything_is_kept() {
    let long = "d".repeat(8_000);
    let save = save(&input(json!({
        "detail": long, "title": "Deploy", "summary": "Deploy with token=abc123def456ghi789.",
        "fields": {"symptom": "token=abc123def456ghi789"}
    })));
    let whole = format!(
        "{} {}",
        serde_json::to_string(&save).unwrap(),
        save.older.as_ref().unwrap().record
    );
    assert!(!whole.contains("abc123def456"), "{whole}");
    assert_eq!(save.more.chars().count(), MAX_MORE);
    assert!(save.checked().is_ok());
}

#[test]
fn the_title_of_an_answer_is_its_first_sentence() {
    assert_eq!(
        title("Staging runs on port 4100. Ask Sam."),
        "Staging runs on port 4100"
    );
    let long = title(&"word ".repeat(40));
    assert!(
        long.chars().count() <= 80 && long.ends_with("word…"),
        "{long}"
    );
}

fn item(code: &str, answer: &str, rule: bool) -> Item {
    Item {
        code: code.into(),
        answer: answer.into(),
        rule,
        ..Item::default()
    }
}

#[test]
fn an_opening_fits_into_the_old_limits() {
    let mut told = Told {
        items: vec![
            item("aaaa", "Never push to main.", true),
            item("bbbb", "Staging runs on port 4100.", false),
        ],
        opening: Some(Opening {
            work: vec!["wwww Move the cart  next: write the tests".into()],
            topics: Some("Gateway 4, Cart 2".into()),
            ..Opening::default()
        }),
        ..Told::default()
    };
    let filled = brief(&told, 1_200);
    assert_eq!(
        filled.parts.concat(),
        format!(
            "{FIRST}wwww Move the cart  next: write the tests\naaaa Never push to main.\nbbbb Staging runs on port 4100.\n"
        )
    );
    assert_eq!(filled.shown.len(), 2);

    // Too many rules: the first ones, and a line that says how to find the others. No lessons, but their topics.
    let long = "a rule that needs its words ".repeat(4);
    told.items = (0..40)
        .map(|n| item(&format!("a{n:03}"), &long, n < 30))
        .collect();
    let filled = brief(&told, 1_200);
    let text = filled.parts.concat();
    assert!(text.len() <= 1_200, "{}", text.len());
    assert!(text.contains("more rules don't fit here"), "{text}");
    assert!(filled.shown.len() > 5 && !text.contains("a030"));
    assert!(
        brief(
            &Told {
                opening: Some(Opening::default()),
                ..Told::default()
            },
            1_200
        )
        .parts
        .is_empty()
    );
}

#[test]
fn cards_keep_the_order_and_the_budget() {
    let found = |code: &str, state: State| Found {
        code: code.into(),
        answer: "Staging runs on port 4100. Ask Sam.".into(),
        rule: false,
        warns: false,
        by_person: false,
        state,
        replaced_by: (state == State::Replaced).then(|| "bbbb".to_owned()),
        project: None,
        record: None,
    };
    let all = [
        found("bbbb", State::Current),
        found("aaaa", State::Replaced),
    ];
    let cards = cards(&all, None, 5, None);
    assert_eq!(cards.results[1].label.as_deref(), Some("replaced by bbbb"));
    assert!(cards.results[0].score > cards.results[1].score);
    assert_eq!(super::cards(&all, None, 1, None).more, 1);
    assert!(
        super::cards(&all, Some(Kind::Rule), 5, None)
            .results
            .is_empty()
    );
    assert_eq!(
        super::cards(&all, Some(Kind::Fact), 5, None).results.len(),
        2
    );
}
