use super::*;

#[test]
fn durable_state_replacement_preserves_all_bytes() {
    let path = std::env::temp_dir().join(new_id("outbox-test"));
    create_tree(&path).unwrap();
    let value = json!({"body": "a\u{001e}b\u{001f}c"});
    replace(&path.join("state"), &value).unwrap();
    assert_eq!(read::<Value>(&path.join("state")).unwrap(), value);
    fs::remove_dir_all(path).unwrap();
}

fn test_journal() -> Journal {
    let root = std::env::temp_dir().join(new_id("journal-test"));
    create_tree(&root).unwrap();
    Journal::new(&root, "test-session")
}

fn capture(id: &str) -> Record {
    Record::Admission(Admission {
        id: id.to_owned(),
        fingerprint: "test-device".to_owned(),
        chain: "test-chain".to_owned(),
        at: 1,
        kind: Kind::Capture,
        body: json!({"content":"test body"}),
        imported: false,
        agent: None,
    })
}

#[test]
fn a_queued_capture_can_be_published_from_the_journal() {
    let journal = test_journal();
    journal.append(&capture("queued")).unwrap();
    journal
        .try_publish(Instant::now() + Duration::from_secs(10))
        .unwrap();
    let state = journal.checkpoint().unwrap();
    assert_eq!(state.pending.len(), 1);
    assert_eq!(state.pending[0].admission, "queued");
    fs::remove_dir_all(journal.dir.parent().unwrap()).unwrap();
}

#[test]
fn an_open_writer_pin_prevents_idle_retirement_and_final_tail_is_rescanned() {
    let journal = test_journal();
    journal.append(&capture("settled")).unwrap();
    let mut state = journal.checkpoint().unwrap();
    let first = state.incarnation.clone();
    let journal_path = journal.dir.join(format!("{first}.journal"));
    state.offset = fs::metadata(&journal_path).unwrap().len();
    journal.save(&state).unwrap();

    let pin_path = journal
        .dir
        .join(format!("{first}.writers"))
        .join("live-test-pin");
    let pin = journal::lock(&pin_path).unwrap().unwrap();
    // The reclaimer's candidate scan has finished while this producer still owns a pin.
    journal.retire(&mut state).unwrap();
    assert_eq!(state.incarnation, first);
    assert!(journal_path.exists());
    journal.append(&capture("fresh-tail")).unwrap();
    fs::remove_file(pin_path).unwrap();
    drop(pin);
    journal.retire(&mut state).unwrap();
    assert_eq!(state.incarnation, first);
    let mut seen = Vec::new();
    journal
        .scan(&state, |frame| {
            if let Record::Admission(admission) = &frame.record {
                seen.push(admission.id.clone());
            }
        })
        .unwrap();
    assert_eq!(seen, ["fresh-tail"]);
    journal.append(&capture("successor")).unwrap();
    let mut pending = Vec::new();
    journal
        .scan(&state, |frame| {
            if let Record::Admission(admission) = &frame.record {
                pending.push(admission.id.clone());
            }
        })
        .unwrap();
    assert_eq!(pending, ["fresh-tail", "successor"]);

    state.offset = fs::metadata(&journal_path).unwrap().len();
    journal.save(&state).unwrap();
    journal.retire(&mut state).unwrap();
    assert_ne!(state.incarnation, first);
    assert!(!journal_path.exists());
    assert_eq!(journal.checkpoint().unwrap().incarnation, state.incarnation);
    fs::remove_dir_all(journal.dir.parent().unwrap()).unwrap();
}

