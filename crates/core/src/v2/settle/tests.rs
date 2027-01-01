use super::*;
use Choice::*;
use State::*;

fn lesson(code: &str) -> Known {
    Known {
        code: code.into(),
        state: Current,
        reason: None,
        replaced_by: None,
        rule: false,
        stop: false,
        by_person: false,
        outside: false,
        space: "in_shop".into(),
        width: 2,
        checked: Checked::Never,
        since: 10,
    }
}

fn person(code: &str) -> Known {
    Known {
        by_person: true,
        ..lesson(code)
    }
}

fn is(memory: Known, state: State, reason: Option<Reason>) -> Known {
    Known {
        state,
        reason,
        ..memory
    }
}

fn why<T: std::fmt::Debug>(result: Result<T, Refusal>) -> Why {
    result.unwrap_err().why
}

/// Each line of “Who may change a state”.
#[test]
fn one_memory() {
    let agent = Voice::Agent;
    for voice in [agent, Voice::Said, Voice::App] {
        for reason in [Reason::Unsure, Reason::Automated] {
            let waiting = is(lesson("w2aa"), Waiting, Some(reason));
            assert_eq!(one(Right, &waiting, voice), Ok(Change::To(Current, None)));
        }
        let broken = is(person("b2aa"), Disputed, Some(Reason::Check));
        assert_eq!(one(Right, &broken, voice), Ok(Change::To(Current, None)));
        assert_eq!(
            one(Wrong, &lesson("l2aa"), voice),
            Ok(Change::To(Disputed, Some(Reason::Wrong)))
        );
        assert_eq!(
            one(Right, &lesson("l2aa"), voice),
            Ok(Change::Nothing),
            "it is right already"
        );
    }
    // A person's words, and what only a person does.
    let stands = is(lesson("n2aa"), Waiting, Some(Reason::NeedsPerson));
    let gone = is(lesson("r2aa"), Retired, Some(Reason::Forgotten));
    for (choice, memory, to) in [
        (Right, &stands, Current),
        (Wrong, &person("p2aa"), Disputed),
        (Forget, &lesson("l2aa"), Retired),
        (Forget, &person("p2aa"), Retired),
        (Restore, &gone, Current),
    ] {
        assert_eq!(
            why(one(choice, memory, agent)),
            Why::NeedsPerson,
            "{choice:?}"
        );
        for voice in [Voice::Said, Voice::App] {
            assert!(
                matches!(one(choice, memory, voice), Ok(Change::To(state, _)) if state == to),
                "{choice:?}"
            );
        }
    }
    assert_eq!(
        why(one(Right, &gone, Voice::Said)),
        Why::NeedsPerson,
        "restore says it"
    );
    let old = Known {
        replaced_by: Some("n3ww".into()),
        ..is(lesson("o2aa"), Replaced, None)
    };
    for choice in [Right, Wrong, Forget, Restore] {
        let refusal = one(choice, &old, Voice::App).unwrap_err();
        assert_eq!(refusal.why, Why::AlreadyReplaced);
        assert!(refusal.text.contains("n3ww"));
        assert_eq!(
            why(one(choice, &lesson("l2aa"), Voice::Script)),
            Why::Forbidden
        );
    }
}

