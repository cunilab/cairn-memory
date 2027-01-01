//! In real git repositories, made here and thrown away.

use super::*;
use std::path::PathBuf;

const TEXT: &str = "[server]\nport = 8080\nhost = \"0.0.0.0\"\nupload_max   = \"50MB\"\ntimeout_s = 30\nworkers = 4\n";
const HAS: &str = "upload_max = \"50MB\"";

struct Repo(PathBuf);

impl Repo {
    /// With the line in `limits.toml`, and the commit that has it.
    fn new(name: &str) -> (Self, String) {
        let top = std::env::temp_dir().join(format!("cairn-follow-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        std::fs::create_dir_all(&top).unwrap();
        let top = top.canonicalize().unwrap();
        // Windows writes `\\?\C:\…` here, which no address for git can hold.
        let plain = top.to_str().unwrap().trim_start_matches(r"\\?\").to_owned();
        let repo = Self(plain.into());
        repo.git(&["init", "-q", "-b", "main"]);
        repo.put("limits.toml", TEXT);
        repo.put("a.rs", "fn main() {}\n");
        let held = repo.commit("start");
        (repo, held)
    }

    fn git(&self, args: &[&str]) -> String {
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        git(&self.0, &[&who, args].concat()).unwrap_or_else(|| panic!("git {args:?}"))
    }

    fn put(&self, path: &str, text: &str) {
        let file = self.0.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn rename(&self, from: &str, to: &str) {
        std::fs::create_dir_all(self.0.join(to).parent().unwrap()).unwrap();
        std::fs::rename(self.0.join(from), self.0.join(to)).unwrap();
    }

    fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", message]);
        self.git(&["rev-parse", "--short", "HEAD"])
            .trim()
            .to_owned()
    }

    fn moved(&self, held: &str) -> Option<String> {
        moved_to(&self.0, "limits.toml", HAS, held)
    }

    fn gone(&self, held: &str) -> Option<String> {
        gone_since(&self.0, "limits.toml", HAS, held)
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_line_that_moved_is_followed_before_and_after_the_commit() {
    let (repo, held) = Repo::new("moved");
    repo.rename("limits.toml", "my config/limits.toml");
    assert_eq!(repo.moved(&held).as_deref(), Some("my config/limits.toml"));
    let commit = repo.commit("Move the settings");
    assert_eq!(repo.moved(&held).as_deref(), Some("my config/limits.toml"));
    assert_eq!(repo.gone(&held), Some(commit));
    assert!(includes(&repo.0, &held));
    repo.git(&["checkout", "-q", &held]);
    assert!(!includes(&repo.0, "main"));
}

#[test]
fn a_copy_is_never_followed() {
    let (repo, held) = Repo::new("two");
    repo.rename("limits.toml", "x.toml");
    repo.put("y.toml", TEXT);
    repo.commit("Split");
    assert_eq!(repo.moved(&held), None, "two places");

    let (repo, _) = Repo::new("was");
    repo.put("sample.toml", TEXT);
    let held = repo.commit("Add a sample");
    std::fs::remove_file(repo.0.join("limits.toml")).unwrap();
    repo.commit("Drop");
    assert_eq!(repo.moved(&held), None, "it stood there before");

    let (repo, held) = Repo::new("alone");
    std::fs::remove_file(repo.0.join("limits.toml")).unwrap();
    repo.put(
        "README.md",
        &format!("Set the limit like this:\n\n{HAS}\n\nand start it again.\n"),
    );
    repo.commit("Explain");
    assert_eq!(repo.moved(&held), None, "the same words among other lines");

    let (repo, held) = Repo::new("ignored");
    repo.put(".gitignore", "build/\n");
    repo.commit("Ignore");
    std::fs::remove_file(repo.0.join("limits.toml")).unwrap();
    repo.put("build/limits.toml", TEXT);
    assert_eq!(repo.moved(&held), None, "only in an ignored folder");
}

#[test]
fn the_commit_that_changed_the_line_is_named() {
    let (repo, held) = Repo::new("changed");
    let new = TEXT.replace("50MB", "80MB");
    repo.put("limits.toml", &new);
    assert_eq!(repo.gone(&held), None, "not committed");
    let commit = repo.commit("Raise the limit");
    repo.put("limits.toml", &format!("{new}x = 1\n"));
    repo.commit("Something else");
    assert_eq!(repo.gone(&held), Some(commit));
    assert_eq!(repo.moved(&held), None);
    // A short clone without that commit, and no git at all.
    let short = repo.0.join("../short-of-cairn");
    let _ = std::fs::remove_dir_all(&short);
    let path = repo.0.to_str().unwrap().replace('\\', "/");
    let from = format!("file:///{}", path.trim_start_matches('/'));
    repo.git(&[
        "clone",
        "-q",
        "--depth",
        "1",
        &from,
        short.to_str().unwrap(),
    ]);
    for top in [short.as_path(), std::env::temp_dir().as_path()] {
        assert_eq!(moved_to(top, "limits.toml", HAS, &held), None);
        assert_eq!(gone_since(top, "limits.toml", HAS, &held), None);
    }
    std::fs::remove_dir_all(short).unwrap();
}

#[test]
fn a_branch_is_merged_only_after_it_had_commits() {
    let (repo, _) = Repo::new("merged");
    // Git counts in seconds.
    let at = |seconds: i64| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        now.as_secs() as i64 + seconds
    };
    repo.git(&["branch", "side"]);
    assert!(!is_merged(&repo.0, "side", at(5)), "it only starts here");
    let saved = at(0);
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    repo.git(&["checkout", "-q", "side"]);
    repo.put("b.rs", "fn b() {}\n");
    repo.commit("Work");
    repo.git(&["checkout", "-q", "main"]);
    assert!(!is_merged(&repo.0, "side", saved));
    repo.git(&["merge", "-q", "--no-ff", "-m", "Merge", "side"]);
    assert!(is_merged(&repo.0, "side", saved));
    assert!(!is_merged(&repo.0, "gone", saved));
}
