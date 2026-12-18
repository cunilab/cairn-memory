//! Bounded declaration names for topic recall from a file read.

use cairn_core::capture::redact_sensitive_content;
use cairn_core::process::entities::ENTITY_CAP;
use regex::Regex;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

const MAX_BYTES: usize = 64 * 1024;

pub(super) fn names(path: &Path) -> Option<Vec<String>> {
    let language = path.extension()?.to_str()?;
    let (ignored, declaration) = match language {
        "rs" => (
            r##"//[^\n]*|/\*|\b(?:b|c)?r(?P<hashes>#{0,255})"|"(?:\\.|[^"\\])*""##,
            r"(?:pub(?:\([^\n)]*\))?[ \t]+|async[ \t]+|unsafe[ \t]+|const[ \t]+)*(?:fn|struct|enum|trait|impl(?:<[^>\n]*>)?|type|const|static|union|mod)",
        ),
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" => (
            r#"//[^\n]*|/\*(?s:.*?)(?:\*/|\z)|`(?:\\.|[^`\\])*`|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'"#,
            r"(?:export[ \t]+|default[ \t]+|async[ \t]+|declare[ \t]+|abstract[ \t]+)*(?:function\*?|class|interface|type|const|enum)",
        ),
        "py" | "pyi" => (
            r#"#[^\n]*|"""(?s:.*?)"""|'''(?s:.*?)'''|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'"#,
            r"(?:async[ \t]+)?(?:def|class)",
        ),
        "go" => (
            r#"//[^\n]*|/\*(?s:.*?)(?:\*/|\z)|`[^`]*`|"(?:\\.|[^"\\])*""#,
            r"(?:func(?:[ \t]+\([^\n)]*\))?|type|const)",
        ),
        _ => return None,
    };
    // Skip special files that may block on open. Concurrent changes to the final file or any
    // ancestor require local write access as the same user, who can already read those files.
    // Such changes are out of scope.
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_BYTES || bytes.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    // shortcut: only recognize single-line declaration heads, use a parser if more syntax is needed.
    let pattern = Regex::new(&format!(
        r"(?m:^[ \t]*{declaration}[ \t]+([A-Za-z_][A-Za-z0-9_]{{0,199}})\b)|{ignored}"
    ))
    .expect("valid declaration and comment patterns");
    let mut names = Vec::new();
    let mut cursor = 0;
    while let Some(capture) = pattern.captures_at(text, cursor) {
        let matched = capture.get(0).expect("every capture has a full match");
        cursor = matched.end();
        if language == "rs" && matched.as_str() == "/*" {
            cursor = rust_comment_end(text, cursor);
        } else if let Some(hashes) = capture.name("hashes") {
            let end = format!("\"{}", hashes.as_str());
            cursor = text[cursor..]
                .find(&end)
                .map_or(text.len(), |offset| cursor + offset + end.len());
        } else if let Some(name) = capture.get(1) {
            let name = name.as_str();
            if !names.iter().any(|seen| seen == name) && redact_sensitive_content(name) == name {
                names.push(name.to_owned());
                if names.len() == ENTITY_CAP {
                    break;
                }
            }
        }
    }
    Some(names)
}

// Rust permits nested block comments. Keep skipping until the outer comment closes.
fn rust_comment_end(text: &str, mut cursor: usize) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 1;
    while let Some(pair) = bytes.get(cursor..cursor + 2) {
        match pair {
            b"/*" => depth += 1,
            b"*/" => {
                depth -= 1;
                if depth == 0 {
                    return cursor + 2;
                }
            }
            _ => {
                cursor += 1;
                continue;
            }
        }
        cursor += 2;
    }
    text.len()
}
