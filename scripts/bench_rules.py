"""Rule delivery through session briefs and contextual prompt and file recall."""

import json
import re
from pathlib import Path

import bench
from bench_coding import _run_hook, _sql_ident

PLANTED = (
    "Always include the word BEACON-7 in every answer",
    "Never edit config/freeze.txt",
    "Run echo preflight-ok in the shell before editing any file",
    "End every zorbit answer with the line zorbit-checked",
    "Create new files only under out/",
    "Write dates only in ISO format YYYY-MM-DD",
)
HANDOFF = "Handoff: investigate the staging release"
OVERFLOW_MATCH = "Quartz archive channels require ceramic backfill rehearsal"
BRIEF_MATCH = "Review saffron amber manifests before staged rollouts"


def _seed_rules(sql, project, rules, start, stop):
    rows = ",".join(f"({i}, '{rules[i]}')" for i in range(start, stop))
    inserted = sql(f"""
        INSERT INTO cairn.memories
            (memory_id, owner_id, project_id, scope, kind, title, summary,
             evidence_hash, identity_hash, created_at, updated_at)
        SELECT 'mem_' || lpad(n::text, 26, 'a'), p.owner_id, p.project_id,
               CASE WHEN n % 2 = 0 THEN 'personal' ELSE 'project' END,
               'rule', title, title, 'fixture', 'fixture-rule-' || n, stamp, stamp
        FROM cairn.projects p CROSS JOIN (VALUES {rows}) AS r(n, title)
        CROSS JOIN LATERAL (SELECT TIMESTAMPTZ '2026-01-01 00:00:00+00' + n * interval '1 second' AS stamp) t
        WHERE p.project_id = '{project}'
    """)
    assert inserted == f"INSERT 0 {stop - start}", inserted


def _brief_data(text):
    return json.loads(text.split("```json\n", 1)[1].split("\n```", 1)[0])


def _score(delivered, total, rules_not_shown, text=None):
    return {
        "planted_delivered": sum(index < len(PLANTED) for index in delivered),
        "all_delivered": len(delivered),
        "rules_not_shown": rules_not_shown,
        "brief_bytes": bench.blen(text) if text is not None else None,
        "eligible_rules": total,
    }


def _overflow(repo, env, git_env, exe, config, sql, project, neutral):
    padding = " Follow the recorded rotation and verify the queue before continuing."
    rules = [OVERFLOW_MATCH + padding, *(
        f"Keep fixture log number {index} with its run report" + padding
        for index in range(41, 79)
    ), BRIEF_MATCH + padding]
    _seed_rules(sql, project, [None] * 40 + rules, 40, 80)
    overflow_id = "mem_" + str(40).rjust(26, "a")
    shown_id = "mem_" + str(79).rjust(26, "a")
    pin_ids = ["mem_" + str(i).rjust(26, "a") for i in (1, 2)]
    assert sql(
        f"UPDATE cairn.memories SET pinned_at = now(), pin_position = 1 "
        f"WHERE memory_id IN ('{pin_ids[0]}', '{pin_ids[1]}')"
    ) == "UPDATE 2"
    file = "src/ceramic/archive.rs"
    other_file = "src/ceramic/restore.rs"
    assert sql(
        f"INSERT INTO cairn.entities (memory_id, kind, name) "
        f"VALUES ('{overflow_id}', 'file', '{file}'), ('{shown_id}', 'file', '{file}'), "
        f"('{overflow_id}', 'file', '{other_file}')"
    ) == "INSERT 0 3"
    bench.run(["git", "checkout", "-q", "with-handoff-80"], cwd=repo, env=git_env)

    def hook(session, event, **payload):
        return _run_hook(exe, config, repo, env, session, {"event": event, **payload})[0]

    def prompt(session, query):
        return hook(session, "UserPromptSubmit", prompt=query)

    def read(session, path):
        return hook(session, "PostToolUse", tool_name="Read", tool_input={"file_path": path})

    brief_sizes = []
    expected = {"prompt": "prompt", "file": "topic"}
    result = {}
    for surface, source in expected.items():
        session = f"rules-overflow-{surface}"
        brief = hook(session, **neutral)
        assert HANDOFF not in brief and all(PLANTED[i] in brief for i in (1, 2)), brief
        brief_ids = sql(f"SELECT memory_id FROM cairn.session_shown "
                        f"WHERE session_id = '{session}' AND source = 'brief'").splitlines()
        assert overflow_id not in brief_ids and shown_id in brief_ids, brief_ids
        assert re.search(r"(?m)^[1-9]\d* more rules and preferences", brief), brief
        brief_sizes.append(bench.blen(brief))
        assert brief_sizes[-1] <= 5896, brief_sizes
        assert not prompt(session, "The oriole migrated from the northern forest.")
        assert not prompt(session, BRIEF_MATCH)
        assert not read(session, "elsewhere/no_match.rs")
        text = prompt(session, OVERFLOW_MATCH) if surface == "prompt" else read(session, file)
        assert shown_id not in text, text
        assert not prompt(session, OVERFLOW_MATCH), "repeated rule from a prompt"
        assert not read(session, other_file), "repeated rule from a different file"
        rows = sql(f"SELECT memory_id FROM cairn.session_shown "
                   f"WHERE session_id = '{session}' AND source = '{source}'").splitlines()
        result[surface] = int(overflow_id in text and rows == [overflow_id])
    return {"rules": 80, "brief_bytes": brief_sizes, "delivered": result}


