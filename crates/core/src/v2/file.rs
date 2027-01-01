//! Files that hang on a memory: what kind one is, which are never taken, and how they are named and shown.

use super::{Refusal, Why};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fmt::Write;
use std::sync::OnceLock;

/// Of the beginning of a file, enough to know its kind.
pub const HEAD: usize = 8 * 1024;
/// One part of a file on its way.
pub const PART: usize = 8 * 1024 * 1024;

/// How a file stands that hangs on a memory.
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, rename = "FileOf"))]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOf {
    pub n: i16,
    pub name: String,
    /// SHA-256. It opens nothing by itself.
    pub hash: String,
    /// Left out until its bytes are on the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub state: FileState,
    /// The computer that still has to send it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
    /// Where it also lies in the repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Where `cairn` put a copy on this computer, for the agent that opened it.
    #[serde(skip)]
    pub copy: Option<String>,
}

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    Here,
    #[default]
    OnItsWay,
    /// It was here, and its bytes are gone or damaged. A computer that still has it sends it again.
    Missing,
    Blanked,
}

/// Where one file stands after a request with a part of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arrived {
    /// The server has all of it, and it is the right one.
    pub have: bool,
    /// Where the next part begins.
    pub next: u64,
}

impl FileOf {
    /// `Invoice.pdf 2 MB`, `Invoice.pdf still on sam-laptop`.
    pub fn text(&self) -> String {
        let mut out = super::rows::one_line(&self.name);
        let _ = match (self.state, self.size) {
            (FileState::Here, Some(size)) => write!(out, " {}", size_text(size)),
            (FileState::Here, None) => Ok(()),
            (FileState::OnItsWay, _) => match &self.on {
                Some(on) => write!(out, " still on {}", super::rows::one_line(on)),
                None => write!(out, " still on its way"),
            },
            (FileState::Missing, _) => write!(out, " missing on the server"),
            (FileState::Blanked, _) => write!(out, " blanked"),
        };
        out
    }
}

/// For the brackets behind a memory: the first file, and how many more.
pub fn mark(files: &[FileOf]) -> Option<String> {
    let first = files.first()?;
    Some(match files.len() {
        1 => format!("file {}", first.text()),
        all => format!("{all} files: {} and {} more", first.text(), all - 1),
    })
}

/// `2 MB`, `340 KB`, `5.2 GB`.
pub fn size_text(bytes: u64) -> String {
    let (mut number, mut unit) = (bytes as f64, "bytes");
    for next in ["KB", "MB", "GB", "TB"] {
        if number < 999.5 {
            break;
        }
        (number, unit) = (number / 1000.0, next);
    }
    if unit != "bytes" && number < 9.95 && (number * 10.0).round() % 10.0 != 0.0 {
        format!("{number:.1} {unit}")
    } else {
        format!("{number:.0} {unit}")
    }
}

