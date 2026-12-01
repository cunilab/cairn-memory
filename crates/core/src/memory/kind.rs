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
/// file path, or a distinctive project name or `org/repo` as a whole phrase (ASCII case ignored).
pub fn library_guard(text: &str, project_names: &[String]) -> Result<(), String> {
    if let Some(id) = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .find(|word| (word.starts_with("mem_") || word.starts_with("proj_")) && word.len() > 8)
    {
        return Err(format!("it names the id {id}"));
    }
    if let Some(path) =
        crate::process::entities::derive(&[text], &crate::capture::WorkContext::default())
            .into_iter()
            .find(|entity| entity.kind == super::model::EntityKind::File)
    {
        return Err(format!("it names the repo file {}", path.name));
    }
    let lower = text.to_ascii_lowercase();
    // shortcut: short single-word names ("main", "matrix") are too common to check; a
    // distinctive name has several parts or 7+ characters. Upgrade if one-word names leak.
    let distinctive =
        |name: &&String| name.contains([' ', '-', '_', '.', '/']) || name.chars().count() >= 7;
    for name in project_names.iter().filter(distinctive) {
        let needle = name.to_ascii_lowercase();
        let named = lower.match_indices(&needle).any(|(at, _)| {
            let before = lower[..at].chars().next_back();
            let after = lower[at + needle.len()..].chars().next();
            !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
        });
        if named {
            return Err(format!("it names the project {name}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_the_policy_table() {
        for kind in [
            Kind::Decision,
            Kind::Rule,
            Kind::Gotcha,
            Kind::Procedure,
            Kind::Fact,
        ] {
            assert_eq!(resolve_scope(kind, None, true), Ok(Scope::Project));
            assert_eq!(resolve_scope(kind, None, false), Ok(Scope::Personal));
        }
        assert_eq!(resolve_scope(Kind::Note, None, true), Ok(Scope::Personal));
        assert_eq!(
            resolve_scope(Kind::Preference, None, true),
            Ok(Scope::Personal)
        );
        assert!(resolve_scope(Kind::Preference, Some(Scope::Project), true).is_err());
        assert!(resolve_scope(Kind::Preference, Some(Scope::Global), true).is_err());
        assert!(resolve_scope(Kind::Rule, Some(Scope::Project), false).is_err());
        assert_eq!(
            resolve_scope(Kind::Rule, Some(Scope::Global), false),
            Ok(Scope::Global)
        );
    }

    #[test]
    fn status_parses_and_defaults_to_project_when_a_project_exists() {
        assert_eq!("status".parse::<Kind>(), Ok(Kind::Status));
        assert_eq!(Kind::Status.as_str(), "status");
        assert_eq!(default_scope(Kind::Status, true), Scope::Project);
        assert_eq!(default_scope(Kind::Status, false), Scope::Personal);
        assert!(crate::memory::Fields::parse(Kind::Status, Some(serde_json::json!({}))).is_ok());
        assert!(
            crate::memory::Fields::parse(Kind::Status, Some(serde_json::json!({"x": 1}))).is_err()
        );
    }

    #[test]
    fn expiry_follows_kind_and_origin() {
        let at = |kind, system, scope| expires_at(kind, system, scope, 10);
        for kind in [
            Kind::Note,
            Kind::Handoff,
            Kind::Decision,
            Kind::Gotcha,
            Kind::Fact,
            Kind::Rule,
        ] {
            assert_eq!(at(kind, true, Scope::Personal), None);
            assert_eq!(at(kind, false, Scope::Project), None);
            assert_eq!(at(kind, true, Scope::Global), None);
        }
    }

    #[test]
    fn library_guard_rejects_ids_paths_and_project_names() {
        let names = |items: &[&str]| {
            items
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        assert!(library_guard("Use SKIP LOCKED for job queues", &names(&["Cairn Memory"])).is_ok());
        let id = library_guard("Read mem_abc123def456 first", &[]).unwrap_err();
        assert!(id.contains("mem_abc123def456"), "{id}");
        let path = library_guard("Edit crates/store/src/memory.rs to fix it", &[]).unwrap_err();
        assert!(path.contains("repo file"), "{path}");
        let project = library_guard(
            "In Cairn Memory the brief is small",
            &names(&["Cairn Memory"]),
        )
        .unwrap_err();
        assert!(project.contains("Cairn Memory"), "{project}");
        assert!(library_guard("cairnish tools are fine", &names(&["Cairn"])).is_ok());
        assert!(library_guard("Merge to main first", &names(&["main"])).is_ok());
        let repo = library_guard("Check acme/matrix docs", &names(&["acme/matrix"])).unwrap_err();
        assert!(repo.contains("acme/matrix"), "{repo}");
        assert!(library_guard("Use arcane-warren art", &names(&["arcane-warren"])).is_err());
    }
}
