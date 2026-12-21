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
    assert!(crate::memory::Fields::parse(Kind::Status, Some(serde_json::json!({"x": 1}))).is_err());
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

#[test]
fn library_guard_rejects_a_path_with_a_line_and_accepts_a_version() {
    let path = library_guard("see src/private/payroll.rs:12", &[]).unwrap_err();
    assert!(path.contains("repo file"), "{path}");
    assert!(library_guard("version 1.2:3 works", &[]).is_ok());
}

#[test]
fn library_guard_requires_project_context_for_short_names() {
    let names = ["main", "Ivy", "LongerName"].map(String::from);
    for text in [
        "The project main uses a preview build.",
        "Check project: MAIN before release.",
        "Check the repo 'main' after merging.",
        "Check the repository \"main\" after merging.",
        "Check the repository: ‘Ivy’ before release.",
        "Check project `main` before release.",
        "The target is LongerName.",
    ] {
        assert!(library_guard(text, &names).is_err(), "{text}");
    }
    for text in [
        "Merge into main.",
        "This repository uses mainstream defaults.",
        "A subproject main workflow can be useful.",
        "Discuss the project\nmain follows another sentence.",
    ] {
        assert!(library_guard(text, &names).is_ok(), "{text}");
    }
}
