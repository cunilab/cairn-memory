use super::*;

#[test]
fn project_names_follow_claude_encoding() {
    assert_eq!(
        project_folder("/home/a_b/repo.with spaces/😀"),
        "-home-a-b-repo-with-spaces---"
    );
    assert_eq!(
        project_folder(&format!("/{}😀", "a".repeat(215))),
        format!("-{}-fz2wq3", "a".repeat(199))
    );
    assert!(valid_project_dir_name("cairn_project-2"));
    for invalid in ["../outside", ".", "", "café", "CON", "com1", "LpT9"] {
        assert!(!valid_project_dir_name(invalid), "{invalid}");
    }
}

#[test]
fn non_initialized_project_memory_stays_personal() {
    let raw = "---\r\nname: Working decisions\r\ndescription: >-\r\n  Keep decisions scoped\r\n  to the relevant workspace.\r\nmetadata: { type: project }\r\n---\r\n";
    let ImportRecord {
        args: record,
        clipped,
    } = import_record(raw, "/tmp/note.md", false).unwrap().unwrap();
    assert_eq!(record["kind"], "fact");
    assert_eq!(record["scope"], "personal");
    assert_eq!(
        record["summary"],
        "Keep decisions scoped to the relevant workspace."
    );
    assert_eq!(record["reason"], "Imported from Claude memory");
    assert!(!clipped);
}

#[test]
fn claude_project_import_fact_both_scopes_and_empty_body() {
    let source = "/tmp/project.md";
    let body = "# Release notes\n\n**Why:** Releasing weekly gives the team a clear review window.\n\nPinned history\n";
    let with_why = format!(
        "---\nname: Project release cadence\ndescription: Releases happen every Friday before the deployment window.\nmetadata:\n  type: project\n---\n{body}"
    );
    for (has_project, scope) in [(true, "project"), (false, "personal")] {
        let ImportRecord { args, clipped } = import_record(&with_why, source, has_project)
            .unwrap()
            .unwrap();
        assert!(!clipped);
        assert_eq!(args["kind"], "fact");
        assert_eq!(args["scope"], scope);
        assert_eq!(args["title"], "Project release cadence");
        assert_eq!(
            args["summary"],
            "Releases happen every Friday before the deployment window."
        );
        assert_eq!(args["evidence"], json!([source]));
        assert_eq!(args["detail"], body);
        assert_eq!(
            args["reason"],
            "Releasing weekly gives the team a clear review window."
        );
    }

    let empty = "---\nname: Working decisions\ndescription: Keep decisions scoped to the relevant workspace.\nmetadata: { type: project }\n---\n";
    for (has_project, scope) in [(true, "project"), (false, "personal")] {
        let ImportRecord { args, clipped } =
            import_record(empty, source, has_project).unwrap().unwrap();
        assert!(!clipped);
        assert_eq!(args["kind"], "fact");
        assert_eq!(args["scope"], scope);
        assert_eq!(args["title"], "Working decisions");
        assert_eq!(
            args["summary"],
            "Keep decisions scoped to the relevant workspace."
        );
        assert_eq!(args["evidence"], json!([source]));
        assert_eq!(args["detail"], "");
        assert_eq!(args["reason"], "Imported from Claude memory");
    }
}
