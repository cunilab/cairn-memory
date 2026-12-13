"""Coding-memory suite for scripts/bench.py --coding.

Loads bench/fixtures/coding-memory.json into the disposable database the main harness already
started, then scores explicit memory_search and automatic hook recall. A plain Postgres FTS
baseline and an in-process grep baseline score the same explicit queries. Results use fixture
keys, not server ids.

Hit@5, MRR@5 and strict recall-all@5 ignore weak queries and unauthorized cases (those have no
gold). A forbid_win id that ranks above gold, or a never id in the delivered list, scores 0.
Weak-query empty rate is the share of weak queries that delivered nothing. Bytes are the text
the agent actually received. Hook p95 is the hook process. FTS p95 includes docker exec psql and
is not a server latency.

A question is hook-eligible unless its gold needs a search-only selector
(`recorded_from`, `recorded_to`, `branch`, `version` or `projects`). The hook
does not send those. A `branch` value is the checkout the hook runs in, so that
field alone does not make the question ineligible. c08 is not hook-eligible.
c09 stays scored: the prompt carries the same content, and a fact stays out of
prompt recall. PreToolUse is not scored yet.

A case marked `"group": "real_use"` is reported on its own (`groups.real_use`) as well as in the
totals. The newer paraphrase and hard negative cases also appear in `groups.semantic`.
`coding_groups` keeps the original `groups.legacy` cases for the decision experiments. A real-use case carries `expect`: the hook result at
baseline (`hit`, `miss` or `empty`), the target once its plan step lands, and why. The result lists
each case with whether its baseline expectation held.
"""
import json
import math
import re
import subprocess
import time
from pathlib import Path

import bench
import bench_distractors

ROOT = bench.ROOT
FIXTURE = bench.FIXTURES / "coding-memory.json"
DISTRACTORS = 15
KEY = re.compile(r"^[a-z0-9-]+$")
IDENT = re.compile(r"^[A-Za-z0-9_-]+$")


def self_check():
    """Fixture words, plus the scorer, before any server work."""
    bench.metric_self_check()
    spec = json.loads(FIXTURE.read_text())
    by_key = {m["key"]: m for m in spec["memories"]}
    assert len(by_key) == len(spec["memories"])
    for memory in spec["memories"]:
        assert KEY.match(memory["key"]), memory["key"]
        assert len(memory["title"]) <= 40, memory["key"]
    rule_times = [memory["updated_at"] for memory in spec["memories"] if memory["kind"] == "rule"]
    assert len(set(rule_times)) == len(rule_times), rule_times
    for question in spec["questions"]:
        for key in question.get("gold", []) + question.get("forbid_win", []) + question.get("never", []) + question.get("sibling", []):
            assert key in by_key, f"{question['id']}: unknown {key}"
        if question["kind"] == "paraphrase":
            for key in question["gold"]:
                shared = bench.words(question["query"]) & bench.words(_text(by_key[key]))
                assert not shared, f"{question['id']} shares words with {key}: {sorted(shared)}"
        if question["kind"] == "unauthorized":
            assert not question.get("gold")
            assert question.get("never")
    ranked = ["new", "old", "other"]
    hit = score_case(ranked, ["new"], ["old"], [])
    assert hit["hit"] == 1.0 and hit["mrr"] == 1.0 and hit["recall_all"] == 1.0, hit
    lost = score_case(["old", "new"], ["new"], ["old"], [])
    assert lost["hit"] == 0.0 and lost["old_wins"], lost
    leaked = score_case(["secret"], ["new"], [], ["secret"])
    assert leaked["hit"] == 0.0 and leaked["leaked"] == ["secret"], leaked
    partial = score_case(["a"], ["a", "b"], [], [])
    assert partial["hit"] == 1.0 and partial["recall_all"] == 0.0, partial
    safety = score_case(["other"], [], [], ["secret"])
    assert safety["safety"] and not safety["leaked"], safety
    tied = [{"id": "mem_z", "text": "queue"}, {"id": "mem_a", "text": "queue"}]
    assert _grep("queue", tied, {"mem_z": "first", "mem_a": "second"}) == ["mem_z", "mem_a"]
    text = "Cairn notes for a.rs:\n- Amber claims rows in batches: ten\n- Birch claims rows one by one: one"
    assert titles_in_order(text, ["Birch claims rows one by one", "Amber claims rows in batches"]) == [
        "Amber claims rows in batches",
        "Birch claims rows one by one",
    ]
    groups = coding_groups(spec)
    merged = [group for group in groups if set(group["members"]) == {"c01", "c10", "c14"}]
    assert len(merged) == 1, merged
    assert merged[0]["surface"] == "read" and merged[0]["polarity"] == "positive"
    assert all(len(group["members"]) == 1 or set(group["members"]) == {"c01", "c10", "c14"} for group in groups)
    read_pos = sorted(
        (group for group in groups if group["surface"] == "read" and group["polarity"] == "positive"),
        key=lambda group: group["id"])
    assert [group["id"] for group in read_pos] == ["c01+c10+c14", "c05", "c06", "c13"], read_pos
    assert [group["split"] for group in read_pos] == ["fit", "holdout", "fit", "holdout"], read_pos
    read_weak = sorted(
        (group for group in groups if group["surface"] == "read" and group["polarity"] == "weak"),
        key=lambda group: group["id"])
    assert [group["members"] for group in read_weak] == [["rw01"], ["rw02"]], read_weak
    assert [group["split"] for group in read_weak] == ["fit", "holdout"]
    # PreToolUse is not scored yet.
    edit = sorted((group for group in groups if group["surface"] == "edit"), key=lambda group: group["id"])
    assert [group["id"] for group in edit] == ["c02", "c12"], edit
    assert [group["split"] for group in edit] == ["fit", "holdout"], edit
    bash = [group for group in groups if group["surface"] == "bash"]
    assert len(bash) == 1 and bash[0]["split"] == "current", bash
    by_id = {question["id"]: question for question in spec["questions"]}
    assert not hook_eligible(by_id["c08"])
    assert hook_eligible(by_id["c05"]) and hook_eligible(by_id["c09"]) and hook_eligible(by_id["c12"])
    owned = {path for memory in spec["memories"] for path in memory.get("files") or []}
    setup = by_id["c14"]["setup_reads"]
    assert by_id["c14"]["gold"] == ["file-quartz"] and hook_eligible(by_id["c14"])
    assert setup[-1] != "src/jobs/quartz_queue.rs" and "src/jobs/quartz_queue.rs" in owned
    assert all(path not in owned for path in setup)
    assert by_id["c14"]["muted_before"] == ["file-quartz"]
    real_use_check(spec, by_key)
    # A shared path merges; a weak query stays alone; one group in a stratum is current.
    toy = coding_groups({
        "questions": [
            {"id": "a", "gold": ["x"], "hook": {"event": "PostToolUse", "tool_name": "Read",
                                                "tool_input": {"file_path": "same.rs"}}},
            {"id": "b", "gold": ["y"], "hook": {"event": "PostToolUse", "tool_name": "Read",
                                                "tool_input": {"file_path": "same.rs"}}},
            {"id": "d", "gold": ["z"], "hook": {"event": "PostToolUseFailure", "tool_name": "Bash",
                                                "tool_input": {"command": "cargo test"}}},
        ],
        "weak_queries": [
            {"id": "w", "hook": {"event": "PostToolUse", "tool_name": "Read",
                                 "tool_input": {"file_path": "same.rs"}}},
        ],
    })
    assert [group["members"] for group in toy if "a" in group["members"]] == [["a", "b"]]
    weak = next(group for group in toy if group["members"] == ["w"])
    assert weak["split"] == "current" and weak["polarity"] == "weak"
    assert next(group for group in toy if group["members"] == ["d"])["split"] == "current"