#[test]
fn a_lost_reference_is_rebuilt_and_a_different_candidate_holds() {
    let journal = test_journal();
    journal.append(&capture("candidate")).unwrap();
    let mut state = journal.checkpoint().unwrap();
    let journal::Next::Record(frame) = journal.next_head(&state, u64::MAX).unwrap() else {
        panic!("expected a complete frame");
    };
    let Record::Admission(admission) = &frame.record else {
        panic!("expected admission");
    };
    journal
        .publish(
            &mut state,
            &frame,
            admission,
            "test-device".to_owned(),
            None,
        )
        .unwrap();
    let mut restored = state.pending[0].clone();
    journal.forget_ticket(restored.number).unwrap();
    journal.sync_ticket(&restored).unwrap();
    assert_eq!(
        journal
            .ticket_on_disk(restored.number)
            .unwrap()
            .unwrap()
            .admission,
        "candidate"
    );
    state.pending.clear();
    journal.save(&state).unwrap();
    restored.admission = "different".to_owned();
    journal.sync_ticket(&restored).unwrap();
    assert_eq!(
        journal
            .publish(
                &mut state,
                &frame,
                admission,
                "test-device".to_owned(),
                None
            )
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    fs::remove_dir_all(journal.dir.parent().unwrap()).unwrap();
}

#[test]
fn a_committed_ticket_can_only_recover_at_its_verified_position() {
    let journal = test_journal();
    journal.append(&capture("committed")).unwrap();
    let mut state = journal.checkpoint().unwrap();
    let journal::Next::Record(frame) = journal.next_head(&state, u64::MAX).unwrap() else {
        panic!("expected a complete frame");
    };
    let Record::Admission(admission) = &frame.record else {
        panic!("expected admission");
    };
    journal
        .publish(
            &mut state,
            &frame,
            admission,
            "test-device".to_owned(),
            None,
        )
        .unwrap();
    let path = journal.dir.join(format!("{}.journal", state.incarnation));
    let original = fs::read(&path).unwrap();
    let mut damaged = original.clone();
    let body_end = frame.position.end as usize - 2;
    damaged[body_end] ^= 0x18;
    fs::write(&path, &damaged).unwrap();
    assert_eq!(
        journal.next_head(&state, u64::MAX).err().unwrap().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(journal.checkpoint().unwrap().offset, state.offset);
    fs::write(&path, original).unwrap();
    let journal::Next::Record(restored) = journal.next_head(&state, u64::MAX).unwrap() else {
        panic!("expected the original frame");
    };
    assert_eq!(
        restored.position,
        journal.checkpoint().unwrap().pending[0].position
    );
    fs::remove_dir_all(journal.dir.parent().unwrap()).unwrap();
}

fn test_spool() -> Spool {
    let root = std::env::temp_dir().join(new_id("spool-test"));
    create_tree(&root).unwrap();
    Spool {
        dir: root.join("spool"),
        installation: root.join("installation"),
        fingerprint: "test-fingerprint".to_owned(),
        config: Config::new("http://127.0.0.1:1", "isolated-outbox-token").unwrap(),
        warned: std::cell::Cell::new(false),
        agent: None,
    }
}

fn admit_captures(spool: &Spool, session: &str, count: usize) {
    for index in 0..count {
        spool
            .admit(
                session,
                "chain",
                Kind::Capture,
                json!({"event_id": format!("event-{index}"), "content": "waiting"}),
            )
            .unwrap();
    }
}

/// Every file under `dir` with its size.
fn tree(dir: &Path) -> Vec<(PathBuf, u64)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(tree(&path));
        } else {
            found.push((path, entry.metadata().map_or(0, |meta| meta.len())));
        }
    }
    found.sort();
    found
}

#[test]
fn doctor_counts_every_unticketed_capture_and_warns_past_the_cap() {
    let spool = test_spool();
    admit_captures(&spool, "busy", MAX_WAITING);
    let before = tree(&spool.dir);
    let lines = messages(&spool).unwrap();
    assert_eq!(tree(&spool.dir), before, "diagnosing changes nothing");
    assert_eq!(lines, [format!("{MAX_WAITING} retained captures")]);
    admit_captures(&spool, "busy", 1);
    admit_captures(&spool, "other", 1);
    // Nothing is dropped past the cap, and the next hook says so once.
    replace(&spool.dir.join("depth"), &spool.snapshot()).unwrap();
    spool.warned.set(false);
    admit_captures(&spool, "other", 1);
    assert!(
        spool.warned.get(),
        "a hook warns about a backlog past the cap"
    );
    let lines = messages(&spool).unwrap();
    assert!(
        lines.contains(&"259 retained captures".to_owned()),
        "{lines:?}"
    );
    assert!(
        lines.contains(&"outbox retains more than 256 captures".to_owned()),
        "{lines:?}"
    );
    fs::remove_dir_all(spool.dir.parent().unwrap()).unwrap();
}

