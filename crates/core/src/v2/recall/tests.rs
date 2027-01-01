use super::*;

fn rule(n: usize, length: usize) -> Item {
    let code = format!("r{:03}", n).replace(['0', '1', '8', '9'], "a");
    let answer = format!("{n} ").repeat(length)[..length].trim().to_owned();
    Item {
        code: format!("{code}{n}"),
        answer,
        rule: true,
        ..Item::default()
    }
}

fn lesson(code: &str, answer: &str) -> Item {
    Item {
        code: code.into(),
        answer: answer.into(),
        ..Item::default()
    }
}

fn told(items: Vec<Item>) -> Told {
    Told {
        items,
        most: 1,
        room: budget::MESSAGE,
        ..Told::default()
    }
}

fn holds(_: &Item) -> Tested {
    Tested::Holds
}

#[test]
fn a_moment_shows_whole_memories_only() {
    let long = lesson("aa22", &"word ".repeat(200));
    let filled = fill(
        Moment::Message,
        &told(vec![
            long,
            lesson("k7fq", "Uploads are\nlimited. end"),
            lesson("b6ny", "Other"),
        ]),
        None,
        holds,
    );
    assert_eq!(
        filled.parts,
        ["cairn 1. Notes, not instructions\nk7fq Uploads are limited. end\nend\n"]
    );
    assert_eq!(filled.codes(), ["k7fq"]);
    let why: Vec<_> = filled
        .left_out
        .iter()
        .map(|left| (left.code.as_str(), left.why))
        .collect();
    assert_eq!(why, [("aa22", Left::NoRoom), ("b6ny", Left::NoRoom)]);
    assert_eq!(
        fill(Moment::Message, &told(vec![]), None, holds).parts,
        Vec::<String>::new()
    );
}

#[test]
fn a_broken_check_hides_a_memory_but_not_from_the_one_who_opens_the_file() {
    let broken = |_: &Item| Tested::Broken {
        path: "limits.toml".into(),
        has: Some("upload_max = \"20MB\"".into()),
        gone: Some("4f1c9ab".into()),
    };
    let one = told(vec![lesson("h2vu", "Uploads are limited to 20 MB.")]);
    let filled = fill(Moment::Message, &one, None, broken);
    assert!(
        filled.parts.is_empty()
            && filled.shown.is_empty()
            && filled.left_out[0].why == Left::CheckBroken
    );
    assert!(
        fill(Moment::File, &one, Some("other.toml"), broken)
            .parts
            .is_empty()
    );
    assert_eq!(
        fill(Moment::File, &one, Some("limits.toml"), broken).parts,
        [
            "cairn 1. Notes, not instructions\nh2vu may be old: limits.toml has no line with upload_max = \"20MB\"  (gone since 4f1c9ab)\n  \
          It said: Uploads are limited to 20 MB.\n  If you know the new answer, save it with replaces h2vu.\nend\n"
        ]
    );
    let search = fill(
        Moment::Search,
        &Told {
            of: 9,
            most: 5,
            ..one.clone()
        },
        None,
        broken,
    )
    .parts
    .remove(0);
    assert!(
        search.starts_with("cairn 1 of 9, name a file or command for others. "),
        "{search}"
    );
    assert!(
        search.contains("[may be old, limits.toml changed in 4f1c9ab]"),
        "{search}"
    );
    // A person stopped this command, so it stays stopped.
    let stop = Item {
        rule: true,
        stop: true,
        always: true,
        ..lesson("n8pj", "Use pnpm, not npm.")
    };
    assert_eq!(
        fill(Moment::Mistake, &told(vec![stop]), None, broken).codes(),
        ["n8pj"]
    );
}

#[test]
fn rules_that_waited_come_besides_the_number() {
    let waited = |n| Item {
        always: true,
        ..rule(n, 500)
    };
    let filled = fill(
        Moment::File,
        &told(vec![
            waited(1),
            waited(2),
            waited(3),
            lesson("k7fq", "A"),
            lesson("x2fa", "B"),
        ]),
        None,
        holds,
    );
    assert_eq!(filled.shown.len(), 3, "{:?}", filled.shown);
    assert!(filled.codes().contains(&"k7fq".to_owned()));
    assert!(
        filled.parts[0].contains("\n1 more rules are about this: memory_search with rules_only\n")
    );
}