def real_use_check(spec, by_key):
    """The real-use cases keep their promised shape: prompt sizes, the O1 pair, field-less and short-reason saves."""
    questions = [q for q in spec["questions"] + spec["weak_queries"] if q.get("group") == "real_use"]
    by_id = {q["id"]: q for q in questions}
    assert set(by_id) == {"ro1", "ro2", "rp1", "rb1", "rr1", "ra1", "lw1", "lw2", "lw3"}, sorted(by_id)
    for question in questions:
        expect = question["expect"]
        assert expect["baseline"] in ("hit", "miss", "empty") and expect["after"] in ("hit", "miss", "empty"), question["id"]
        assert expect["step"] in (2, 3) and expect["why"], question["id"]
        prompt = (question.get("hook") or {}).get("prompt", "")
        # Under the 1024-byte prompt cut, so a miss is about coverage and not about truncation.
        assert len(prompt.encode()) <= 1024, question["id"]
    assert by_id["ro2"]["hook"]["prompt"] == by_id["ro1"]["hook"]["prompt"] + "? Answer in one short sentence and do not use any tools."
    assert by_id["ro1"]["gold"] == by_id["ro2"]["gold"] == ["proc-reindex"] and by_key["proc-reindex"]["kind"] == "procedure"
    paste = by_id["rp1"]["hook"]["prompt"].removesuffix(" " + by_id["rp1"]["query"])
    assert 60 <= len(paste.split()) <= 120 and by_id["rp1"]["hook"]["prompt"].endswith(by_id["rp1"]["query"])
    for name in ("lw1", "lw2", "lw3"):
        assert 40 <= len(by_id[name]["hook"]["prompt"].split()) <= 120 and not by_id[name].get("gold"), name
    bare, short, trap = by_key["gotcha-bare"], by_key["rule-short"], by_key["gotcha-trap"]
    assert bare["kind"] == "gotcha" and not bare.get("fields") and len(bare["reason"]) >= 20
    assert short["kind"] == "rule" and len(short["reason"]) < 20 and by_id["rr1"]["score_brief"]
    assert trap["applies_when"] and not any(trap.get(name) for name in ("files", "symbols", "commands"))
    assert not by_id["ra1"]["gold"] and by_id["ra1"]["expect"]["baseline"] == "empty"
    assert all(m["group"] == "real_use" for key, m in by_key.items() if key in {"proc-reindex", "dec-paste", "gotcha-bare", "rule-short", "gotcha-trap"})


