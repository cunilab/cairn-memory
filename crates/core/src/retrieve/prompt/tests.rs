use super::*;

#[test]
fn skips_short_acknowledgements_and_slash_commands() {
    for prompt in [
        "",
        "with sol",
        "Do it now",
        "  /run these tests please",
        "yes, okay, go ahead",
        "please do that",
        "please go on and continue",
    ] {
        assert!(!should_recall(prompt), "{prompt}");
    }
    assert!(should_recall("Please proceed with sol"));
    assert!(should_recall("Explain why tests fail"));
}

#[test]
fn a_named_preference_requires_the_same_cue() {
    assert_eq!(
        named_preference("Please run this with sol", "Sol worker", "Use it with Sol"),
        Some("sol")
    );
    assert_eq!(
        named_preference("Please run this with sol", "Solar worker", "Run with solar"),
        None
    );
    assert_eq!(
        named_preference("Please run this with sol", "Sol worker", "Use Sol"),
        Some("sol")
    );
}

#[test]
fn sentences_split_at_a_stop_before_a_space_or_the_end_and_at_line_breaks() {
    assert_eq!(
        sentences(
            "How do we deploy zorbit now? Answer in one short sentence! Use no tools at all."
        ),
        [
            "How do we deploy zorbit now?",
            "Answer in one short sentence!",
            "Use no tools at all."
        ]
    );
    assert_eq!(
        sentences(
            "first line has four words\nsecond line has four words\r\nthird one also has four"
        ),
        [
            "first line has four words",
            "second line has four words",
            "third one also has four"
        ]
    );
}

#[test]
fn sentences_do_not_split_inside_a_file_name_a_version_or_a_url() {
    let one = "Please open crates/core/memory.rs for 0.1.20 and https://example.com/docs/index.html?page=1.5 today.";
    assert_eq!(sentences(one), [one]);
    // Two sentences, so the name and the version stay whole inside them.
    assert_eq!(
        sentences("Check memory.rs for version 0.1.20 first. Then run the tests again."),
        [
            "Check memory.rs for version 0.1.20 first.",
            "Then run the tests again."
        ]
    );
}

#[test]
fn sentences_need_four_words() {
    assert_eq!(
        sentences("Thanks a lot. How do we deploy zorbit now? Do it. Run the checks after that."),
        ["How do we deploy zorbit now?", "Run the checks after that."]
    );
    assert!(sentences("Fix it now.").is_empty());
}

#[test]
fn sentences_keep_the_first_and_the_last_three() {
    let prompt = (1..=7)
        .map(|n| format!("Sentence number {n} has some words."))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(
        sentences(&prompt),
        [
            "Sentence number 1 has some words.",
            "Sentence number 5 has some words.",
            "Sentence number 6 has some words.",
            "Sentence number 7 has some words."
        ]
    );
    // Four or fewer are all kept.
    assert_eq!(
        sentences("One two three four. Five six seven eight.").len(),
        2
    );
}

#[test]
fn overlong_query_keeps_both_ends_at_utf8_boundaries() {
    let line = format!("Façade réservoir Québec {}.", "é".repeat(900));
    let query =
        format!("Where is the first answer?\n{line}\n{line}\n{line}\nWhere is the last answer?");
    let bounded = bounded_query(&query);
    assert!(bounded.len() <= PROMPT_QUERY_MAX_BYTES);
    assert!(bounded.starts_with("Where is the first answer?\n"));
    assert!(bounded.ends_with("\nWhere is the last answer?"));
    assert_eq!(bounded.lines().count(), 4);
    assert!(bounded.lines().nth(1).unwrap().ends_with('é'));
    assert_eq!(
        bounded_query("Leave this prompt intact."),
        "Leave this prompt intact."
    );
}
