use super::*;

#[test]
fn a_secret_between_two_parts_is_still_seen_whole() {
    let mut lines = Lines::default();
    assert_eq!(lines.add(b"one\npass"), Some("one\n".to_owned()));
    assert_eq!(lines.add(b"word: k3yb"), None);
    assert_eq!(
        lines.add(b"0ard\ntwo"),
        Some("password: k3yb0ard\n".to_owned())
    );
    assert_eq!(lines.rest(), "two");
}

#[test]
fn a_long_name_keeps_its_ending() {
    let name = name_of(Path::new(&format!("/tmp/{}.pdf", "ab".repeat(110))));
    assert_eq!(name.chars().count(), 200);
    assert!(name.ends_with(".pdf"));
    assert_eq!(name_of(Path::new("/tmp/Invoice.pdf")), "Invoice.pdf");
}