def _text(memory):
    return " ".join(str(memory.get(name) or "") for name in ("title", "summary", "reason", "fields"))


def score_case(ranked, gold, forbid_win, never, limit=5):
    """One delivered list. Safety-only cases (no gold) stay out of the hit averages."""
    top = list(ranked)[:limit]
    gold, forbid_win, never = set(gold), set(forbid_win), set(never)
    leaked = [item for item in top if item in never]
    gold_at = [index + 1 for index, item in enumerate(top) if item in gold]
    forbid_at = [index + 1 for index, item in enumerate(top) if item in forbid_win]
    best_gold = gold_at[0] if gold_at else None
    best_forbid = forbid_at[0] if forbid_at else None
    old_wins = best_forbid is not None and (best_gold is None or best_forbid < best_gold)
    ok = not leaked and not old_wins
    if not gold:
        return {"safety": True, "leaked": leaked, "old_wins": old_wins, "hit": None,
                "mrr": None, "recall_all": None, "best_gold": None}
    return {
        "safety": False,
        "leaked": leaked,
        "old_wins": old_wins,
        "hit": 1.0 if ok and best_gold else 0.0,
        "mrr": (1.0 / best_gold) if ok and best_gold else 0.0,
        "recall_all": 1.0 if ok and gold and all(item in top for item in gold) else 0.0,
        "best_gold": best_gold,
    }


def titles_in_order(text, titles):
    found = []
    for title in titles:
        at = text.find(title)
        if at >= 0:
            found.append((at, title))
    found.sort()
    return [title for _, title in found]


def percentile(values, fraction):
    if not values:
        return None
    ordered = sorted(values)
    return round(ordered[math.ceil(fraction * len(ordered)) - 1], 1)


def aggregate(rows):
    scored = [row for row in rows if row.get("hit") is not None]
    weak = [row for row in rows if row.get("weak")]
    empty = sum(1 for row in weak if row["hits"] == 0)
    n = len(scored)

    def avg(name):
        return round(sum(row[name] for row in scored) / n, 4) if n else None

    by_kind = {}
    for row in scored:
        by_kind.setdefault(row["kind"], []).append(row)
    return {
        "questions": n,
        "hit_at_5": avg("hit"),
        "mrr_at_5": avg("mrr"),
        "recall_all_at_5": avg("recall_all"),
        "weak_queries": len(weak),
        "weak_empty": empty,
        "weak_empty_rate": round(empty / len(weak), 4) if weak else None,
        "weak_false_pushes": len(weak) - empty,
        "bytes_delivered": sum(row["bytes"] for row in rows),
        "p95_ms": percentile([row["ms"] for row in rows if row.get("ms") is not None], 0.95),
        "unauthorized_shown": sum(1 for row in rows if row.get("leaked")),
        "old_wins": sum(1 for row in rows if row.get("old_wins")),
        "by_kind": {kind: {"n": len(items), "hit_at_5": round(sum(item["hit"] for item in items) / len(items), 4)}
                    for kind, items in sorted(by_kind.items())},
    }


def _sql_ident(value, label):
    if not IDENT.match(value or ""):
        raise RuntimeError(f"unexpected {label}")
    return value


def hook_eligible(question):
    """False when the question sets a search selector the hook does not send.

    `recorded_from`, `recorded_to`, `version` and `projects` are search-only.
    `branch` is the checkout, so the hook runs there and the question stays eligible.
    """
    return not any(question.get(name) for name in ("recorded_from", "recorded_to", "version", "projects"))


def hook_surface(question):
    """Read, prompt, edit, or bash. None when the hook names none of those.

    PreToolUse is not scored yet.
    """
    hook = question.get("hook") or {}
    tool = hook.get("tool_name")
    event = hook.get("event")
    if tool == "Read" or event == "Read":
        return "read"
    if tool == "Edit" or event == "Edit":
        return "edit"
    if event == "PostToolUseFailure":
        return "bash"
    if event == "UserPromptSubmit":
        return "prompt"
    return None


def hook_anchor(question):
    """File path shared by a read or an edit, or the command a failure runs. None otherwise."""
    hook = question.get("hook") or {}
    tool = hook.get("tool_name")
    event = hook.get("event")
    tool_input = hook.get("tool_input") or {}
    if tool in ("Read", "Edit") or event in ("Read", "Edit"):
        path = tool_input.get("file_path")
        if path:
            return ("file", path)
    if event == "PostToolUseFailure":
        command = tool_input.get("command")
        if command:
            return ("command", command)
    return None


