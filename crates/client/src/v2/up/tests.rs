use super::*;
use compose::Images;

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

fn parse(text: &str) -> Result<Options, String> {
    Options::parse(&words(text)).map_err(|error| error.to_string())
}

#[test]
fn options_as_they_stand_in_the_docs() {
    let all = parse("--domain Cairn.Example.com. --backup-to /mnt/backup --port-app=3001").unwrap();
    assert_eq!(all.domain.as_deref(), Some("cairn.example.com"));
    assert_eq!(all.backup_to.as_deref(), Some("/mnt/backup"));
    assert_eq!(
        (all.port_app, all.port_server, all.call),
        (Some(3001), None, Call::Up)
    );
    let proxy = parse("--direct --public-url https://cairn.example.com/agent/").unwrap();
    assert_eq!(
        proxy.public_url.as_deref(),
        Some("https://cairn.example.com")
    );
    for (bad, why) in [
        ("--domain", "needs a value"),
        ("--domain --direct", "needs a value"),
        ("--domain cairn", "isn't a domain name"),
        ("--domain a.b{respond}", "isn't a domain name"),
        ("--domain a.example.com --direct", "only with Docker"),
        (
            "--domain a.example.com --public-url https://a.example.com",
            "not both",
        ),
        ("--public-url http://cairn.example.com", "https"),
        ("--port-app 0", "port number"),
        ("--direct=yes", "unexpected option"),
        ("now", "unexpected option"),
    ] {
        let said = parse(bad).unwrap_err();
        assert!(said.contains(why), "{bad}: {said}");
    }
}

#[test]
fn settings_come_back_as_they_were() {
    let mut settings = Settings::default();
    for (name, value) in [
        ("CAIRN_BACKUP_TO", "/mnt/it's $HOME\\new \"disk\" #1"),
        (
            "CAIRN_DATABASE_URL",
            "postgres://cairn:p%40$$@db:5432/cairn?a=b",
        ),
        ("CAIRN_USER", ""),
    ] {
        settings.set(name, value);
    }
    assert_eq!(Settings::parse(&settings.text()), settings);
    assert_eq!(settings.get("CAIRN_USER"), None);
    // Somebody wrote a line by hand.
    let by_hand = Settings::parse("# a note\n\nCAIRN_PORT_APP = 3001\n");
    assert_eq!(by_hand.get("CAIRN_PORT_APP"), Some("3001"));
}

fn images() -> Images {
    Images {
        server: "server:v1".to_owned(),
        web: "web:v1".to_owned(),
    }
}

fn read(text: &str) -> Value {
    yaml_serde::from_str(text).expect("the file is YAML")
}

#[test]
fn only_this_computer_reaches_the_containers() {
    let mut settings = Settings::default();
    keep(&mut settings, &parse("--port-app 3001").unwrap()).unwrap();
    let file = read(&compose::own(&settings, &images()));
    let services = file["services"].as_object().unwrap();
    for (name, service) in services {
        for port in service["ports"].as_array().into_iter().flatten() {
            assert!(
                port.as_str().unwrap().starts_with("127.0.0.1:"),
                "{name}: {port}"
            );
        }
        let image = service["image"].as_str().unwrap();
        assert!(
            image.contains(':') && !image.ends_with(":latest"),
            "{image}"
        );
    }
    assert!(
        services["db"]["ports"].is_null(),
        "nobody outside reaches the database"
    );
    assert_eq!(app(&settings), "http://localhost:3001");
    assert_eq!(agents(&settings), "http://127.0.0.1:3111");

    // With a domain there is one door.
    keep(&mut settings, &parse("--domain cairn.example.com").unwrap()).unwrap();
    let file = read(&compose::own(&settings, &images()));
    let open: Vec<&String> = file["services"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, service)| service["ports"].to_string().contains("\"443:443\""))
        .map(|(name, _)| name)
        .collect();
    assert_eq!(open, ["caddy"]);
    assert_eq!(agents(&settings), "https://cairn.example.com/agent");
    assert_eq!(
        settings.get("CAIRN_PUBLIC_URL"),
        Some("https://cairn.example.com/agent")
    );
}

#[test]
fn no_value_of_somebody_breaks_the_file() {
    let mut settings = Settings::default();
    settings.set("CAIRN_BACKUP_TO", "C:\\new $disk\\\"x\", y: {z}");
    settings.set("CAIRN_DATABASE_URL", "postgres://x");
    settings.set("CAIRN_BESIDE", "old");
    settings.set("CAIRN_BESIDE_SERVER", "my server");
    let networks = ["default".to_owned(), "inner net".to_owned()];
    for text in [
        compose::own(&settings, &images()),
        compose::beside(&settings, &images(), "/home/it's me/$x", &networks),
    ] {
        let file = read(&text);
        let backup = file["services"]
            .as_object()
            .unwrap()
            .iter()
            .find(|(name, _)| name.ends_with("backup"))
            .unwrap()
            .1;
        // Compose reads `$$` as a dollar sign.
        let source = "C:\\new $$disk\\\"x\", y: {z}";
        assert_eq!(backup["volumes"][2]["source"], json!(source));
    }
}
