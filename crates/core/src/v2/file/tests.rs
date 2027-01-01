use super::*;

#[test]
fn the_kind_comes_from_the_content() {
    assert_eq!(kind_of(b"%PDF-1.7\n\xe2\xe3"), "application/pdf");
    assert_eq!(kind_of(b"\x89PNG\r\n\x1a\n\0\0"), "image/png");
    assert_eq!(
        kind_of(b"PK\x03\x04\x14\0\x06\0[Content_Types].xml...word/document.xml"),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    );
    assert_eq!(kind_of(b"PK\x03\x04\x14\0notes.txt"), "application/zip");
    assert_eq!(kind_of("Größe: 3 €".as_bytes()), "text/plain");
    // The head ends in the middle of a character.
    assert_eq!(kind_of(&"Größe".as_bytes()[..3]), "text/plain");
    assert_eq!(kind_of(b""), "text/plain");
    assert_eq!(kind_of(b"\0\x01\x02"), "application/octet-stream");
}

#[test]
fn files_of_keys_are_known_by_their_name() {
    for path in [
        "/home/sam/app/.env",
        ".env.production",
        "/Users/sam/.ssh/config",
        "C:\\Users\\sam\\.ssh\\id_ed25519",
        "certs/server.pem",
        "server.key",
        "/Users/sam/Library/Application Support/Google/Chrome/Default/Cookies",
        "/home/sam/.aws/credentials",
    ] {
        assert!(holds_keys(path, "text/plain"), "{path}");
    }
    for path in [
        ".env.example",
        "/home/sam/code/firefox/readme.md",
        "src/keys.rs",
        "id_rsa.pub",
        "Invoice.pdf",
    ] {
        assert!(!holds_keys(path, "text/plain"), "{path}");
    }
    assert!(!holds_keys("Talk.key", "application/zip"));
}

#[test]
fn a_text_with_a_secret_is_known_and_code_about_secrets_is_not_one() {
    for (text, name) in [
        ("db:\n  password: hunter-two\n", "config.yaml"),
        ("{\"api_key\": \"abcdef\"}", "settings.json"),
        ("url = postgres://app:k3yb0ard@db/x", "notes.txt"),
        ("the token=9f8e7d6c5b4a works", "notes.md"),
        ("-----BEGIN OPENSSH PRIVATE KEY-----\nb3Blbn", "a.txt"),
        ("AKIAABCDEFGHIJKLMNOP", "a.csv"),
    ] {
        assert!(has_secret(text, name), "{text}");
    }
    for (text, name) in [
        ("fn sign_in(password: String, token: &str)", "auth.rs"),
        ("let password = hash(input);", "auth.rs"),
        ("Password: ••••••••", "manual.md"),
        ("api_key: ${API_KEY}", "config.yaml"),
        ("token: <your token>", "readme.md"),
        ("Total: 1,250.00 EUR, due 2027-01-31", "invoice.txt"),
        ("mail sam@example.com, git@github.com:acme/shop", "a.txt"),
        ("password: changeme", "config.yaml"),
    ] {
        assert!(!has_secret(text, name), "{text}");
    }
}

#[test]
fn a_copy_gets_a_name_that_this_system_allows() {
    assert_eq!(local_name("a:b.pdf", true), "a_b.pdf");
    assert_eq!(local_name("a:b.pdf", false), "a:b.pdf");
    assert_eq!(local_name("../x", false), ".._x");
    assert_eq!(local_name("..", false), "file");
    assert_eq!(local_name("con.txt", true), "_con.txt");
    assert_eq!(local_name("COM1", true), "_COM1");
    assert_eq!(local_name("common.txt", true), "common.txt");
    assert_eq!(local_name("end. ", true), "end");
    let long = local_name(&format!("{}.pdf", "請".repeat(190)), false);
    assert!(long.len() <= 240 && long.ends_with("請.pdf"));
}

#[test]
fn sizes_and_marks_read_well() {
    for (bytes, text) in [
        (0, "0 bytes"),
        (999, "999 bytes"),
        (1_000, "1 KB"),
        (340_400, "340 KB"),
        (2_000_000, "2 MB"),
        (2_340_000, "2.3 MB"),
        (999_600, "1 MB"),
        (5_000_000_000, "5 GB"),
    ] {
        assert_eq!(size_text(bytes), text);
    }
    let file = |name: &str, state| FileOf {
        name: name.into(),
        size: Some(2_000_000),
        on: Some("sam-laptop".into()),
        state,
        ..FileOf::default()
    };
    let one = [file("Invoice.pdf", FileState::Here)];
    assert_eq!(mark(&one).unwrap(), "file Invoice.pdf 2 MB");
    let two = [
        file("a.png", FileState::OnItsWay),
        file("b.png", FileState::Here),
    ];
    assert_eq!(
        mark(&two).unwrap(),
        "2 files: a.png still on sam-laptop and 1 more"
    );
    assert_eq!(mark(&[]), None);
}
