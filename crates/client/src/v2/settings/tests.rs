use super::*;

fn at(windows: bool, set: &[(&str, &str)]) -> Option<Place> {
    place(windows, |name| {
        set.iter()
            .find(|(known, _)| *known == name)
            .map(|(_, value)| PathBuf::from(value))
    })
}

#[test]
fn powershell_and_git_bash_find_the_same_folder() {
    let (roaming, home) = ("/c/Users/ann/AppData/Roaming", "/c/Users/ann");
    let powershell = at(true, &[("APPDATA", roaming), ("USERPROFILE", home)]).unwrap();
    let bash = at(
        true,
        &[("APPDATA", roaming), ("USERPROFILE", home), ("HOME", home)],
    )
    .unwrap();
    assert_eq!(powershell, bash);
    assert_eq!(bash.folder, Path::new(roaming).join("cairn"));
    assert_eq!(bash.before.unwrap(), Path::new(home).join(".config/cairn"));
    // A service without APPDATA.
    assert_eq!(
        at(true, &[("USERPROFILE", home)]).unwrap().folder,
        powershell.folder
    );
    assert_eq!(at(true, &[]), None);

    assert_eq!(
        at(false, &[("HOME", "/home/ann")]).unwrap().folder,
        Path::new("/home/ann/.config/cairn")
    );
    let xdg = at(false, &[("HOME", "/home/ann"), ("XDG_CONFIG_HOME", "/x")]).unwrap();
    assert_eq!((xdg.folder, xdg.before), (PathBuf::from("/x/cairn"), None));
}

#[test]
fn an_older_folder_moves_once_with_everything_in_it() {
    let root = std::env::temp_dir().join(format!("cairn-settings-{}", std::process::id()));
    let (before, folder) = (root.join("old/cairn"), root.join("new/cairn"));
    std::fs::create_dir_all(before.join("hook-state")).unwrap();
    std::fs::write(before.join(FILE), "1").unwrap();
    move_once(&before, &folder);
    assert!(!before.exists() && folder.join("hook-state").is_dir());
    // Never over a newer one.
    std::fs::create_dir_all(&before).unwrap();
    std::fs::write(before.join(FILE), "2").unwrap();
    move_once(&before, &folder);
    assert_eq!(std::fs::read_to_string(folder.join(FILE)).unwrap(), "1");
    // The folder is there, and no file in it.
    std::fs::remove_file(folder.join(FILE)).unwrap();
    move_once(&before, &folder);
    assert_eq!(std::fs::read_to_string(folder.join(FILE)).unwrap(), "2");
    assert!(!before.join(FILE).exists());
    std::fs::remove_dir_all(root).unwrap();
}