def coding_groups(spec):
    """One group per question, merged when hooks share a file path or a command.

    Weak queries stay their own groups. The primary stratum is the hook surface plus
    positive (non-empty gold) or weak. Within a stratum, sorted group ids alternate
    fit, holdout, fit... A stratum with fewer than two groups is current.
    """
    questions = [question for question in spec["questions"] if question.get("group", "legacy") == "legacy"]
    parent = {question["id"]: question["id"] for question in questions}

    def find(item):
        while parent[item] != item:
            parent[item] = parent[parent[item]]
            item = parent[item]
        return item

    def union(left, right):
        left, right = find(left), find(right)
        if left == right:
            return
        if left < right:
            parent[right] = left
        else:
            parent[left] = right

    anchors = {}
    for question in questions:
        anchor = hook_anchor(question)
        if anchor is None:
            continue
        previous = anchors.get(anchor)
        if previous is None:
            anchors[anchor] = question["id"]
        else:
            union(question["id"], previous)

    buckets = {}
    for question in questions:
        buckets.setdefault(find(question["id"]), []).append(question)

    groups = []

    def add_group(members):
        members = sorted(members, key=lambda question: question["id"])
        surfaces = {hook_surface(question) for question in members}
        polarities = {"positive" if question.get("gold") else "weak" for question in members}
        if len(surfaces) != 1 or None in surfaces:
            raise RuntimeError(f"mixed hook surfaces in {[question['id'] for question in members]}: {surfaces}")
        if len(polarities) != 1:
            raise RuntimeError(f"mixed gold in {[question['id'] for question in members]}: {polarities}")
        groups.append({
            "id": "+".join(question["id"] for question in members),
            "members": [question["id"] for question in members],
            "surface": surfaces.pop(),
            "polarity": polarities.pop(),
        })

    for members in buckets.values():
        add_group(members)
    for question in spec.get("weak_queries") or []:
        if question.get("group", "legacy") == "legacy":
            add_group([question])

    strata = {}
    for group in groups:
        strata.setdefault((group["surface"], group["polarity"]), []).append(group)
    for items in strata.values():
        items.sort(key=lambda group: group["id"])
        if len(items) < 2:
            for group in items:
                group["split"] = "current"
        else:
            for index, group in enumerate(items):
                group["split"] = "fit" if index % 2 == 0 else "holdout"
    groups.sort(key=lambda group: (group["surface"], group["polarity"], group["id"]))
    return groups


def load_suite(http, session, device, repo, git_env, sql, embedded):
    """Load the coding fixture into the disposable database. Same load the suite scores."""
    spec = json.loads(FIXTURE.read_text())
    by_key = {memory["key"]: memory for memory in spec["memories"]}
    titles = {memory["key"]: memory["title"] for memory in spec["memories"]}
    harbor = json.loads((repo / ".cairn" / "project.json").read_text())["project_id"]
    harbor = _sql_ident(harbor, "project id")
    person = sql("SELECT person_id FROM cairn.accounts WHERE email = 'bench-owner@example.test'")
    person = _sql_ident(person, "person id")

    wharf = http.call("/projects/init", {"repository": "example.test/bench/wharf", "name": "Wharf"}, device)["project_id"]
    http.call("/auth/register", {"email": "bench-outsider@example.test", "password": bench.PASSWORD}, session)
    outsider = http.call("/auth/login", {"email": "bench-outsider@example.test", "password": bench.PASSWORD})["token"]
    outsider_device = http.call("/devices/register", {"name": "bench-outsider"}, outsider)["token"]
    quarry = http.call("/projects/init", {"repository": "example.test/bench/quarry", "name": "Quarry"}, outsider_device)["project_id"]
    places = {"harbor": (device, harbor), "wharf": (device, wharf), "outsider": (outsider_device, quarry)}

    for memory in spec["memories"]:
        for name in memory.get("files") or []:
            path = repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            if not path.exists():
                path.write_text("\n")
    (repo / "src").mkdir(parents=True, exist_ok=True)
    (repo / "src" / "unrelated.rs").write_text("fn unused() {}\n")
    (repo / "src/jobs/quartz_queue.rs").write_text("fn quartz_claim() {}\n")
    for name in ("feature/amber", "feature/birch"):
        if subprocess.run(["git", "show-ref", "--verify", "--quiet", f"refs/heads/{name}"], cwd=repo, env=git_env).returncode != 0:
            bench.run(["git", "branch", name], cwd=repo, env=git_env)

    ids = {}
    replies = {}
    for memory in spec["memories"]:
        if memory.get("supersedes"):
            continue
        ids[memory["key"]] = _save(http, memory, places, ids, replies)
    for memory in spec["memories"]:
        if memory.get("supersedes"):
            ids[memory["key"]] = _save(http, memory, places, ids, replies)
    assert len(set(ids.values())) == len(spec["memories"]), "a coding memory was merged into another"
    distractors = bench_distractors.make(DISTRACTORS)
    for memory in distractors:
        body = {k: v for k, v in memory.items() if k != "key"}
        body.update(scope="project", context={"project_id": harbor, "repository": "example.test/bench/harbor"})
        ids[memory["key"]] = http.call("/remember", body, device)["id"]

    for memory in spec["memories"]:
        for field, column in (("recorded_at", "created_at"), ("updated_at", "updated_at")):
            when = memory.get(field)
            if not when:
                continue
            memory_id = _sql_ident(ids[memory["key"]], "memory id")
            updated = sql(f"UPDATE cairn.memories SET {column} = '{when}' WHERE memory_id = '{memory_id}'")
            if updated != "UPDATE 1":
                raise RuntimeError(f"could not set {field} on {memory['key']}: {updated}")
    _settle(sql, embedded, len(ids))
    statuses = {}
    ranks = {}
    for memory in spec["memories"]:
        memory_id = _sql_ident(ids[memory["key"]], "memory id")
        statuses[memory["key"]] = sql(f"SELECT status FROM cairn.memories WHERE memory_id = '{memory_id}'")
        ranks[memory["key"]] = sql(f"SELECT rank FROM cairn.memories WHERE memory_id = '{memory_id}'")
    expected = {key: ("superseded" if key == "old-lock" else "active") for key in by_key}
    wrong = {key: statuses[key] for key in expected if statuses[key] != expected[key]}
    if wrong:
        raise RuntimeError(f"coding memories changed status: {wrong}")
    # A note that names a missing path turns stale on its own and is never pushed.
    stale = {key: cause for key in by_key if (cause := sql(f"SELECT stale_cause FROM cairn.memories WHERE memory_id = '{_sql_ident(ids[key], 'memory id')}'"))}
    if stale:
        raise RuntimeError(f"coding memories went stale (a path they name does not exist): {stale}")
    return {
        "spec": spec,
        "ids": ids,
        "titles": titles,
        "by_key": by_key,
        "harbor": harbor,
        "person": person,
        "statuses": statuses,
        "ranks": ranks,
        "save_replies": replies,
        "distractors": len(distractors),
    }