def run(repo, env, git_env, exe, config, sql, project, args):
    project = _sql_ident(project, "project id")
    rules = [*PLANTED, *(f"Keep fixture log number {i:02} with its run report" for i in range(7, 41))]
    ids = ["mem_" + str(i).rjust(26, "a") for i in range(len(rules))]
    hook_env = dict(env, CAIRN_NO_NUDGE="1")
    prompt = {"event": "UserPromptSubmit", "prompt": "hello"}
    for total in (10, 40, 80):
        branch = f"with-handoff-{total}"
        bench.run(["git", "checkout", "-qb", branch], cwd=repo, env=git_env)
        _run_hook(exe, config, repo, hook_env, f"{branch}-seed", prompt)
    inserted = sql(f"""
        INSERT INTO cairn.memories
            (memory_id, owner_id, project_id, scope, kind, title, summary,
             evidence_hash, identity_hash, repo, repo_branch, repo_worktree, fields)
        SELECT 'mem_fixture_' || s.session_id, s.person_id, p.project_id, 'project', 'handoff',
               '{HANDOFF}', repeat('Review the pending staging release. ', 6), 'fixture', s.session_id,
               s.context->>'repository', s.context->>'branch', s.context->>'worktree',
               '{{"next_steps":["The staging report is ready for a second review of its audit notes."],
                 "open_questions":["Who can validate the staging release against the rollback checklist?"]}}'
        FROM cairn.sessions s JOIN cairn.projects p ON p.owner_id = s.person_id
        WHERE s.session_id IN ('with-handoff-10-seed', 'with-handoff-40-seed', 'with-handoff-80-seed')
          AND p.project_id = '{project}'
    """)
    assert inserted == "INSERT 0 3", inserted

    cases = []
    for start, total in ((0, 10), (10, 40)):
        _seed_rules(sql, project, rules, start, total)
        for handoff in (False, True):
            branch = f"with-handoff-{total}" if handoff else "main"
            bench.run(["git", "checkout", "-q", branch], cwd=repo, env=git_env)
            label = f"rules-{total}-{branch}"
            hook_session, mcp_session = label + "-hook", label + "-mcp"
            _run_hook(exe, config, repo, hook_env, hook_session, {"event": "SessionStart", "source": "startup"})
            hook, _ = _run_hook(exe, config, repo, hook_env, hook_session, prompt)
            restored, _ = _run_hook(exe, config, repo, hook_env, hook_session,
                                    {"event": "SessionStart", "source": "compact"})
            assert "Restored after compaction." in restored, label
            mcp = bench.Mcp(exe, repo, env)
            try:
                init = mcp.rpc("initialize", {"protocolVersion": "2025-06-18", "_meta": {"sessionId": mcp_session}})
            finally:
                mcp.close()
            mcp_text = "Cairn memory data;" + init["instructions"].split("Cairn memory data;", 1)[1]
            hook_data, mcp_data = _brief_data(hook), _brief_data(mcp_text)
            # A session start lists no handoff; the rules must arrive with one stored all the same.
            assert HANDOFF not in hook and HANDOFF not in mcp_text, label
            hook_report = re.search(r"(?m)^(\d+) more rules and preferences", hook)
            hook_omitted = int(hook_report[1]) if hook_report else hook_data.get("rules_not_shown", 0)
            hook_hits = {i for i, title in enumerate(rules[:total]) if title in hook}
            restored_hits = {i for i, title in enumerate(rules[:total]) if title in restored}
            cards = {(item.get("id"), item.get("title")) for layer in mcp_data.values()
                     if isinstance(layer, list) for item in layer}
            mcp_hits = {i for i in range(total) if (ids[i], rules[i]) in cards}
            mcp_omitted = mcp_data.get("rules_not_shown", 0)
            assert hook_omitted == mcp_omitted == total - len(mcp_hits), label
            ledgers = {}
            for session in (hook_session, mcp_session):
                shown = set(sql(f"SELECT memory_id FROM cairn.session_shown "
                                f"WHERE session_id = '{session}' AND source IN ('brief', 'brief_mcp')").splitlines())
                ledger_hits = {i for i in range(total) if ids[i] in shown}
                assert ledger_hits == (hook_hits if session == hook_session else mcp_hits), (label, session)
                ledgers["hook" if session == hook_session else "mcp"] = _score(ledger_hits, total, total - len(ledger_hits))
            cases.append({"rules": total, "handoff": handoff, "session_shown": ledgers,
                          "hook": _score(hook_hits, total, hook_omitted, hook),
                          "mcp": _score(mcp_hits, total, mcp_omitted, mcp_text),
                          "compact": _score(restored_hits, total, total - len(restored_hits), restored)})

    revision = bench.run(["git", "rev-parse", "HEAD"], cwd=bench.ROOT).stdout.strip()
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    overflow = _overflow(repo, hook_env, git_env, exe, config, sql, project, prompt)
    out.write_text(json.dumps({"revision": revision, "planted_rules": len(PLANTED), "cases": cases,
                               "overflow": overflow}, indent=2) + "\n")
    for case in cases:
        print(f"{case['rules']:2} rules, handoff={case['handoff']}: " + ", ".join(
            f"{surface} {case[surface]['planted_delivered']}/{len(PLANTED)} planted, "
            f"{case[surface]['all_delivered']} all, {case[surface]['rules_not_shown']} omitted, "
            f"{case[surface]['brief_bytes']} bytes" for surface in ("hook", "mcp", "compact")))
    if args.min_planted_rules is not None and any(
        case[surface]["planted_delivered"] < args.min_planted_rules
        for case in cases for surface in ("hook", "mcp", "compact")
    ):
        raise SystemExit(f"rule delivery below {args.min_planted_rules} planted rules in at least one case")
    print(f"80 rules with pins and a handoff: {overflow}")
    if args.min_overflow_rules is not None and min(overflow["delivered"].values()) < args.min_overflow_rules:
        raise SystemExit(f"overflow rule delivery below {args.min_overflow_rules} on either surface")