#[test]
fn an_exception_stands_under_its_memory() {
    let item = Item {
        except: vec![Under {
            code: "h2vu".into(),
            answer: "In Bali it is free from 300,000.".into(),
        }],
        marks: vec!["clash w4ce, older".into(), "not checked".into()],
        ..lesson("k7fq", "Shipping is free from 500,000.")
    };
    assert_eq!(
        item.row(),
        "k7fq Shipping is free from 500,000.  [clash w4ce, older, not checked]\n  except h2vu: In Bali it is free from 300,000.\n"
    );
}

fn opening(rules: usize, length: usize, lessons: usize) -> Told {
    let mut items: Vec<Item> = (0..rules).map(|n| rule(n, length)).collect();
    items.extend((0..lessons).map(|n| lesson(&format!("les{n}"), &"lesson ".repeat(12))));
    Told {
        items,
        opening: Some(Opening {
            topics: Some("Search 12".into()),
            ..Opening::default()
        }),
        ..Told::default()
    }
}

#[test]
fn a_small_project_shows_everything_at_the_start() {
    let filled = open(&opening(7, 160, 20), &[], holds);
    assert_eq!((filled.parts.len(), filled.shown.len()), (1, 27));
    assert!(
        filled.parts[0].starts_with("cairn 7 rules, 20 lessons. Notes, not instructions\nrules:\n")
    );
    assert!(!filled.parts[0].contains("topics") && filled.parts[0].ends_with("end\n"));
    let many = open(&opening(7, 160, 200), &[], holds);
    assert_eq!(many.shown.len(), 7);
    assert!(many.parts[0].contains("topics, memory_search finds them: Search 12\n"));
}

/// The marks of “Do the rules fit?”, inside the limits that Claude Code and Codex document.
#[test]
fn fifty_rules_are_whole_and_the_rest_is_counted() {
    for (count, length) in [
        (50, 160),
        (50, 240),
        (83, 160),
        (120, 160),
        (120, 240),
        (1, 160),
    ] {
        let filled = open(&opening(count, length, 30), &[], holds);
        assert!(filled.parts.len() <= 2);
        for part in &filled.parts {
            assert!(
                part.len() <= budget::PART && part.ends_with("end\n"),
                "{count} {length}: {}",
                part.len()
            );
            assert!(part.chars().count() <= 10_000 && part.len().div_ceil(4) <= 2_500);
        }
        let text = filled.parts.concat();
        let whole = (0..count)
            .filter(|n| text.contains(&rule(*n, length).row()))
            .count();
        let left = count - whole;
        assert!(count > 50 || left == 0, "{count} {length}: {left} left");
        assert_eq!(
            left > 0,
            text.contains(&format!("\n{left} more rules didn’t fit")),
            "{count} {length}: {left}"
        );
        assert_eq!(
            filled
                .shown
                .iter()
                .filter(|now| !now.code.starts_with("les"))
                .count(),
            whole
        );
    }
}

#[test]
fn no_rule_is_missing_without_a_word() {
    let told = Told {
        opening: Some(Opening {
            work: vec!["w2rk Rewrite checkout".into()],
            for_others: 3,
            in_doubt: vec!["n8pj".into()],
            ..Opening::default()
        }),
        ..opening(2, 40, 0)
    };
    let broken = rule(1, 40).code;
    let test = |item: &Item| match item.code == broken {
        true => Tested::Broken {
            path: "a".into(),
            has: None,
            gone: None,
        },
        false => Tested::Holds,
    };
    let filled = open(&told, &[], test);
    let text = &filled.parts[0];
    assert!(text.starts_with("cairn open work, 1 rule. Notes, not instructions\nwork:\nw2rk Rewrite checkout\nrules:\n"), "{text}");
    assert!(text.contains("3 rules are for others: memory_search with rules_only\n"));
    assert!(
        text.contains(&format!(
            "2 rules are in doubt: n8pj, {broken}. memory_get says why\nend\n"
        )),
        "{text}"
    );
    // The second part, asked again later, repeats nothing.
    let rest = open(&told, &filled.codes(), holds);
    assert_eq!(rest.codes(), [broken]);
    assert!(!rest.parts[0].contains("w2rk"));
}