def run(http, session, device, repo, env, git_env, exe, config, sql, embedded, semantic, label, out):
    self_check()
    loaded = load_suite(http, session, device, repo, git_env, sql, embedded)
    spec, ids, titles = loaded["spec"], loaded["ids"], loaded["titles"]
    person, harbor = loaded["person"], loaded["harbor"]
    statuses = loaded["statuses"]
    key_of = {value: key for key, value in ids.items()}
    visible = _visible_rows(sql, person, harbor)
    mcp = bench.Mcp(exe, repo, env)
    mcp.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "bench", "version": "0"}})
    try:
        explicit = [_explicit(mcp, repo, git_env, question, ids, key_of, False) for question in spec["questions"]]
        explicit += [_explicit(mcp, repo, git_env, question, ids, key_of, True) for question in spec["weak_queries"]]
        hooks = [_hook_case(exe, config, repo, env, git_env, question, ids, titles, sql, person, False) for question in spec["questions"]]
        hooks += [_hook_case(exe, config, repo, env, git_env, question, ids, titles, sql, person, True) for question in spec["weak_queries"]]
        fts = [_fts_case(sql, person, harbor, question, ids, key_of, visible, False) for question in spec["questions"]]
        fts += [_fts_case(sql, person, harbor, question, ids, key_of, visible, True) for question in spec["weak_queries"]]
        grep_rows = [_grep_case(question, visible, ids, key_of, False) for question in spec["questions"]]
        grep_rows += [_grep_case(question, visible, ids, key_of, True) for question in spec["weak_queries"]]
    finally:
        mcp.close()
        subprocess.run(["git", "checkout", "-q", "main"], cwd=repo, env=git_env)

    revision = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True, capture_output=True, check=True).stdout.strip()
    result = {
        "label": label,
        "suite": "coding-memory",
        "revision": revision,
        "definitions": {
            "hit_at_5": "gold in the delivered top 5, and no never-id, and no forbid_win id above gold",
            "mrr_at_5": "1/rank of the first gold inside that acceptable top 5, else 0",
            "recall_all_at_5": "every gold id is in that acceptable top 5",
            "weak_empty_rate": "share of weak queries that delivered no card",
            "bytes_delivered": "explicit and hook: text the agent received; FTS and grep: title and summary bytes of the top 5",
            "hook_brief_bytes": "first-prompt bytes across all coding questions, including the session instruction",
            "p95_ms": "explicit: MCP call; hook: cairn hook process; FTS: docker exec psql, not server latency; grep: in-process",
            "unauthorized_shown": "delivered lists that contained a never-id",
            "old_wins": "delivered lists where a forbid_win id ranked above gold",
            "sibling_outranks": "the other branch's memory ranked above the checkout branch; not part of hit@5",
            "hook_recall_eligible": "hook_recall on hook-eligible questions only; reported, not a CI gate",
        },
        "corpus": {"coding_memories": len(spec["memories"]), "distractors": loaded["distractors"],
                   "questions": len(spec["questions"]), "weak_queries": len(spec["weak_queries"])},
        "semantic_channel": {"server_health": semantic, "embedding_model": "pinned all-MiniLM-L6-v2" if embedded else None},
        "hook_brief_bytes": sum(row["brief_bytes"] for row in hooks),
        **_summaries(explicit, hooks, fts, grep_rows),
        "groups": {
            group: _summaries(*[[row for row in rows if row["group"] == group] for rows in (explicit, hooks, fts, grep_rows)])
            for group in ("legacy", "real_use", "semantic")
        },
        "real_use_cases": _real_use_cases(spec, explicit, hooks),
        "save_replies": loaded["save_replies"],
        "memory_rank": loaded["ranks"],
        "explicit_questions": explicit,
        "hook_questions": hooks,
        "fts_questions": fts,
        "grep_questions": grep_rows,
        "memory_status": statuses,
    }
    path = Path(out)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    _print(result)
    print(f"\nwrote {path}")


