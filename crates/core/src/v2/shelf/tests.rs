use super::*;

#[test]
fn the_shelf_follows_from_the_subject() {
    for (subject, shelf) in [
        ("rust", Shelf::Language),
        ("pnpm", Shelf::Tool),
        ("postgresql", Shelf::Service),
        ("claude-code", Shelf::Platform),
        ("testing", Shelf::Practice),
        ("sqlx", Shelf::Practice),
    ] {
        assert_eq!(of(subject, false), shelf, "{subject}");
    }
    assert_eq!(
        of("dr-ivan", true),
        Shelf::Thing,
        "a chat knows people and things"
    );
}

#[test]
fn a_lesson_that_travels_names_nothing_of_the_project() {
    let private: Vec<String> = ["Harbor", "acme", "ann.lee", "qa"].map(Into::into).into();
    let stays = |text: &str| private_word(text, &[], &private);
    for text in [
        "Harbor needs sqlx 0.8",
        "Ask ann.lee before a release",
        "Use https://wiki.example.test/sqlx",
        "The server db.acme-shop.com is slow",
        "Connect to 10.0.0.12 first",
        "Write to ops@example.test",
        "Change src/db/pool.rs too",
        "The log is in /var/log/app",
        "See ~/notes/x",
        "Look at config/limits.toml",
        "We use sqlx 0.8",
        "Migrasi kami pakai sqlx",
        "Don't change our lockfile",
    ] {
        assert!(stays(text).is_some(), "{text}");
    }
    for text in [
        "Run `cargo sqlx prepare` after every query change, or the offline build fails.",
        "In sqlx 0.8 a transaction needs `&mut *tx`.",
        "pnpm refuses a changed lock file in CI. Run `pnpm install` and commit pnpm-lock.yaml.",
        "TCP/IP keepalive and/or a pooler help on PostgreSQL 17.2.",
        "Import from `@scope/name` needs an exports field.",
        "Harbors and equality aren't names of it",
    ] {
        assert_eq!(stays(text), None, "{text}");
    }
    let asks = ["how does harbor deploy".to_owned()];
    assert!(
        private_word("Deploy with a tag", &asks, &private).is_some(),
        "search words travel too"
    );
}

#[test]
fn a_private_package_is_known_by_its_name_and_its_owner() {
    let private: Vec<String> = [
        "own/@acme/pay",
        "own/github.com/harbor/till",
        "own/server",
        "own/kelp",
    ]
    .map(Into::into)
    .into();
    let stays = |text: &str| private_word(text, &[], &private);
    for text in [
        "`@acme/pay` needs Node 22",
        "Acme publishes with pnpm",
        "harbor pins Go",
        "Run kelp before sqlx",
    ] {
        assert!(stays(text).is_some(), "{text}");
    }
    assert_eq!(
        stays("A server needs `listen_addresses` to take part"),
        None
    );
}
