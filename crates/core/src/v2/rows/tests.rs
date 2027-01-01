use super::*;
use crate::v2::reply::{Replaced, TopicSize};

fn near(code: &str, answer: &str, topic: &str, at: i64) -> Near {
    Near {
        code: code.into(),
        answer: answer.into(),
        topic: topic.into(),
        said_by_person: false,
        at,
    }
}

#[test]
fn a_save_lists_the_nearest() {
    let reply = Saved {
        code: "x2fa".into(),
        nearest: vec![
            near(
                "w4ce",
                "Cache search results for 30 seconds.",
                "Search",
                1_793_577_600,
            ),
            near(
                "m3kd",
                "Search shows at most 50 results.",
                "Search",
                1_796_083_200,
            ),
        ],
        near_topics: vec![TopicSize {
            topic: "Search".into(),
            memories: 12,
        }],
        ..Saved::default()
    };
    assert_eq!(
        saved(&reply),
        "Saved as x2fa. The nearest:\n\
         w4ce Cache search results for 30 seconds.  [Search, 2026-11-02]\n\
         m3kd Search shows at most 50 results.  [Search, 2026-12-01]\n\
         If one says something else about the same thing: memory_settle x2fa replaces w4ce, or same, both, unsure. Else you are done.\n\
         New topic. Near ones: Search 12\n"
    );
    let clash = Saved {
        clash: vec![near("w4ce", "x", "y", 0)],
        nearest: vec![],
        near_topics: vec![],
        ..reply.clone()
    };
    assert!(
        saved(&clash)
            .starts_with("Saved as x2fa. It clashes with w4ce:\nw4ce x  [y, 1970-01-01]\n")
    );
    let alone = Saved {
        nearest: vec![],
        near_topics: vec![],
        ..reply.clone()
    };
    assert_eq!(saved(&alone), "Saved as x2fa.\n");
    let same = Saved {
        same: true,
        ..alone.clone()
    };
    assert_eq!(
        saved(&same),
        "x2fa already says this, so nothing new was saved.\n"
    );
    let waits = Saved {
        reason: Some(Reason::NeedsPerson),
        replaced: Some(Replaced {
            code: "b6ny".into(),
            now: false,
            on_branch: None,
        }),
        ..alone
    };
    assert!(saved(&waits).contains("b6ny stays in force"));
}

#[test]
fn nothing_in_a_memory_ends_the_list_or_starts_a_line() {
    assert_eq!(one_line("end"), "[end]");
    assert_eq!(one_line(" end\n"), "[end]");
    assert_eq!(one_line("one\nk7fq two\r\nend"), "one k7fq two end");
    assert_eq!(indented("a\nend\n"), "  a\n  end\n");
}