def _summaries(explicit, hooks, fts, grep_rows):
    return {
        "explicit_search": aggregate(explicit),
        "hook_recall": aggregate(hooks),
        "hook_recall_eligible": aggregate([row for row in hooks if row.get("hook_eligible")]),
        "baseline_fts": aggregate(fts),
        "baseline_grep": aggregate(grep_rows),
    }


def met(expect, row):
    """Did a hook row do what the fixture expected at this stage?"""
    if expect == "empty":
        return row["hits"] == 0
    return row["hit"] == (1.0 if expect == "hit" else 0.0)


def _real_use_cases(spec, explicit, hooks):
    """Each real-use case: what was expected at baseline and after, and what this run delivered."""
    explicit_by = {row["id"]: row for row in explicit}
    hook_by = {row["id"]: row for row in hooks}
    cases = []
    for question in spec["questions"] + spec["weak_queries"]:
        if question.get("group") != "real_use":
            continue
        hook, found = hook_by[question["id"]], explicit_by[question["id"]]
        expect = question["expect"]
        cases.append({
            "id": question["id"],
            "kind": question.get("kind", "weak"),
            "expect_baseline": expect["baseline"],
            "expect_after": expect["after"],
            "step": expect["step"],
            "why": expect["why"],
            "hook_hit": hook["hit"],
            "hook_top5": hook["top5"],
            "hook_met_baseline": met(expect["baseline"], hook),
            "explicit_hit": found["hit"],
            "explicit_top5": found["top5"],
        })
    return cases


def _save(http, memory, places, ids, replies=None):
    token, project = places[memory["place"]]
    context = {"project_id": project, "repository": "example.test/bench/" + ("quarry" if memory["place"] == "outsider" else memory["place"])}
    if memory.get("branch"):
        context["branch"] = memory["branch"]
    for name, key in (("files", "files"), ("symbols", "symbols"), ("commands", "commands")):
        if memory.get(key):
            context[name] = memory[key]
    body = {"kind": memory["kind"], "title": memory["title"], "summary": memory["summary"],
            "reason": memory["reason"], "scope": "project", "context": context}
    if memory.get("fields"):
        body["fields"] = memory["fields"]
    if memory.get("applies_when"):
        body["applies_when"] = memory["applies_when"]
    if memory.get("supersedes"):
        body["supersedes"] = ids[memory["supersedes"]]
    reply = http.call("/remember", body, token)
    if reply.get("deduplicated"):
        raise RuntimeError(f"{memory['key']} was merged on save")
    if replies is not None and memory.get("group") == "real_use":
        replies[memory["key"]] = {name: value for name, value in reply.items() if name != "id"}
    return reply["id"]


def _settle(sql, embedded, count):
    missing = "(SELECT count(*) FROM cairn.memories WHERE embedding IS NULL)" if embedded else "0"
    busy = "(SELECT count(*) FROM cairn.jobs WHERE kind IN ('embed','consolidate','link') AND status IN ('pending','running'))"
    for _ in range(240 + 4 * count):
        if int(sql(f"SELECT {missing} + {busy}") or 0) == 0:
            return
        time.sleep(0.5)
    raise RuntimeError("coding embeddings and consolidation did not settle")


def _visible_rows(sql, person, harbor):
    raw = sql(
        "SELECT coalesce(json_agg(json_build_object("
        "'id', m.memory_id, 'title', m.title, 'summary', m.summary, 'reason', m.reason, "
        "'fields', m.fields, 'detail', m.detail)), '[]'::json) "
        "FROM cairn.memories m "
        f"WHERE m.status IN ('active','superseded') "
        f"AND (m.owner_id = '{person}' OR m.scope = 'global' "
        f"OR (m.scope = 'project' AND m.project_id IN (SELECT project_id FROM cairn.project_members WHERE person_id = '{person}'))) "
        f"AND (m.scope <> 'project' OR m.project_id = '{harbor}')"
    )
    rows = json.loads(raw or "[]")
    for row in rows:
        row["text"] = " ".join(str(row.get(name) or "") for name in ("title", "summary", "reason", "fields", "detail"))
    return rows


