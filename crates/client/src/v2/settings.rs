//! Where the settings of this computer are. One folder on each system, whatever shell runs: Git Bash sets
//! `HOME` on Windows and PowerShell doesn't, and both must find the same file.

use std::path::{Path, PathBuf};

const FILE: &str = "config.json";

#[derive(Debug, PartialEq, Eq)]
struct Place {
    /// The folder `cairn` with everything in it.
    folder: PathBuf,
    /// Where a cairn in Git Bash kept it before 0.2.0.
    before: Option<PathBuf>,
}

fn place(windows: bool, env: impl Fn(&str) -> Option<PathBuf>) -> Option<Place> {
    let unix = || env("XDG_CONFIG_HOME").or_else(|| env("HOME").map(|home| home.join(".config")));
    if !windows {
        return Some(Place {
            folder: unix()?.join("cairn"),
            before: None,
        });
    }
    let folder = env("APPDATA")
        .or_else(|| env("USERPROFILE").map(|home| home.join("AppData").join("Roaming")))?
        .join("cairn");
    let before = unix()
        .or_else(|| env("USERPROFILE").map(|home| home.join(".config")))
        .map(|base| base.join("cairn"))
        .filter(|before| *before != folder);
    Some(Place { folder, before })
}

fn of_this_computer() -> Option<Place> {
    place(cfg!(windows), |name| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    })
}

/// The file with the address of the server and the key. An older folder is moved here, once.
pub(crate) fn file() -> Option<PathBuf> {
    let place = of_this_computer()?;
    if let Some(before) = &place.before {
        move_once(before, &place.folder);
    }
    Some(place.folder.join(FILE))
}

/// A hook of an agent can still name the old file, until `cairn setup` runs again.
pub(crate) fn instead_of(path: &Path) -> Option<PathBuf> {
    let place = of_this_computer()?;
    let was = place.before?.join(FILE);
    (path == was).then(|| place.folder.join(FILE))
}

/// Everything in the folder goes along: what sessions know, and the record of repairs.
fn move_once(before: &Path, folder: &Path) {
    if folder.join(FILE).exists() || !before.join(FILE).exists() {
        return;
    }
    if !folder.exists() {
        if let Some(parent) = folder.parent() {
            let _ = crate::create_private_dir(parent);
        }
        if std::fs::rename(before, folder).is_ok() {
            return;
        }
    }
    // The folder is there already, or lies on another disk. The key is what nobody can make again.
    let _ = crate::create_private_dir(folder);
    if let Ok(body) = std::fs::read(before.join(FILE))
        && crate::write_private(&folder.join(FILE), &body).is_ok()
    {
        let _ = std::fs::remove_file(before.join(FILE));
    }
}

#[cfg(test)]
mod tests;