/// What a file is, from its first bytes. Its name isn't asked: anybody can give it another one.
pub fn kind_of(head: &[u8]) -> &'static str {
    let at = |from: usize, text: &[u8]| head.get(from..).is_some_and(|rest| rest.starts_with(text));
    let has = |text: &[u8]| head.windows(text.len()).any(|part| part == text);
    let known: [(bool, &str); 21] = [
        (at(0, b"%PDF-"), "application/pdf"),
        (at(0, b"\x89PNG\r\n\x1a\n"), "image/png"),
        (at(0, b"\xff\xd8\xff"), "image/jpeg"),
        (at(0, b"GIF87a") || at(0, b"GIF89a"), "image/gif"),
        (at(0, b"RIFF") && at(8, b"WEBP"), "image/webp"),
        (at(0, b"RIFF") && at(8, b"WAVE"), "audio/wav"),
        (at(4, b"ftypheic") || at(4, b"ftypmif1"), "image/heic"),
        (at(4, b"ftypavif"), "image/avif"),
        (at(4, b"ftypM4A"), "audio/mp4"),
        (at(4, b"ftypqt"), "video/quicktime"),
        (at(4, b"ftyp"), "video/mp4"),
        (at(0, b"II*\0") || at(0, b"MM\0*"), "image/tiff"),
        (at(0, b"\x1aE\xdf\xa3"), "video/webm"),
        (at(0, b"OggS"), "audio/ogg"),
        (at(0, b"ID3") || at(0, b"\xff\xfb"), "audio/mpeg"),
        (at(0, b"\x1f\x8b"), "application/gzip"),
        (at(0, b"7z\xbc\xaf\x27\x1c"), "application/x-7z-compressed"),
        (at(0, b"SQLite format 3\0"), "application/vnd.sqlite3"),
        (
            at(0, b"PK\x03\x04") && has(b"word/"),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        (
            at(0, b"PK\x03\x04") && has(b"xl/"),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        (
            at(0, b"PK\x03\x04") && has(b"ppt/"),
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ),
    ];
    if let Some((_, kind)) = known.iter().find(|(it, _)| *it) {
        return kind;
    }
    if at(0, b"PK\x03\x04") || at(0, b"PK\x05\x06") {
        return "application/zip";
    }
    if is_text(head) {
        return "text/plain";
    }
    "application/octet-stream"
}

/// The end may cut a character in two.
pub fn is_text(head: &[u8]) -> bool {
    let whole = match std::str::from_utf8(head) {
        Ok(_) => true,
        Err(error) => error.error_len().is_none() && head.len() - error.valid_up_to() < 4,
    };
    whole && !head.contains(&0)
}

/// Files that hold keys by their name, whatever is in them. `path` is the whole one, `kind` what it is.
pub fn holds_keys(path: &str, kind: &str) -> bool {
    /// Folders of keys, password managers and browsers, each with what stands before it.
    const PLACES: [&str; 23] = [
        "/.ssh/",
        "/.gnupg/",
        "/.aws/",
        "/.azure/",
        "/.kube/",
        "/.docker/",
        "/.password-store/",
        "/.config/gcloud/",
        "/.config/op/",
        "/.local/share/keyrings/",
        "/library/keychains/",
        "/1password/",
        "/bitwarden/",
        "/keepassxc/",
        "/.mozilla/",
        "/mozilla/firefox/",
        "/application support/firefox/",
        "/google/chrome/",
        "/google-chrome/",
        "/.config/chromium/",
        "/bravesoftware/",
        "/microsoft/edge/",
        "/library/safari/",
    ];
    const NAMES: [&str; 14] = [
        "id_rsa",
        "id_dsa",
        "id_ecdsa",
        "id_ed25519",
        ".netrc",
        "_netrc",
        ".pgpass",
        "pgpass.conf",
        ".npmrc",
        ".pypirc",
        ".git-credentials",
        ".htpasswd",
        "credentials.json",
        ".vault-token",
    ];
    const ENDS: [&str; 9] = [
        ".pem",
        ".p12",
        ".pfx",
        ".p8",
        ".jks",
        ".keystore",
        ".kdbx",
        ".ppk",
        ".keytab",
    ];
    let path = format!("/{}", path.replace('\\', "/").to_lowercase());
    let name = path.rsplit('/').next().unwrap_or_default();
    let env = name == ".env"
        || name.starts_with(".env.")
            && ![".example", ".sample", ".template", ".dist"]
                .iter()
                .any(|end| name.ends_with(end));
    env || NAMES.contains(&name)
        || ENDS.iter().any(|end| name.ends_with(end))
        // A presentation of Keynote has the same ending.
        || name.ends_with(".key") && kind != "application/zip"
        || PLACES.iter().any(|place| path.contains(place))
}

/// Cairn never changes a file, so it can't blank a secret inside one.
pub fn holds_secret(name: &str) -> Refusal {
    Refusal::new(
        Why::HoldsSecret,
        format!("{name} holds keys or a password, so it isn't saved. Leave it out."),
    )
}

/// A secret stands in this text. Stricter than the blanking of messages, where a word too much costs nothing:
/// source code says `password: String`, and a manual says `token=<yours>`. `name` is the file's. In a file of
/// settings each value of a password is one, elsewhere only what looks like it.
pub fn has_secret(text: &str, name: &str) -> bool {
    static SHAPES: OnceLock<Regex> = OnceLock::new();
    static VALUE: OnceLock<Regex> = OnceLock::new();
    let shapes = SHAPES.get_or_init(|| {
        Regex::new(
            r"(?x) -----BEGIN\ [A-Z\ ]*PRIVATE\ KEY | \b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36,} | \bgithub_pat_[A-Za-z0-9_]{22,}
              | \b(?:AKIA|ASIA)[A-Z0-9]{16}\b | \bxox[abprs]-[A-Za-z0-9-]{10,} | \bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}
              | \b[rs]k_(?:live|test)_[A-Za-z0-9]{10,} | \bnpm_[A-Za-z0-9]{36,} | \bglpat-[A-Za-z0-9_-]{20,} | \bAIza[A-Za-z0-9_-]{35}
              | \beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,} | cairn-(?:device|web)-[0-9a-fA-F]{32,}",
        )
        .expect("shapes of secrets")
    });
    let value = VALUE.get_or_init(|| {
        Regex::new(
            r#"(?i)[a-z0-9_.-]*(?:api[_-]?key|secret|token|password|passwd|pwd|access[_-]?key)[a-z0-9_]*["']?\s*(?:[=:]|</?|>)\s*("[^"]*"|'[^']*'|[^\s,;&<]+)|[a-z][a-z0-9+.-]*://[^\s/:@]+:([^\s/@]+)@"#,
        )
        .expect("values of secrets")
    });
    const SETTINGS: [&str; 12] = [
        ".ini",
        ".conf",
        ".cfg",
        ".cnf",
        ".toml",
        ".yaml",
        ".yml",
        ".json",
        ".properties",
        ".env",
        ".config",
        ".xml",
    ];
    let name = name.to_lowercase();
    let settings = SETTINGS.iter().any(|end| name.ends_with(end));
    shapes.is_match(text)
        || value.captures_iter(text).any(|found| {
            let value = found.get(1).or(found.get(2)).map_or("", |it| it.as_str());
            is_real(value.trim_matches(['"', '\'']), settings)
        })
}