/// Each line of “Who wins”.
#[test]
fn a_new_answer_and_an_old_one() {
    let new = |memory: Known| Known {
        since: 20,
        ..memory
    };
    let agent = Voice::Agent;
    assert_eq!(
        replace(&new(lesson("n2aa")), &lesson("o2aa"), agent),
        Ok(Replace::Now)
    );
    assert_eq!(
        replace(&new(person("n2aa")), &lesson("o2aa"), agent),
        Ok(Replace::Now)
    );
    // An agent against a person: only when the file changed, and never for a rule that blocks.
    let old = person("o2aa");
    assert_eq!(
        replace(&new(lesson("n2aa")), &old, agent),
        Ok(Replace::Waits)
    );
    let broken = Known {
        checked: Checked::Broken,
        ..old.clone()
    };
    assert_eq!(
        replace(&new(lesson("n2aa")), &broken, agent),
        Ok(Replace::Waits),
        "no proof"
    );
    let holds = Known {
        checked: Checked::Holds,
        ..new(lesson("n2aa"))
    };
    assert_eq!(
        replace(&holds, &old, agent),
        Ok(Replace::Waits),
        "the old one isn't broken"
    );
    assert_eq!(replace(&holds, &broken, agent), Ok(Replace::Now));
    let stop = Known {
        rule: true,
        stop: true,
        ..broken.clone()
    };
    assert_eq!(replace(&holds, &stop, agent), Ok(Replace::Waits));
    for voice in [Voice::Said, Voice::App] {
        assert_eq!(replace(&holds, &stop, voice), Ok(Replace::Now));
    }
    // Two people, or one who changed their mind: the later words.
    assert_eq!(replace(&new(person("n2aa")), &old, agent), Ok(Replace::Now));
    assert_eq!(
        why(replace(&old, &new(person("n2aa")), agent)),
        Why::NeedsPerson
    );
    // Outside text, other spaces, and one that is gone.
    let outside = Known {
        outside: true,
        ..new(lesson("n2aa"))
    };
    assert_eq!(replace(&outside, &lesson("o2aa"), agent), Ok(Replace::Now));
    for voice in [agent, Voice::App] {
        assert_eq!(why(replace(&outside, &old, voice)), Why::FromOutside);
        let mine = Known {
            space: "me_ann".into(),
            width: 1,
            ..new(person("n2aa"))
        };
        assert_eq!(why(replace(&mine, &lesson("o2aa"), voice)), Why::OtherSpace);
    }
    let replaced = Known {
        replaced_by: Some("n2aa".into()),
        ..is(old.clone(), Replaced, None)
    };
    assert_eq!(
        replace(&new(lesson("n2aa")), &replaced, agent),
        Ok(Replace::Nothing),
        "asked twice"
    );
    assert_eq!(
        why(replace(&new(lesson("x2aa")), &replaced, agent)),
        Why::AlreadyReplaced
    );
    assert_eq!(
        why(replace(&new(lesson("n2aa")), &old, Voice::Script)),
        Why::Forbidden
    );
}

#[test]
fn two_that_say_the_same() {
    let stays = |new: &Known, old: &Known| {
        same(new, old, Voice::Agent)
            .unwrap()
            .unwrap()
            .0
            .code
            .clone()
    };
    assert_eq!(
        stays(&lesson("n2aa"), &lesson("o2aa")),
        "o2aa",
        "the old one"
    );
    assert_eq!(
        stays(&person("n2aa"), &lesson("o2aa")),
        "n2aa",
        "a person's words don't hide behind an agent's"
    );
    assert_eq!(stays(&lesson("n2aa"), &person("o2aa")), "o2aa");
    let wide = Known {
        space: "team_t".into(),
        width: 3,
        ..lesson("t2aa")
    };
    assert_eq!(stays(&wide, &lesson("o2aa")), "t2aa", "the wider one");
    assert_eq!(stays(&lesson("n2aa"), &wide), "t2aa");
    assert_eq!(
        why(same(&person("n2aa"), &wide, Voice::Agent)),
        Why::OtherSpace,
        "a person's rule would be gone"
    );
    let other = Known {
        space: "in_farm".into(),
        ..lesson("f2aa")
    };
    assert_eq!(
        why(same(&other, &lesson("o2aa"), Voice::App)),
        Why::OtherSpace
    );
    let done = Known {
        replaced_by: Some("o2aa".into()),
        ..is(lesson("n2aa"), Replaced, None)
    };
    assert_eq!(
        same(&done, &lesson("o2aa"), Voice::Agent)
            .unwrap()
            .map(|_| ()),
        None,
        "asked twice"
    );
    assert_eq!(
        why(same(&done, &lesson("x2aa"), Voice::Agent)),
        Why::AlreadyReplaced
    );
}
