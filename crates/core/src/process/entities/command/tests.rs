use super::*;

#[test]
fn argv_prefixes_keep_quotes_and_unwrap_known_invocations() {
    assert_eq!(
        command_prefixes("sudo env X=1 caffeinate -i cargo test --workspace && cargo build"),
        ["cargo test", "cargo test --workspace"]
    );
    assert_eq!(
        command_prefixes("python3 \"scripts/build | check.py\" --fast"),
        [
            "python3 'scripts/build | check.py'",
            "python3 'scripts/build | check.py' --fast"
        ]
    );
    assert_eq!(
        command_files("caffeinate -i python3 'scripts/build assets.py'"),
        ["scripts/build assets.py"]
    );
    assert!(!command_prefixes("cargo build").contains(&"cargo test".into()));
    assert!(!command_prefixes("cargo test -p core").contains(&"cargo test -p".into()));
    assert!(command_prefixes("sudo -E cargo test").is_empty());
    assert!(command_prefixes("python3 'unclosed").is_empty());
}

#[test]
fn prose_needs_an_unambiguous_command() {
    for text in [
        "Run cargo test --workspace",
        "$ just deploy",
        "git status",
        "python3 'build assets.py'",
    ] {
        assert!(documented_command(text, false).is_some(), "{text}");
    }
    for text in [
        "Cargo is on deck",
        "git is installed",
        "We use docker on this project",
    ] {
        assert!(documented_command(text, false).is_none(), "{text}");
    }
}