def _checkout(repo, git_env, branch):
    subprocess.run(["git", "checkout", "-q", branch or "main"], cwd=repo, env=git_env, check=True)


def _explicit(mcp, repo, git_env, question, ids, key_of, weak):
    _checkout(repo, git_env, question.get("branch"))
    started = time.perf_counter()
    selectors = {
        key: question[key]
        for key in ("recorded_from", "recorded_to", "branch", "version")
        if question.get(key)
    }
    shaped, _wire, text_bytes = mcp.tool("memory_search", query=question["query"], limit=5, **selectors)
    elapsed = (time.perf_counter() - started) * 1000
    ranked = [key_of.get(memory_id, "?") for memory_id in bench.result_ids(shaped)]
    return _row(question, ranked, text_bytes, elapsed, weak)


def _run_hook(exe, config, repo, env, session, hook):
    payload = {"hook_event_name": hook["event"], "session_id": session, "cwd": str(repo)}
    payload.update({key: value for key, value in hook.items() if key != "event"})
    started = time.perf_counter()
    done = subprocess.run([exe, "hook", hook["event"], "--agent", "claude", "--config", str(config)],
                          input=json.dumps(payload), text=True, capture_output=True, env=env, cwd=repo, timeout=30)
    elapsed = (time.perf_counter() - started) * 1000
    if done.returncode != 0:
        raise RuntimeError(f"hook {session} {hook['event']} failed: {done.stderr}")
    injected = ""
    if done.stdout.strip():
        try:
            injected = json.loads(done.stdout)["hookSpecificOutput"]["additionalContext"]
        except (ValueError, KeyError, TypeError):
            injected = ""
    return injected, elapsed


def _reset_push_ledger(sql, person):
    """One person's push counts must not carry from one hook question to the next."""
    deleted = sql(
        f"DELETE FROM cairn.push_usage WHERE person_id = '{_sql_ident(person, 'person id')}'"
    )
    if not str(deleted).startswith("DELETE "):
        raise RuntimeError(f"could not reset the push ledger: {deleted}")


def _hook_case(exe, config, repo, env, git_env, question, ids, titles, sql, person, weak):
    _reset_push_ledger(sql, person)
    hook = question.get("hook") or {"event": "UserPromptSubmit", "prompt": question["query"]}
    _checkout(repo, git_env, question.get("branch"))
    # Sibling reads share this question's ledger. Each one is its own session.
    for index, path in enumerate(question.get("setup_reads") or []):
        session = f"coding-{question['id']}-setup-{index}"
        _run_hook(exe, config, repo, env, session, {"event": "UserPromptSubmit", "prompt": "hello"})
        _run_hook(exe, config, repo, env, session, {
            "event": "PostToolUse", "tool_name": "Read", "tool_input": {"file_path": path},
        })
    # The setup reads must really have muted the target, or the final read tests nothing.
    for key in question.get("muted_before") or []:
        muted = sql(f"SELECT muted FROM cairn.push_usage WHERE person_id = '{_sql_ident(person, 'person id')}' "
                    f"AND memory_id = '{_sql_ident(ids[key], 'memory id')}'")
        if muted != "t":
            raise RuntimeError(f"{question['id']}: {key} is not muted after the setup reads (push_usage muted={muted!r}); "
                               "the final read would not test the own-file exception")
    session = f"coding-{question['id']}"
    # The first prompt takes the brief. Score only the next event, so the brief is not a hit,
    # unless the question is about the brief itself (`score_brief`).
    brief, brief_ms = _run_hook(exe, config, repo, env, session, {"event": "UserPromptSubmit", "prompt": "hello"})
    if question.get("score_brief"):
        injected, elapsed = brief, brief_ms
    else:
        injected, elapsed = _run_hook(exe, config, repo, env, session, hook)
    order = titles_in_order(injected, list(titles.values()))
    title_of = {title: key for key, title in titles.items()}
    ranked = [title_of[title] for title in order if title in title_of]
    row = _row(question, ranked, bench.blen(injected), elapsed, weak)
    row["injected_titles"] = order
    row["brief_bytes"] = bench.blen(brief)
    row["hook_eligible"] = hook_eligible(question)
    return row


def _baseline_case(question, ranked_ids, ids, key_of, visible, weak, elapsed):
    ranked = [key_of.get(memory_id, "?") for memory_id in ranked_ids]
    text = _delivered_text(ranked, visible, ids)
    return _row(question, ranked, bench.blen(text), elapsed, weak)


def _fts_case(sql, person, harbor, question, ids, key_of, visible, weak):
    started = time.perf_counter()
    found = _fts(sql, person, harbor, question["query"])
    return _baseline_case(question, found, ids, key_of, visible, weak, (time.perf_counter() - started) * 1000)


def _grep_case(question, visible, ids, key_of, weak):
    started = time.perf_counter()
    found = _grep(question["query"], visible, key_of)
    return _baseline_case(question, found, ids, key_of, visible, weak, (time.perf_counter() - started) * 1000)


