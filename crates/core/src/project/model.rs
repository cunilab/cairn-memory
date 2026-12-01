use crate::error::Error;
use serde::Serialize;

#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Project {
    pub project_id: String,
    pub owner_id: String,
    pub repository: String,
    pub name: String,
    pub default_branch: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub created_at: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub updated_at: i64,
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub archived_at: Option<i64>,
    /// One line on what the project is; empty when unset.
    pub about: String,
    /// The name starts with "E2E ": a test project.
    pub is_test: bool,
}

/// Shown for a test project that has no about line of its own.
pub const TEST_PROJECT_ABOUT: &str = "Test project; its data is not real work.";

/// Repository and project names: non-empty after trimming, at most 512 bytes.
pub fn validate_project_text(value: &str, field: &str) -> Result<(), Error> {
    if value.trim().is_empty() {
        return Err(Error::validation(format!("{field} must not be empty")));
    }
    if value.len() > 512 {
        return Err(Error::validation(format!(
            "{field} exceeds the 512 byte limit"
        )));
    }
    Ok(())
}

/// `cairn init` default name: the last repository segment, without a `local:` prefix.
pub fn default_project_name(repository: &str) -> String {
    let short = repository.rsplit('/').next().unwrap_or(repository);
    short.strip_prefix("local:").unwrap_or(short).to_owned()
}

/// The longest project about line, in bytes.
pub const MAX_ABOUT_BYTES: usize = 240;

/// A trimmed, redacted, single-line about text, or why it was refused. Empty clears it.
pub fn validate_about(text: &str) -> Result<String, String> {
    let text = crate::capture::redact_sensitive_content(text.trim());
    if text.contains(['\n', '\r']) {
        return Err("about must be one line".to_owned());
    }
    if text.len() > MAX_ABOUT_BYTES {
        return Err(format!(
            "about is {} bytes; the limit is {MAX_ABOUT_BYTES}",
            text.len()
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_limits() {
        assert_eq!(default_project_name("github.com/acme/cairn"), "cairn");
        assert_eq!(default_project_name("local:scratch"), "scratch");
        assert!(validate_project_text(" ", "repository").is_err());
        assert!(validate_project_text(&"x".repeat(513), "repository").is_err());
        assert!(validate_project_text("github.com/acme/cairn", "repository").is_ok());
    }

    #[test]
    fn about_is_one_trimmed_line() {
        assert_eq!(validate_about("  kept  "), Ok("kept".to_owned()));
        assert_eq!(validate_about(""), Ok(String::new()));
        assert!(validate_about(&"x".repeat(241)).is_err());
        assert!(validate_about("has\nbreak").is_err());
    }
}
