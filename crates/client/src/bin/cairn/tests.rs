use super::{TokenInput, started_bare_by_a_hook, token_input};

#[test]
fn token_input_falls_back_when_the_terminal_cannot_hide() {
    assert_eq!(token_input(false, || unreachable!()), TokenInput::Piped);
    assert_eq!(token_input(true, || true), TokenInput::Hidden);
    assert_eq!(token_input(true, || false), TokenInput::Visible);
}

#[test]
fn cli_usage_lists_only_kept_commands() {
    for gone in [
        "capture",
        "why-changed",
        "resume",
        "lesson",
        "export",
        "project-",
    ] {
        assert!(!super::USAGE.contains(gone), "{gone}");
    }
    for kept in [
        "setup", "init", "import", "update", "doctor", "mcp", "search", "get", "save", "feedback",
        "forget",
    ] {
        assert!(super::USAGE.contains(&format!("cairn {kept}")), "{kept}");
    }
}

#[test]
fn only_a_piped_bare_start_on_windows_is_taken_for_a_hook() {
    assert!(started_bare_by_a_hook(&[], false, true));
    // A terminal keeps the usage text, and macOS and Linux never get the args form.
    assert!(!started_bare_by_a_hook(&[], true, true));
    assert!(!started_bare_by_a_hook(&[], false, false));
    assert!(!started_bare_by_a_hook(&["doctor".into()], false, true));
}
