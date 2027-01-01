//! `cairn uninstall`: takes Cairn off this computer, the agents first. The memories stay on the server.

use crate::{Config, Error, doctor, hook, selected_config_path, setup, v2};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub const HELP: &str = "cairn uninstall [--server]

Takes Cairn off this computer: its entries in all agents first, then its settings and the program itself.
Your memories stay on the server.

  --server    Takes down the server that `cairn up` started here, after one last backup. The database, all
              files, all backups and the settings stay, and the install line starts it again with everything";

pub fn run(words: &[String]) -> Result<(), Error> {
    match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => this_computer(),
        ["--server"] => v2::up::take_down(),
        _ => Err(Error::Input(
            "`cairn uninstall` takes only --server; run `cairn uninstall --help`".to_owned(),
        )),
    }
}

fn this_computer() -> Result<(), Error> {
    let home = setup::home_dir()?;
    // What waits for the server would be lost with the settings.
    if let Ok(config) = Config::load() {
        let _ = hook::drain_outbox(false);
        let check = doctor::outbox_check(&config);
        if check.level != "ok" {
            println!(
                "Not everything reached the server, and it goes now: {}",
                check.detail
            );
        }
    }
    for agent in setup::detect(&home)
        .iter()
        .filter(|it| !it.files.is_empty())
    {
        // An agent that still calls a program which is gone shows an error at each step. So nothing else goes
        // before all of them are clean.
        setup::configure(agent.agent, true).map_err(|error| {
            let name = setup::label(agent.agent);
            Error::Config(format!(
                "{name} still has Cairn, so the rest stays too: {error}"
            ))
        })?;
        println!("{}: as before", setup::label(agent.agent));
    }
    let config = selected_config_path()?;
    let server = clear(&config)?;
    if let Ok(state) = hook::spool::state_root() {
        // On Windows the program itself lies in the same folder.
        let _ = fs::remove_dir_all(state.join("spool"));
        let _ = fs::remove_dir_all(state.join("running"));
        let _ = fs::remove_dir_all(state.join("files"));
        let _ = fs::remove_dir(&state);
    }
    println!("Settings removed: {}", config.display());
    if let Some(server) = server {
        println!(
            "The server stays, with its settings in {}. `cairn uninstall --server` takes it down",
            server.display()
        );
    } else {
        remove_program(&home)?;
    }
    println!("Your memories are still on the server");
    Ok(())
}

/// Everything in the folder `cairn` but the server. A settings file somewhere else goes alone: the folder around
/// it isn't Cairn's.
fn clear(config: &Path) -> Result<Option<PathBuf>, Error> {
    let folder = config.parent().unwrap_or(Path::new("."));
    let fail = |path: &Path, error: std::io::Error| {
        Error::Config(format!("cannot remove {}: {error}", path.display()))
    };
    if folder.file_name().is_none_or(|name| name != "cairn") {
        return match fs::remove_file(config) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(fail(config, error)),
            _ => Ok(None),
        };
    }
    let mut server = None;
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_name() == "server" {
            server = Some(path);
            continue;
        }
        let gone = match entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            true => fs::remove_dir_all(&path),
            false => fs::remove_file(&path),
        };
        gone.map_err(|error| fail(&path, error))?;
    }
    let _ = fs::remove_dir(folder);
    Ok(server)
}

/// The place where the install line puts it. A `cairn` that somebody put elsewhere is theirs to remove.
fn place(home: &Path) -> PathBuf {
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let local = local.unwrap_or_else(|| home.join("AppData").join("Local"));
        return local.join("cairn").join("bin").join("cairn.exe");
    }
    home.join(".local/bin/cairn")
}

fn remove_program(home: &Path) -> Result<(), Error> {
    let place = place(home);
    let same = |path: &Path| path.canonicalize().ok();
    let here = std::env::current_exe().ok();
    if here.as_deref().and_then(same) != same(&place) || !place.exists() {
        if let Some(here) = here {
            println!(
                "This cairn wasn't put here by the install line: {}",
                here.display()
            );
        }
        return Ok(());
    }
    if cfg!(windows) {
        // Windows keeps a running program. It goes when this one has ended.
        let wait = format!("ping -n 3 127.0.0.1 >nul & del \"{}\"", place.display());
        let _ = std::process::Command::new("cmd")
            .args(["/C", &wait])
            .spawn();
    } else {
        fs::remove_file(&place).map_err(|error| {
            Error::Config(format!("cannot remove {}: {error}", place.display()))
        })?;
    }
    off_path(home, place.parent().unwrap_or(home));
    println!("Program removed: {}", place.display());
    Ok(())
}

/// The lines of the install script in the files that a terminal reads first. Nothing else in them changes.
fn off_path(home: &Path, folder: &Path) {
    if cfg!(windows) {
        let script = "$k = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true); \
            $p = $k.GetValue('Path', '', 'DoNotExpandEnvironmentNames'); \
            $k.SetValue('Path', ($p -split ';' | Where-Object { $_ -and $_ -ne $env:CAIRN_FOLDER }) -join ';', 'ExpandString'); \
            [Environment]::SetEnvironmentVariable('CAIRN_PATH_CHANGED', $null, 'User')";
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("CAIRN_FOLDER", folder)
            .status();
        return;
    }
    let base = |name: &str, or: PathBuf| std::env::var_os(name).map_or(or, PathBuf::from);
    let zsh = base("ZDOTDIR", home.to_owned()).join(".zshrc");
    let fish = base("XDG_CONFIG_HOME", home.join(".config")).join("fish/conf.d/cairn.fish");
    let others = [".bashrc", ".bash_profile", ".profile"].map(|name| home.join(name));
    for file in others.iter().chain([&zsh, &fish]) {
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        let kept: String = text
            .split_inclusive('\n')
            .filter(|line| !is_ours(line, folder))
            .collect();
        if kept.is_empty() && !text.is_empty() {
            let _ = fs::remove_file(file);
        } else if kept != text {
            // Written in place: it can be a link into somebody's own collection of settings.
            let _ = fs::write(file, kept);
        }
    }
}

fn is_ours(line: &str, folder: &Path) -> bool {
    line.trim_end().ends_with(" # cairn") && line.contains(&*folder.to_string_lossy())
}
