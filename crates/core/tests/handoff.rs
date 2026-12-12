use cairn_core::capture::{CaptureKind, Observation, WorkContext};
use cairn_core::process::distill::distill;

#[test]
fn stored_last_request_ends_at_a_word_or_a_valid_character_boundary() {
    let observation = |kind: CaptureKind, text: &str| Observation {
        event_id: format!("event-{}", kind.as_str()),
        session_id: "handoff-test".into(),
        content: text.into(),
        role: kind.role().into(),
        source: kind.as_str().into(),
        kind,
        ok: None,
        content_hash: String::new(),
        context: WorkContext::default(),
        captured_at: 1_790_000_000,
        expires_at: 0,
    };
    let prefix = "Please add coverage for queue retry logic and verify the entire path";
    let cases = [(
        format!("{prefix} {}", "word".repeat(50)),
        format!("{prefix}…"),
    )]
    .into_iter()
    .chain(["x", "漢", "🪨"].into_iter().map(|letter| {
        (
            format!("Now test {}", letter.repeat(140)),
            format!("Now test {}…", letter.repeat(90)),
        )
    }));
    for (request, expected) in cases {
        let handoff = distill(&[
            observation(CaptureKind::Prompt, "Prepare the queue notes"),
            observation(CaptureKind::Edit, "Changed the queue"),
            observation(CaptureKind::Prompt, &request),
        ])
        .handoff
        .unwrap();
        assert_eq!(
            handoff.fields.unwrap()["next_steps"][0],
            format!("Last request: {expected}")
        );
    }
}
