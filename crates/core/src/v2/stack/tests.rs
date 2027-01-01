use super::*;

#[test]
fn the_first_file_decides_and_a_private_name_never_meets_a_public_one() {
    let mut all = Collected::default();
    all.add("Serde_JSON", None, Shelf::Package);
    all.add("serde_json", Some("1.0.140"), Shelf::Package);
    all.add("serde_json", Some("0.9.0"), Shelf::Package);
    all.add("github.com/spf13/cobra", Some("v1.8.1"), Shelf::Package);
    all.add("utils", Some("0.1.0"), Shelf::Thing);
    all.add("utils", Some("3.0.0"), Shelf::Package);
    all.add("postgres", Some("17.2-alpine"), Shelf::Service);
    all.add("with a space", None, Shelf::Package);
    all.add(&"x".repeat(81), None, Shelf::Package);
    all.add("latest", Some("latest"), Shelf::Tool);
    let stack = all.stack();
    stack.checked().unwrap();
    let said: Vec<String> = stack
        .uses
        .iter()
        .map(|it| {
            format!(
                "{} {} {}",
                it.name,
                it.version.as_deref().unwrap_or("-"),
                it.shelf.as_str()
            )
        })
        .collect();
    assert_eq!(
        said,
        [
            "github.com/spf13/cobra 1.8.1 package",
            "latest - tool",
            "own/utils 0.1.0 thing",
            "postgresql 17.2-alpine service",
            "serde_json 1.0.140 package",
            "utils 3.0.0 package",
        ]
    );
}

#[test]
fn the_server_takes_only_what_a_lock_file_could_say() {
    let one = |name: &str, version: Option<&str>, shelf| Stack {
        uses: vec![Used {
            name: name.into(),
            version: version.map(str::to_owned),
            shelf,
        }],
    };
    assert!(one("sqlx", Some("0.8.1"), Shelf::Package).checked().is_ok());
    for wrong in [
        one("SQLx", None, Shelf::Package),
        one("a b", None, Shelf::Package),
        one("own/pay", None, Shelf::Package),
        one("pay", None, Shelf::Thing),
        one("dr-ivan", None, Shelf::Person),
        one("testing", None, Shelf::Practice),
        one("sqlx", Some("v0.8"), Shelf::Package),
    ] {
        assert!(wrong.checked().is_err(), "{wrong:?}");
    }
}
