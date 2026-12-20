use super::model::{Kind, Scope};
use crate::error::Error;

/// Memories are not expired. The column stays; every kind is written with `NULL`.
pub fn expires_at(_kind: Kind, _system: bool, _scope: Scope, _created_at: i64) -> Option<i64> {
    None
}

/// The scope a save gets when the agent names none.
pub fn default_scope(kind: Kind, has_project: bool) -> Scope {
    match kind {
        Kind::Decision
        | Kind::Rule
        | Kind::Gotcha
        | Kind::Procedure
        | Kind::Fact
        | Kind::Status
            if has_project =>
        {
            Scope::Project
        }
        _ => Scope::Personal,
    }
}

/// Applies the kind policy. A preference is always personal; project scope needs a project.
pub fn resolve_scope(
    kind: Kind,
    requested: Option<Scope>,
    has_project: bool,
) -> Result<Scope, Error> {
    let scope = requested.unwrap_or_else(|| default_scope(kind, has_project));
    if kind == Kind::Preference && scope != Scope::Personal {
        return Err(Error::validation("a preference is always personal"));
    }
    if scope == Scope::Project && !has_project {
        return Err(Error::validation(
            "project scope needs an initialized repository",
        ));
    }
    Ok(scope)
}

/// Why a text cannot be a Library (global) entry, if it names a memory or project id, a repo
/// file path, or a project name or `org/repo` as a whole phrase (ASCII case ignored).
pub fn library_guard(text: &str, project_names: &[String]) -> Result<(), String> {
    if let Some(id) = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .find(|word| (word.starts_with("mem_") || word.starts_with("proj_")) && word.len() > 8)
    {
        return Err(format!("it names the id {id}"));
    }
    // A trailing :line or :line:column is part of the file, in prose and in evidence.
    let prose = text
        .split_whitespace()
        .map(crate::process::entities::path_before_line)
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(path) =
        crate::process::entities::derive(&[&prose], &crate::capture::WorkContext::default())
            .into_iter()
            .find(|entity| entity.kind == super::model::EntityKind::File)
    {
        return Err(format!("it names the repo file {}", path.name));
    }
    let lower = text.to_ascii_lowercase();
    for name in project_names.iter().filter(|name| !name.is_empty()) {
        let distinctive = name.contains([' ', '-', '_', '.', '/']) || name.chars().count() >= 7;
        let needle = name.to_ascii_lowercase();
        let named = lower.match_indices(&needle).any(|(at, _)| {
            let prefix = &lower[..at];
            let before = prefix.chars().next_back();
            let after = lower[at + needle.len()..].chars().next();
            !before.is_some_and(char::is_alphanumeric)
                && !after.is_some_and(char::is_alphanumeric)
                && (distinctive || qualified_short_name(prefix, before, after))
        });
        if named {
            return Err(format!("it names the project {name}"));
        }
    }
    Ok(())
}

fn qualified_short_name(prefix: &str, before: Option<char>, after: Option<char>) -> bool {
    let line = prefix.rsplit(['\n', '\r']).next().unwrap_or_default();
    let head = match before {
        Some(open @ ('\'' | '"' | '`' | '‘' | '“')) => {
            let close = match open {
                '‘' => '’',
                '“' => '”',
                same => same,
            };
            if after != Some(close) {
                return false;
            }
            line.strip_suffix(open).unwrap_or_default()
        }
        _ => line,
    };
    let head = head.trim_end();
    let head = head.strip_suffix(':').unwrap_or(head).trim_end();
    matches!(
        head.rsplit(|c: char| !c.is_alphanumeric() && c != '_')
            .next(),
        Some("project" | "repo" | "repository")
    )
}

#[cfg(test)]
mod tests;
