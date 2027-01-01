use super::*;

#[test]
fn every_reason_is_told_in_words() {
    let about = Explained {
        code: "k7fq".into(),
        answer: "Uploads are limited to 50 MB.".into(),
        now: vec![Left::Replaced, Left::Quiet],
        replaced_by: Some("x2fa".into()),
        quiet_for: vec!["npm install".into()],
        moments: vec![
            Happened {
                moment: Moment::Message,
                shown: false,
                why: Some(Left::WeakMatch),
                command: None,
                times: 3,
                last_at: 1_798_675_200,
            },
            Happened {
                moment: Moment::Mistake,
                shown: true,
                why: None,
                command: Some("npm install".into()),
                times: 1,
                last_at: 1_798_588_800,
            },
        ],
        ..Explained::default()
    };
    assert_eq!(
        text(&about),
        "k7fq Uploads are limited to 50 MB.\n\
         now: a newer one took its place: x2fa\n\
         now: it warned before this command in two sessions, and the command worked: `npm install`\n\
         2026-12-31 at a message: it was close, but under the limit (3 times)\n\
         2026-12-30 at a command it warns of, `npm install`: shown\n"
    );
    let nothing = Explained {
        code: "k7fq".into(),
        answer: "a".into(),
        ..Explained::default()
    };
    assert_eq!(
        text(&nothing),
        "k7fq a\nit wasn't close to anything in the last 7 days\n"
    );
}
