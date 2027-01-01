use super::*;

const CHAT: &str = r#"{"place":{"kind":"chat","id":"00112233445566778899aabbccddeeff"}}"#;

#[test]
fn a_harness_that_says_little_gets_little() {
    let at = At::parse(CHAT).unwrap();
    assert!(!at.owner_speaks() && !at.alone() && !at.private());
    let owner = At::parse(&CHAT.replace("ff\"", "ff\",\"owner\":true")).unwrap();
    assert!(owner.owner_speaks() && !owner.private(), "others may read");
    let alone = At::parse(&CHAT.replace("ff\"", "ff\",\"audience\":\"one\"")).unwrap();
    assert!(!alone.private(), "somebody else speaks");
    let both = CHAT.replace("ff\"", "ff\",\"owner\":true,\"audience\":\"one\"");
    assert!(At::parse(&both).unwrap().private());
}

#[test]
fn a_folder_is_private_and_its_session_the_persons() {
    let at = At::parse(r#"{"session":"s1","project":"prj_a"}"#).unwrap();
    assert!(at.private());
    assert_eq!(at.origin, Origin::Person);
}

#[test]
fn what_it_does_not_know_is_refused() {
    for wrong in [
        "",
        "[]",
        r#"{"who":"me"}"#,
        r#"{"place":{"kind":"chat","id":"00112233445566778899aabbccddeeff","members":3}}"#,
        r#"{"origin":"boss"}"#,
        r#"{"session":""}"#,
        r#"{"session":"a\nb"}"#,
        r#"{"place":{"kind":"chat","id":"+49 170 1234567"}}"#,
        r#"{"project":"prj_a","place":{"kind":"mail","id":"00112233445566778899aabbccddeeff"}}"#,
    ] {
        assert_eq!(
            At::parse(wrong).unwrap_err().why,
            Why::Validation,
            "{wrong}"
        );
    }
}

#[test]
fn the_header_is_one_line_of_ascii_and_reads_back() {
    let at = At {
        session: Some("s".into()),
        checkout: Some("main /home/ann/wörk 🦀".into()),
        origin: Origin::Worker,
        ..At::default()
    };
    let line = at.header();
    assert!(line.is_ascii() && !line.contains('\n'), "{line}");
    assert_eq!(At::parse(&line).unwrap(), at);
    assert_eq!(At::default().header(), "{}");
}