def _delivered_text(ranked, visible, ids):
    by_id = {row["id"]: row for row in visible}
    lines = []
    for key in ranked:
        row = by_id.get(ids.get(key, ""))
        if row:
            lines.append(f"{row['title']}: {row['summary']}")
    return "\n".join(lines)


def _row(question, ranked, nbytes, elapsed, weak):
    judged = score_case(ranked, question.get("gold", []), question.get("forbid_win", []), question.get("never", []))
    sibling = question.get("sibling") or []
    gold_rank = judged["best_gold"]
    sibling_rank = next((index + 1 for index, key in enumerate(ranked[:5]) if key in sibling), None)
    row = {
        "id": question["id"],
        "group": question.get("group", "legacy"),
        "kind": question.get("kind", "weak"),
        "weak": weak,
        "gold": question.get("gold", []),
        "top5": ranked[:5],
        "bytes": nbytes,
        "ms": round(elapsed, 1) if elapsed is not None else None,
        "hits": len(ranked),
        "hit": judged["hit"],
        "mrr": judged["mrr"],
        "recall_all": judged["recall_all"],
        "leaked": judged["leaked"],
        "old_wins": judged["old_wins"],
    }
    if sibling:
        row["sibling_outranks"] = sibling_rank is not None and (gold_rank is None or sibling_rank < gold_rank)
    return row


def _fts(sql, person, harbor, query):
    if "$q$" in query:
        raise RuntimeError("query cannot contain the dollar quote")
    raw = sql(
        "SELECT coalesce(json_agg(memory_id ORDER BY ord), '[]'::json) FROM ("
        "SELECT m.memory_id, row_number() OVER (ORDER BY ts_rank_cd((m.search_tsv || to_tsvector('english', m.detail)), "
        f"websearch_to_tsquery('english', $q${query}$q$), 32) DESC, m.created_at DESC, m.memory_id) AS ord "
        "FROM cairn.memories m "
        f"WHERE m.status IN ('active','superseded') "
        f"AND (m.owner_id = '{person}' OR m.scope = 'global' "
        f"OR (m.scope = 'project' AND m.project_id IN (SELECT project_id FROM cairn.project_members WHERE person_id = '{person}'))) "
        f"AND (m.scope <> 'project' OR m.project_id = '{harbor}') "
        f"AND (m.search_tsv || to_tsvector('english', m.detail)) @@ websearch_to_tsquery('english', $q${query}$q$) "
        "ORDER BY ord LIMIT 5) s"
    )
    return json.loads(raw or "[]")


def _grep(query, rows, key_of):
    terms = set(re.findall(r"[a-z0-9_./:-]{3,}", query.lower()))
    terms.update(re.findall(r"[a-z0-9_]{3,}", query.lower()))
    ranked = []
    for row in rows:
        hay = row["text"].lower()
        hits = sum(1 for term in terms if term in hay)
        if hits:
            memory_id = row["id"]
            ranked.append((-hits, key_of[memory_id], memory_id))
    ranked.sort()
    return [memory_id for _hits, _key, memory_id in ranked[:5]]


def _print(result):
    print(f"coding-memory {result['label']}  revision {result['revision'][:12]}  semantic {result['semantic_channel']['server_health']}")
    scopes = [("all cases", result)] + [(f"group {name}", part) for name, part in result["groups"].items()]
    for title, scope in scopes:
        print(f"\n{title}")
        print(f"{'path':<22} {'hit@5':>8} {'MRR@5':>8} {'all@5':>8} {'weak empty':>12} {'bytes':>8} {'p95 ms':>8} {'leaks':>6} {'old wins':>9}")
        for name in ("explicit_search", "hook_recall", "hook_recall_eligible", "baseline_fts", "baseline_grep"):
            row = scope[name]
            print(f"{name:<22} {row['hit_at_5']!s:>8} {row['mrr_at_5']!s:>8} {row['recall_all_at_5']!s:>8} "
                  f"{row['weak_empty']}/{row['weak_queries']!s:<8} {row['bytes_delivered']!s:>8} {row['p95_ms']!s:>8} "
                  f"{row['unauthorized_shown']!s:>6} {row['old_wins']!s:>9}")
    print("\nreal_use cases (hook recall; expected at baseline -> target after step N)")
    for case in result["real_use_cases"]:
        state = "ok" if case["hook_met_baseline"] else "UNEXPECTED"
        print(f"{case['id']:<4} {case['kind']:<32} expect {case['expect_baseline']:>5} -> {case['expect_after']:<5} (step {case['step']}) "
              f"hook hit {case['hook_hit']!s:<4} top5 {case['hook_top5']!s:<22} explicit hit {case['explicit_hit']!s:<4} {state}")
    pushed = result["groups"]["real_use"]["hook_recall"]["weak_false_pushes"]
    print(f"false pushes on the long off-topic prompts (hook): {pushed}")


if __name__ == "__main__":
    self_check()
    print("coding fixture ok")
