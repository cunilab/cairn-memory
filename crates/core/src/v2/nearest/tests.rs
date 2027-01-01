use super::*;

fn words(words: &[f64]) -> Shared {
    Shared {
        words: words.to_vec(),
        ..Shared::default()
    }
}

#[test]
fn one_rare_word_says_more_than_many_common_ones() {
    assert!((rarity(70, 1) - 1.0).abs() < 1e-9 && (rarity(1000, 1) - 1.0).abs() < 1e-9);
    assert!(rarity(1000, 500) < 0.2);
    let rare = words(&[1.0]).points().unwrap();
    let common = words(&[0.2; 12]).points().unwrap();
    assert!(rare > 2.0 * common, "{rare} {common}");
}

/// The example of the docs.
#[test]
fn the_three_of_the_docs_come_in_their_order() {
    let near = Shared {
        same_topic: true,
        ..words(&[0.72, 0.68, 0.86])
    };
    let topic = Shared {
        same_topic: true,
        ..words(&[0.44, 0.68])
    };
    let other = words(&[0.72]);
    let points: Vec<_> = [near, topic, other]
        .iter()
        .map(|s| s.points().unwrap())
        .collect();
    assert_eq!(
        points
            .iter()
            .map(|p| (p * 100.0).round() / 100.0)
            .collect::<Vec<_>>(),
        [2.06, 1.4, 0.72]
    );
    assert_eq!(Shared::default().points(), None, "nothing in common");
}

#[test]
fn names_negations_and_keys() {
    let found =
        names("Run `npm test` after src/limits.toml, never with SQLX_OFFLINE or SaveInput 4.0.");
    let found: Vec<_> = found.iter().map(String::as_str).collect();
    assert_eq!(
        found,
        ["npm test", "saveinput", "sqlx_offline", "src/limits.toml"]
    );
    assert!(
        is_negated("Never deploy on Friday")
            && is_negated("Jangan deploy")
            && !is_negated("Deploy on Friday")
    );
    let key = |has| checked_key("limits.toml", Some(has)).map(|(_, key)| key);
    assert_eq!(key("upload_max = \"50MB\"").as_deref(), Some("upload_max"));
    assert_eq!(key("\"react\": \"19.0.0\"").as_deref(), Some("react"));
    assert_eq!(key("use tabs"), None);
    assert_eq!(checked_key("limits.toml", None), None);
}