/// Not a type, a variable, dots or a word that stands for the real one.
fn is_real(value: &str, settings: bool) -> bool {
    let lower = value.to_lowercase();
    let stands_for = [
        "example",
        "changeme",
        "change-me",
        "your",
        "xxx",
        "redacted",
        "placeholder",
        "secret",
        "password",
        "token",
        "null",
        "none",
        "true",
        "false",
        "string",
        "env",
    ];
    if value.contains([
        '$', '{', '}', '(', ')', '<', '>', '*', '•', '[', ']', '…', ' ',
    ]) || stands_for.iter().any(|word| lower.contains(word))
    {
        return false;
    }
    let digits = value.chars().any(|c| c.is_ascii_digit());
    let letters = value.chars().any(char::is_alphabetic);
    match settings {
        true => value.len() >= 4,
        false => value.len() >= 8 && digits && letters,
    }
}

/// A name that this system can have. Only the copy gets it.
pub fn local_name(name: &str, windows: bool) -> String {
    let forbidden = |c: char| {
        c.is_control()
            || matches!(c, '/' | '\\')
            || windows && matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
    };
    let mut local: String = name
        .chars()
        .map(|c| if forbidden(c) { '_' } else { c })
        .collect();
    if windows {
        local = local.trim_end_matches(['.', ' ']).to_owned();
        let stem = local.split('.').next().unwrap_or_default().to_uppercase();
        let port = |name: &str| {
            stem.strip_prefix(name)
                .is_some_and(|n| n.len() == 1 && n.chars().all(|c| matches!(c, '1'..='9')))
        };
        if matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL") || port("COM") || port("LPT") {
            local.insert(0, '_');
        }
    }
    // A file system counts bytes, and a name has up to 200 characters.
    while local.len() > 240 {
        let end = local.rfind('.').filter(|end| local.len() - end < 20);
        let at = end.unwrap_or(local.len());
        let Some(last) = local[..at].chars().next_back() else {
            break;
        };
        local.remove(at - last.len_utf8());
    }
    match &*local {
        "" | "." | ".." => "file".to_owned(),
        _ => local,
    }
}

#[cfg(test)]
mod tests;
