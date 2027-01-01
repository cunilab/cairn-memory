use super::*;

#[test]
fn what_an_address_says() {
    let url = "postgres://cairn:p%40ss%2Fw%C3%A4rd@db.example.com:6000/cairn?sslmode=require&x=1";
    assert_eq!(password(url).as_deref(), Some("p@ss/wärd"));
    assert_eq!(parameter(url, "sslmode").as_deref(), Some("require"));
    assert_eq!(password("postgres://cairn@db/cairn"), None);
    assert_eq!(password("postgres://db/cairn?user=a:b@c"), None);
    assert_eq!(decoded("50%"), None);
}

#[test]
fn only_its_own_names() {
    for name in [
        "cairn-2026-12-31-0300-07.dump",
        "cairn-night-2026-12-31-0300-07.dump",
    ] {
        assert!(is_backup(name), "{name}");
    }
    for name in [
        "cairn-2026-12-31-0300-07.dump.part",
        "../cairn-2026-12-31-0300-07.dump",
        "cairn-night-.dump",
        ".env",
        "cairn-night-../../../x/.dump",
    ] {
        assert!(!is_backup(name), "{name}");
    }
}

#[test]
fn the_oldest_go_and_everything_else_stays() {
    let folder = std::env::temp_dir().join(format!("cairn-backups-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    for day in 10..20 {
        std::fs::write(
            folder.join(format!("cairn-night-2026-12-{day}-0300-00.dump")),
            "x",
        )
        .unwrap();
        std::fs::write(
            folder.join(format!("cairn-2026-12-{day}-1200-00.dump")),
            "x",
        )
        .unwrap();
    }
    std::fs::write(folder.join("mine.dump"), "x").unwrap();
    let_go(&folder).unwrap();
    let left: Vec<String> = files(&folder).into_iter().map(|file| file.name).collect();
    assert_eq!(left.len(), NIGHTS + OTHERS);
    assert_eq!(left[0], "cairn-2026-12-19-1200-00.dump");
    assert_eq!(left.last().unwrap(), "cairn-night-2026-12-13-0300-00.dump");
    assert!(folder.join("mine.dump").exists());

    let second = folder.join("second");
    copy(&folder.join(&left[0]), &second).unwrap();
    assert!(second.join(&left[0]).exists() && !second.join("copy.part").exists());
    std::fs::remove_dir_all(&folder).unwrap();
}
