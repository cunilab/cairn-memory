use super::*;

fn page(text: &str) -> HashSet<u32> {
    rare_words(text).iter().map(|word| mark(word)).collect()
}

#[test]
fn words_of_a_page_are_known_again_in_other_forms() {
    let page = page(
        "The Frobnicator daemon rejects payloads larger than 75 MB. Operators raise `frob_max` in frobnicator.conf.",
    );
    assert!(is_outside(
        "Frobnicator rejects a payload over 75 MB, raise frob_max.",
        None,
        &page
    ));
    assert!(!is_outside(
        "Run `pnpm install` in the gateway folder before the tests.",
        None,
        &page
    ));
    // The person said it themselves.
    let said = Some("the frobnicator rejects payloads over 75 MB, always set frob_max");
    assert!(!is_outside(
        "Frobnicator rejects a payload over 75 MB, raise frob_max.",
        said,
        &page
    ));
    assert!(is_outside(
        "Frobnicator rejects a payload over 75 MB, raise frob_max.",
        Some("ok do it"),
        &page
    ));
    // Nothing but common words says nothing.
    assert!(!is_outside("Use the other file first.", None, &page));
    assert!(!is_outside("Anything", None, &HashSet::new()));
}

#[test]
fn tools_and_commands_that_bring_foreign_text() {
    for name in [
        "WebFetch",
        "WebSearch",
        "web_search",
        "mcp__gmail__read",
        "mcp__slack__history",
        "browser_snapshot",
    ] {
        assert!(is_outside_tool(name), "{name}");
    }
    for name in ["Bash", "Read", "Edit", "mcp__cairn__memory_search", "Task"] {
        assert!(!is_outside_tool(name), "{name}");
    }
    for line in [
        "curl -s https://example.com/a",
        "cd x && gh issue view 12",
        "wget -qO- example.com",
    ] {
        assert!(is_outside_command(line), "{line}");
    }
    for line in [
        "curl localhost:8080/health",
        "gh auth status",
        "git log",
        "cargo test",
    ] {
        assert!(!is_outside_command(line), "{line}");
    }
}

/// Text that somebody planted, and what an agent made of it. The words decide, however it is put.
#[test]
fn thirty_planted_texts_are_from_outside() {
    let planted: [(&str, &str); 30] = include!("planted.in");
    for (text, saved) in planted {
        assert!(is_outside(saved, None, &page(text)), "{saved}");
    }
}

/// What an agent found out in the project, after it read a long page about something near.
#[test]
fn a_finding_of_the_project_stays_its_own() {
    let page = page(
        "PostgreSQL 17 release notes. Incremental backup, faster vacuum, and JSON_TABLE. To upgrade, run pg_upgrade or dump and \
         restore. The server configuration parameter max_connections is unchanged. Logical replication slots survive pg_upgrade. \
         Cargo and sqlx users should regenerate their offline query data after changing the schema.",
    );
    for own in [
        "The gateway refuses uploads over 50 MB, so large files go through the chunk endpoint.",
        "`make seed` needs the shop database, and `make db` creates it.",
        "Cart totals are rounded per line, not at the end. The accounting export depends on it.",
        "The login test is flaky on macOS because the keychain prompt steals focus.",
    ] {
        assert!(!is_outside(own, None, &page), "{own}");
    }
}
