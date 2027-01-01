use super::*;

fn folder(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("cairn-checks-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    dir
}

#[test]
fn a_text_must_stand_in_one_line() {
    let dir = folder("line");
    std::fs::write(
        dir.join("src/limits.toml"),
        "[http]\r\nupload_max   =\t\"50MB\"\r\nend\n",
    )
    .unwrap();
    let look = |path: &str, has: Option<&str>| look(Some(&dir), path, has);
    assert_eq!(
        look("src/limits.toml", Some("upload_max = \"50MB\"")),
        Found::Holds
    );
    assert_eq!(
        look("src/limits.toml", Some("upload_max = \"20MB\"")),
        Found::Broken
    );
    assert_eq!(
        look("src/limits.toml", Some("[http] upload_max")),
        Found::Broken
    );
    assert_eq!(look("src/limits.toml", None), Found::Holds);
    assert_eq!(look("src", None), Found::Holds);
    assert_eq!(look("limits.toml", None), Found::Broken);
    assert_eq!(look("src/limits.toml/x", None), Found::Broken);
    assert_eq!(super::look(None, "src/limits.toml", None), Found::Unknown);
    std::fs::write(dir.join("big"), vec![b'a'; MAX_BYTES as usize + 1]).unwrap();
    assert_eq!(look("big", Some("a")), Found::Unknown);
    std::fs::write(dir.join("bytes"), [0xff, 0xfe, b'a']).unwrap();
    assert_eq!(look("bytes", Some("a")), Found::Unknown);
}

#[cfg(unix)]
#[test]
fn a_link_out_of_the_project_says_nothing() {
    let (dir, other) = (folder("link"), folder("link-other"));
    std::fs::write(other.join("secret"), "a = 1\n").unwrap();
    std::os::unix::fs::symlink(other.join("secret"), dir.join("out")).unwrap();
    std::fs::write(dir.join("src/real"), "a = 1\n").unwrap();
    std::os::unix::fs::symlink(dir.join("src/real"), dir.join("in")).unwrap();
    assert_eq!(look(Some(&dir), "out", Some("a = 1")), Found::Unknown);
    assert_eq!(look(Some(&dir), "in", Some("a = 1")), Found::Holds);
}