#[test]
fn delivered_bytes_do_not_warn_about_a_backlog() {
    let spool = test_spool();
    spool.warned.set(true);
    admit_captures(&spool, "past", 100);
    let journal = spool.journal("past");
    let mut state = journal.checkpoint().unwrap();
    state.offset = fs::metadata(journal.log(&state.incarnation)).unwrap().len();
    journal.save(&state).unwrap();
    assert!(state.offset > (MAX_WAITING as u64 + 1) * 81);
    spool.warned.set(false);
    admit_captures(&spool, "now", 1);
    assert!(!spool.warned.get(), "nothing but one capture is waiting");
    fs::remove_dir_all(spool.dir.parent().unwrap()).unwrap();
}

#[test]
fn two_torn_writes_in_a_row_do_not_hide_the_write_after_them() {
    let journal = test_journal();
    journal.append(&capture("torn")).unwrap();
    let state = journal.checkpoint().unwrap();
    let log = journal.log(&state.incarnation);
    let whole = fs::read(&log).unwrap();
    let start = usize::try_from(state.offset).unwrap();
    // One write stopped inside its frame header, the next inside its body.
    let mut bytes = whole[..start].to_vec();
    bytes.extend(&whole[start..start + 30]);
    bytes.extend(&whole[start..whole.len() - 20]);
    fs::write(&log, bytes).unwrap();
    journal.append(&capture("whole")).unwrap();
    let mut read = Vec::new();
    journal
        .scan(&state, |frame| {
            if let Record::Admission(admission) = &frame.record {
                read.push(admission.id.clone());
            }
        })
        .unwrap();
    assert_eq!(read, ["whole"]);
    fs::remove_dir_all(journal.dir.parent().unwrap()).unwrap();
}

#[test]
fn doctor_reports_unreadable_journal_evidence_and_an_incomplete_count() {
    let spool = test_spool();
    admit_captures(&spool, "readable", 2);
    admit_captures(&spool, "damaged", 2);
    let journal = spool.journal("damaged");
    let state = journal.checkpoint().unwrap();
    fs::write(journal.log(&state.incarnation), b"not a journal").unwrap();
    let lines = messages(&spool).unwrap();
    assert!(
        lines
            .iter()
            .any(|line| line.ends_with("journal evidence requires recovery")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("at least 2 retained captures")),
        "the readable session is still counted, and the count says it is incomplete: {lines:?}"
    );
    assert!(
        lines.iter().all(|line| !line.contains("waiting")),
        "diagnostics carry no capture text"
    );
    fs::remove_dir_all(spool.dir.parent().unwrap()).unwrap();
}

#[test]
fn an_admission_records_its_agent_and_one_written_without_it_still_reads() {
    let Record::Admission(admitted) = capture("with-agent") else {
        unreachable!()
    };
    let mut value = serde_json::to_value(Admission {
        agent: Some("hermes".to_owned()),
        ..admitted
    })
    .unwrap();
    let read: Admission = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(read.agent.as_deref(), Some("hermes"));
    // A frame an earlier 0.1.22 build wrote has no such field: it reads, and sends as a bare hook.
    value.as_object_mut().unwrap().remove("agent");
    let old: Admission = serde_json::from_value(value).unwrap();
    assert_eq!(old.agent, None);
    let Record::Admission(bare) = capture("bare") else {
        unreachable!()
    };
    assert!(serde_json::to_value(bare).unwrap().get("agent").is_none());
}

