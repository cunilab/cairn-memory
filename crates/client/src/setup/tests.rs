use super::{find_program, plain_path};
use std::fs;

#[test]
fn a_windows_program_is_found_by_its_extension_and_not_by_the_bare_name() {
    let dir = std::env::temp_dir().join(format!("cairn-agent-pathext-{}", std::process::id()));
    let (first, second) = (dir.join("first"), dir.join("second"));
    for folder in [&first, &second] {
        fs::create_dir_all(folder).unwrap();
    }
    // What npm leaves on Windows: a shell script under the bare name next to the command.
    for file in [
        "first/codex",
        "second/codex.cmd",
        "second/claude.exe",
        "second/claude",
    ] {
        fs::write(dir.join(file), "").unwrap();
    }
    let path = std::env::join_paths([&first, &second]).unwrap();
    let extensions = Some(".com;.exe;.bat;.cmd");
    let found = |extensions, name| find_program(&path, extensions, name);
    assert_eq!(found(extensions, "codex"), Some(second.join("codex.cmd")));
    assert_eq!(found(extensions, "claude"), Some(second.join("claude.exe")));
    assert_eq!(found(extensions, "grok"), None);
    // Elsewhere the bare name is the program.
    assert_eq!(found(None, "codex"), Some(first.join("codex")));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_verbatim_windows_drive_path_is_written_plain() {
    assert_eq!(plain_path(r"\\?\C:\Tools\cairn.exe"), r"C:\Tools\cairn.exe");
    // Without the prefix these would name something else.
    for path in [r"\\?\UNC\server\share\cairn.exe", "/usr/local/bin/cairn"] {
        assert_eq!(plain_path(path), path);
    }
}