#[test]
fn a_conflict_is_not_a_hook_failure_but_other_failures_are_recorded_by_class() {
    let spool = test_spool();
    let status = |status: u16| Error::Status {
        status,
        message: "not now".to_owned(),
    };
    // A 409 is an answer about the entry, not a failing hook (ported from the replay 409 test).
    spool.failure(&status(409));
    assert!(read::<HealthError>(&spool.health_path()).is_err());
    for (error, class) in [
        (status(401), "auth"),
        (status(403), "auth"),
        (status(503), "server"),
        (Error::Request("connection refused".to_owned()), "network"),
    ] {
        // `failure` takes its lock without waiting and skips the record when it is held, for
        // example by a process another test is just starting: repeat for a limited time.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            spool.failure(&error);
            let recorded = read::<HealthError>(&spool.health_path()).map(|health| health.class);
            if recorded.as_ref().is_ok_and(|recorded| recorded == class) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{class} was not recorded: {recorded:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    fs::remove_dir_all(spool.dir.parent().unwrap()).unwrap();
}

#[test]
fn rule_cards_held_by_a_closed_account_advise_no_new_token() {
    let refused = |message: &str| Error::Status {
        status: 401,
        message: message.to_owned(),
    };
    assert_eq!(
        cards::actionable(&refused(crate::ACCOUNT_CLOSED)),
        Some(crate::ACCOUNT_CLOSED)
    );
    assert!(
        cards::actionable(&refused("device is revoked"))
            .is_some_and(|advice| advice.contains("cairn setup"))
    );
}

#[test]
fn an_mcp_server_is_told_from_a_hook_by_its_arguments() {
    use transfer::{cmdline_runs_mcp, line_runs_mcp, windows_process};
    // Linux `/proc/<pid>/cmdline`, and `ps`, whose `comm` is only the program's name.
    assert!(cmdline_runs_mcp(b"/home/dev/.local/bin/cairn\0mcp\0"));
    assert!(cmdline_runs_mcp(b"/home/Dev Person/My Tools/cairn\0mcp\0"));
    assert!(!cmdline_runs_mcp(b"cairn\0hook\0claude-code\0Stop\0"));
    assert!(!cmdline_runs_mcp(
        b"/home/dev/mcp tools/cairn\0outbox\0drain\0"
    ));
    assert!(line_runs_mcp("/home/dev/.local/bin/cairn mcp\n", "cairn"));
    // macOS `ps -o comm=` and `-o args=`.
    for program in [
        "/Users/dev/.local/bin/cairn",
        "/Users/Dev Person/.local/bin/cairn",
        "cairn",
    ] {
        assert!(
            line_runs_mcp(&format!("{program} mcp\n"), program),
            "{program}"
        );
        let hook = format!("{program} hook codex Stop\n");
        assert!(!line_runs_mcp(&hook, program), "{program}");
    }
    // Windows `ProcessId`, `ExecutablePath` and `CommandLine`.
    for (line, expected) in [
        (
            "4242\tC:\\Users\\Dev Person\\cairn.exe\t\"C:\\Users\\Dev Person\\cairn.exe\" mcp",
            true,
        ),
        (
            "7\tC:\\Program Files\\cairn.exe\tC:\\Program Files\\cairn.exe mcp",
            true,
        ),
        ("8\tC:\\cairn\\cairn.exe\tcairn  mcp", true),
        (
            "9\tC:\\cairn\\cairn.exe\t\"C:\\cairn\\cairn.exe\" hook claude-code Stop",
            false,
        ),
    ] {
        let (_, program, command_line) = windows_process(line).unwrap();
        assert_eq!(line_runs_mcp(command_line, program), expected, "{line}");
    }
}

#[test]
fn a_ticket_from_a_writer_killed_before_the_checkpoint_is_finished_not_rejected() {
    let publisher = |journal: &Journal| {
        journal.append(&capture("candidate")).unwrap();
        let first = journal.checkpoint().unwrap();
        let journal::Next::Record(frame) = journal.next_head(&first, u64::MAX).unwrap() else {
            panic!("no admission")
        };
        let dir = journal.dir.clone();
        move |entry: Option<Value>| {
            let journal = Journal::open(dir.clone()).unwrap();
            let journal::Record::Admission(admission) = &frame.record else {
                panic!("no admission")
            };
            // Each writer is killed before it saves the checkpoint, so no ticket is recorded.
            let mut state = journal.checkpoint().unwrap();
            state.pending.clear();
            journal
                .publish(
                    &mut state,
                    &frame,
                    admission,
                    "test-device".to_owned(),
                    entry,
                )
                .map(|()| state.pending[0].entry.clone())
        }
    };
    let entry = json!({"kind": "capture"});
    let journal = test_journal();
    let publish = publisher(&journal);
    assert_eq!(publish(None).unwrap(), None);
    assert_eq!(publish(Some(entry.clone())).unwrap(), Some(entry.clone()));
    assert_eq!(publish(None).unwrap(), Some(entry.clone()));
    // Killed between the frozen entry and its ticket: no ticket ever recorded that file.
    let unticketed = test_journal();
    let publish = publisher(&unticketed);
    replace(&unticketed.dir.join("wire-1"), &json!({"kind": "half"})).unwrap();
    assert_eq!(publish(Some(entry.clone())).unwrap(), Some(entry));
    for journal in [journal, unticketed] {
        fs::remove_dir_all(journal.dir.parent().unwrap()).unwrap();
    }
}

/// The drainer outlives its hook: it must not hold the folder the hook ran in.
#[test]
fn a_drainer_runs_in_its_spool_and_still_finds_its_config() {
    let spool = test_spool();
    let child = spool.drainer(PathBuf::from("cairn"), Path::new("relative/config.json"));
    assert_eq!(child.get_current_dir(), Some(spool.dir.as_path()));
    let config = child
        .get_envs()
        .find_map(|(name, value)| (name == "CAIRN_CONFIG").then_some(value).flatten());
    let here = std::env::current_dir().unwrap();
    assert_eq!(
        config.map(PathBuf::from),
        Some(here.join("relative/config.json"))
    );
    fs::remove_dir_all(spool.dir.parent().unwrap()).unwrap();
}

#[test]
fn a_clock_set_back_does_not_stop_wake_ups() {
    let spool = test_spool();
    create_tree(&spool.dir).unwrap();
    replace(&spool.own("last-wake"), &now()).unwrap();
    assert!(spool.woken_recently());
    replace(&spool.own("last-wake"), &(now() + 3600)).unwrap();
    assert!(!spool.woken_recently());
    fs::remove_dir_all(spool.dir.parent().unwrap()).unwrap();
}

/// Cairn removes this folder only during a retirement: a cleaner of empty folders could at any
/// time.
fn remove_writers_folder(journal: &Journal) {
    let writers = fs::read_dir(&journal.dir)
        .unwrap()
        .flatten()
        .find(|entry| entry.path().extension().is_some_and(|end| end == "writers"))
        .unwrap();
    fs::remove_dir(writers.path()).unwrap();
}

#[test]
fn a_journal_that_lost_its_writers_folder_does_not_make_an_append_spin() {
    let journal = test_journal();
    journal.append(&capture("first")).unwrap();
    remove_writers_folder(&journal);
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // Under a drainer's replay lock the append fails; without one it repairs the folder.
        let drainer = journal.replay_lock().unwrap();
        // A hook with 100 ms of its budget left waits no longer than that.
        crate::hook::budget::shorten(Duration::from_millis(1150));
        let started = Instant::now();
        let busy = journal.append(&capture("while-draining")).is_ok();
        let in_budget = started.elapsed() < Duration::from_secs(1);
        drop(drainer);
        let idle = journal.append(&capture("after")).is_ok();
        done.send((busy, in_budget, idle))
    });
    assert_eq!(
        ended.recv_timeout(Duration::from_secs(20)),
        Ok((false, true, true))
    );
}

#[test]
fn an_append_waits_for_a_drainer_before_it_repairs_a_lost_writers_folder() {
    let journal = test_journal();
    journal.append(&capture("first")).unwrap();
    remove_writers_folder(&journal);
    // Its own handle: a lock held here keeps out the append as another process's does.
    let drainer = journal.replay_lock().unwrap().unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(drainer);
    });
    journal.append(&capture("while-draining")).unwrap();
    release.join().unwrap();
    let mut seen = Vec::new();
    journal
        .scan(&journal.checkpoint().unwrap(), |frame| {
            if let Record::Admission(admission) = &frame.record {
                seen.push(admission.id.clone());
            }
        })
        .unwrap();
    assert_eq!(seen, ["first", "while-draining"]);
}
