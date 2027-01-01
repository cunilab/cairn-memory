#!/usr/bin/env python3
"""Cairn token and recall benchmark harness.

Starts a disposable pgvector Postgres in Docker and a real cairn-server on it, loads the
synthetic corpus in bench/fixtures, then measures the agent-facing surface through the real
`cairn mcp` and `cairn hook` binary. Prints a short table and writes JSON.

    python3 scripts/bench.py --out bench/result.json [--label NAME] [--lexical-only]
        [--questions questions-v2.json --distractors 2000]
        [--coding --out bench/fixtures/before-0.1.12-search.json]

Question sets (bench/fixtures): `questions.json` (v1, frozen history), `questions-v2.json` (the main
set from step 5c on: stemmed self-check, single-gold paraphrases, partial-overlap weak queries) and
`questions-holdout.json` (never used to tune; reported with every run). `--distractors N` adds N
generated, unrelated memories (scripts/bench_distractors.py) so the relevance gate and precision
are measured on a store that is not tiny.

Token figures are estimates: bytes / 4. There is no tokenizer and no LLM. The run is
deterministic: fixed corpus, fixed query order, no clocks or random ids in the output.
"""
import argparse
import json
import math
import os
import random
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import bench_distractors  # noqa: E402

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "bench" / "fixtures"
IMAGE = "pgvector/pgvector:pg17"
PASSWORD = "correct horse battery staple"
DEFAULT_MODEL_DIR = Path.home() / ".cache" / "cairn-bench" / "minilm"
# Ten distinct files for the scripted Edit events. A mix of topics the corpus covers and not.
EDIT_FILES = [
    "src/jobs/queue.rs", "src/billing/money.rs", "src/api/handlers/refund.rs",
    "src/orders/list.rs", "src/telemetry.rs", "templates/invoice.typ",
    "migrations/0042_add_tax_column.sql", "console/src/App.tsx",
    "src/payments/webhooks.rs", "docs/README.md",
]
STOPWORDS = set(
    "a an and are as at be by do does for from how in is it of on or the to we what when which "
    "who why with this that there their they them our can may must not no only any all".split()
)


def est_tokens(nbytes):
    return round(nbytes / 4)


def blen(text):
    return len(text.encode("utf-8"))


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def words(text):
    return {w for w in re.findall(r"[a-z0-9]+", text.lower()) if len(w) > 2 and w not in STOPWORDS}


def searchable(memory):
    """Every text the memory carries, `fields` included, except its fixture key."""
    parts = []
    for k, v in memory.items():
        if k == "key":
            continue
        parts.append(searchable(v) if isinstance(v, dict) else " ".join(map(str, v)) if isinstance(v, list) else str(v))
    return " ".join(parts)


def wait_for_session_end(sql, session_id, limit=90):
    """A session's close leaves through the drainer its hooks start, after they have returned. Waits
    until the server has it, never by draining here, and returns the seconds it took."""
    ended = f"select count(*) from cairn.sessions where session_id = '{session_id}' and ended_at is not null"
    started = time.monotonic()
    while int(sql(ended) or 0) == 0:
        if time.monotonic() - started > limit:
            raise RuntimeError(f"the end of {session_id} did not reach the server within {limit} s")
        time.sleep(0.25)
    return time.monotonic() - started


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def run(cmd, **kwargs):
    return subprocess.run(cmd, check=True, text=True, capture_output=True, **kwargs)


class Http:
    def __init__(self, base):
        self.base = base

    def call(self, path, payload=None, token=None, headers=None):
        data = None if payload is None else json.dumps(payload).encode()
        headers = dict(headers or {})
        if data is not None:
            headers["Content-Type"] = "application/json"
        if token:
            headers["Authorization"] = "Bearer " + token
        request = urllib.request.Request(self.base + path, data=data, headers=headers,
                                         method="POST" if data is not None else "GET")
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        try:
            with opener.open(request, timeout=30) as response:
                body = response.read()
                return json.loads(body) if body else None
        except urllib.error.HTTPError as err:
            raise RuntimeError(f"{path}: HTTP {err.code}: {err.read().decode(errors='replace')}") from None


class Mcp:
    """Newline-delimited JSON-RPC to a `cairn mcp` child, as an agent host would drive it."""

    def __init__(self, exe, cwd, env):
        self.proc = subprocess.Popen([exe, "mcp"], cwd=cwd, env=env, text=True, bufsize=1,
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL)
        self.next_id = 0

    def rpc(self, method, params=None):
        self.next_id += 1
        message = {"jsonrpc": "2.0", "id": self.next_id, "method": method}
        if params is not None:
            message["params"] = params
        self.proc.stdin.write(json.dumps(message) + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        if not line:
            raise RuntimeError("cairn mcp closed its output")
        reply = json.loads(line)
        if "error" in reply:
            raise RuntimeError(f"{method}: {reply['error']}")
        return reply["result"]

    def tool(self, name, **arguments):
        """Returns (parsed result, wire bytes of the MCP result, bytes of the text channel)."""
        result = self.rpc("tools/call", {"name": name, "arguments": arguments})
        if result.get("isError"):
            raise RuntimeError(f"{name}: {result['content'][0]['text']}")
        text = result["content"][0]["text"]
        return json.loads(text), blen(compact(result)), blen(text)

    def close(self):
        self.proc.stdin.close()
        self.proc.wait(timeout=10)


def stats(values):
    if not values:
        return {"calls": 0, "mean_bytes": 0, "min_bytes": 0, "max_bytes": 0, "mean_tokens_est": 0}
    mean = round(sum(values) / len(values))
    return {"calls": len(values), "mean_bytes": mean, "min_bytes": min(values),
            "max_bytes": max(values), "mean_tokens_est": est_tokens(mean)}


def sample_aliases():
    """The 200-note alias lists in bench/aliases-0.1.9.md, in distractor order."""
    text = (ROOT / "bench" / "aliases-0.1.9.md").read_text()
    start = text.index("<!-- sample-aliases -->\n") + len("<!-- sample-aliases -->\n")
    end = text.index("\n<!-- /sample-aliases -->", start)
    return json.loads(text[start:end])


def derived_aliases(memory):
    """Title, plus a gotcha symptom, the same text the migration backfill copies."""
    aliases = []
    title = (memory.get("title") or "").strip()
    if title:
        aliases.append(title[:120])
    symptom = str(((memory.get("fields") or {}).get("symptom") or "")).strip()
    if memory.get("kind") == "gotcha" and symptom:
        clipped = symptom[:120]
        if clipped not in aliases:
            aliases.append(clipped)
    return aliases


def result_ids(structured):
    rows = (structured or {}).get("results") or []
    return [row["id"] for row in rows if isinstance(row, dict) and "id" in row]


def check_recall_latency(http, device, context, repo, env, exe, config, out, semantic, size, settle):
    command = "cargo test phase_c_recall"
    error = "Error: amber scheduler queue overflow"
    prompt = "Can we proceed with sol?"
    rule = http.call("/remember", {
        "scope": "personal", "kind": "rule", "title": "Sol means Codex on high effort",
        "summary": "Launch the worker on high effort when asked to work with Sol.",
        "reason": "The coordinator names the worker using this shorthand.",
    }, device)["id"]
    gotcha = http.call("/remember", {
        "scope": "project", "kind": "gotcha", "title": "Amber scheduler queue overflow",
        "summary": error, "fields": {
            "symptom": "The retry fails with a scheduler queue overflow.",
            "cause": "A previous fixture left pending scheduler jobs.",
            "fix": "Drain the amber scheduler queue before retrying.",
        },
        "reason": "A pending scheduler fixture can fill the amber queue during a retry.",
        "context": dict(context, commands=[command], files=["src/jobs/queue.rs"]),
    }, device)["id"]
    settle()

    path = "src/jobs/queue.rs"
    tool = {"tool_name": "Bash", "tool_input": {"command": command}}
    routes = {
        "brief": ("session/brief", {"context": context, "extended_brief": True}, "brief"),
        "topic": ("session/topic", {"context": context, "path": path}, "notes"),
        "warning": ("session/command-recall", {"project_id": context["project_id"], "command": command}, "text"),
        "failure": ("session/command-recall", {"project_id": context["project_id"], "command": command, "error_tail": error}, "text"),
        "prompt": ("session/prompt-recall", {"context": context, "prompt": prompt}, "text"),
    }
    hooks = {
        "brief": ("UserPromptSubmit", {"prompt": "hello"}),
        "topic": ("PostToolUse", {"tool_name": "Read", "tool_input": {"file_path": path}}),
        "warning": ("PreToolUse", tool),
        "failure": ("PostToolUseFailure", dict(tool, error=f"Exit code 1\n{error}")),
        "prompt": ("UserPromptSubmit", {"prompt": prompt}),
    }

    report = {"semantic": semantic, "seeded_memories": size + 2}
    failed = []
    for group, cases, limit in [("http", routes, 100), ("hook", hooks, 500)]:
        report[group] = {}
        for name, case in cases.items():
            timings = []
            for sample in range(23):
                session_id = f"latency-{group}-{name}-{sample}"
                body = dict(case[1], session_id=session_id)
                start = time.perf_counter()
                if group == "http":
                    response = http.call("/" + case[0], body, device)
                    hit = response.get(case[2]) or response.get("card")
                else:
                    done = run([exe, "hook", case[0], "--agent", "claude", "--config", str(config)],
                               input=json.dumps(dict(body, cwd=str(repo))), cwd=repo, env=env, timeout=5)
                    hit = json.loads(done.stdout or "{}").get("hookSpecificOutput", {}).get("additionalContext")
                elapsed = (time.perf_counter() - start) * 1000
                assert hit, f"{group} {name} did not deliver recall for {session_id}"
                if name == "brief":
                    assert "Cairn memory data" in hit, f"brief was not delivered for {session_id}"
                if group == "http" and name == "prompt":
                    assert f"(id {rule})" in hit, f"Sol rule was not delivered for {session_id}"
                # The hook's first prompt carries the brief, which lists the Sol rule by its title. The
                # prompt card adds the lesson, once.
                if group == "hook" and name == "prompt":
                    assert "Cairn memory data" in hit, f"hook prompt did not deliver the brief for {session_id}"
                    delivered = hit.count("Launch the worker on high effort when asked to work with Sol.")
                    assert delivered == 1, (
                        f"Sol lesson appeared {delivered} times for {session_id}; expected once"
                    )
                # A get credits the push outside the measurement and keeps the fixture eligible.
                used_ids = [rule, gotcha] if name == "brief" else [rule if name == "prompt" else gotcha]
                http.call("/get", {"ids": used_ids, "session_id": session_id}, device)
                if sample >= 3:
                    timings.append(elapsed)
            timings.sort()
            p95 = timings[math.ceil(0.95 * len(timings)) - 1]
            report[group][name] = {"p50_ms": round(timings[9], 1), "p95_ms": round(p95, 1),
                                   "max_ms": round(timings[-1], 1), "limit_ms": limit}
            if p95 >= limit:
                failed.append(f"{group} {name}: {p95:.1f} ms >= {limit} ms")
    out = Path(out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    if failed:
        raise SystemExit("Recall latency budget exceeded: " + ", ".join(failed))


def check_coding_floors(args):
    """Exit 1 when a coding-suite CI floor is missed. Explicit search and hook recall are separate.

    The plain flags gate all cases. The `--min-legacy-*` flags gate the 0.1.19 cases (`groups.legacy`) on their
    own, so a drop there cannot hide behind gains on the newer cases."""
    explicit, hook = "explicit_search", "hook_recall"
    checks = (
        (explicit, "mrr_at_5", args.min_mrr5, "--min-mrr5", False, None),
        (hook, "mrr_at_5", args.min_hook_mrr5, "--min-hook-mrr5", False, None),
        (explicit, "recall_all_at_5", args.min_recall_all5, "--min-recall-all5", False, None),
        (hook, "recall_all_at_5", args.min_hook_recall_all5, "--min-hook-recall-all5", False, None),
        (explicit, "weak_empty_rate", args.min_weak_empty_rate, "--min-weak-empty-rate", False, None),
        (hook, "weak_empty_rate", args.min_hook_weak_empty_rate, "--min-hook-weak-empty-rate", False, None),
        (explicit, "unauthorized_shown", args.max_unauthorized_shown, "--max-unauthorized-shown", True, None),
        (hook, "unauthorized_shown", args.max_unauthorized_shown, "--max-unauthorized-shown", True, None),
        (explicit, "mrr_at_5", args.min_legacy_mrr5, "--min-legacy-mrr5", False, "legacy"),
        (hook, "mrr_at_5", args.min_legacy_hook_mrr5, "--min-legacy-hook-mrr5", False, "legacy"),
        (explicit, "recall_all_at_5", args.min_legacy_recall_all5, "--min-legacy-recall-all5", False, "legacy"),
        (hook, "recall_all_at_5", args.min_legacy_hook_recall_all5, "--min-legacy-hook-recall-all5", False, "legacy"),
        (explicit, "weak_empty_rate", args.min_legacy_weak_empty_rate, "--min-legacy-weak-empty-rate", False, "legacy"),
        (hook, "weak_empty_rate", args.min_legacy_hook_weak_empty_rate, "--min-legacy-hook-weak-empty-rate", False, "legacy"),
    )
    if not args.require_coding_cases and all(check[2] is None for check in checks):
        return
    result = json.loads(Path(args.out).read_text())
    if args.require_coding_cases:
        failures = [
            f"{surface}:{row['id']}"
            for surface in ("hook_questions", "explicit_questions")
            for row in result[surface]
            if (row["group"] == "semantic" or row["id"] == "c04"
                or (surface == "hook_questions" and row["id"] == "c10"))
            and ((row["bytes"] != 0 if surface == "hook_questions" else row["hits"] != 0)
                 if row["weak"] else row["recall_all"] != 1.0)
        ]
        if failures:
            raise SystemExit("required coding cases failed: " + ", ".join(failures))
    for surface, key, bound, flag, upper, group in checks:
        if bound is None:
            continue
        value = (result["groups"][group] if group else result)[surface][key]
        if value is None or (value > bound if upper else value < bound):
            side = "above" if upper else "below"
            print(f"FAIL: {surface} {key} {value} is {side} {flag} {bound}", file=sys.stderr)
            sys.exit(1)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", required=True, help="JSON result path")
    parser.add_argument("--label", default="unlabelled")
    parser.add_argument("--model-dir", help="pinned MiniLM directory (default: CAIRN_BENCH_EMBEDDING_MODEL_DIR, "
                        "CAIRN_TEST_EMBEDDING_MODEL_DIR, then ~/.cache/cairn-bench/minilm)")
    parser.add_argument("--lexical-only", action="store_true", help="do not load the embedding model")
    parser.add_argument("--skip-build", action="store_true")
    parser.add_argument("--check-recall-latency", action="store_true",
                        help="measure seeded recall only and fail if p95 exceeds its latency budget")
    parser.add_argument("--questions", default="questions.json", help="main question set in bench/fixtures (default: v1)")
    parser.add_argument("--distractors", type=int, default=0, help="add this many generated unrelated memories")
    parser.add_argument("--min-hit5", type=float, help="exit 1 when memory_search hit@5 is below this (a CI gate)")
    parser.add_argument("--min-link-ratio", type=float, help="exit 1 when the share of fixture durable memories with a link is below this (a CI gate)")
    parser.add_argument("--max-weak-hits", type=int, help="exit 1 when the main-set weak queries return more than this many cards in total (a CI gate)")
    parser.add_argument("--min-mrr5", type=float, help="exit 1 when coding explicit_search MRR@5 is below this (a CI gate)")
    parser.add_argument("--min-hook-mrr5", type=float, help="exit 1 when coding hook_recall MRR@5 is below this (a CI gate)")
    parser.add_argument("--min-recall-all5", type=float, help="exit 1 when coding explicit_search recall-all@5 is below this (a CI gate)")
    parser.add_argument("--min-hook-recall-all5", type=float, help="exit 1 when coding hook_recall recall-all@5 is below this (a CI gate)")
    parser.add_argument("--min-weak-empty-rate", type=float, help="exit 1 when coding explicit_search weak-empty rate is below this (a CI gate)")
    parser.add_argument("--min-hook-weak-empty-rate", type=float, help="exit 1 when coding hook_recall weak-empty rate is below this (a CI gate)")
    parser.add_argument("--min-legacy-mrr5", type=float, help="exit 1 when the 0.1.19 coding cases alone have explicit_search MRR@5 below this (a CI gate)")
    parser.add_argument("--min-legacy-hook-mrr5", type=float, help="exit 1 when the 0.1.19 coding cases alone have hook_recall MRR@5 below this (a CI gate)")
    parser.add_argument("--min-legacy-recall-all5", type=float, help="exit 1 when the 0.1.19 coding cases alone have explicit_search recall-all@5 below this (a CI gate)")
    parser.add_argument("--min-legacy-hook-recall-all5", type=float, help="exit 1 when the 0.1.19 coding cases alone have hook_recall recall-all@5 below this (a CI gate)")
    parser.add_argument("--min-legacy-weak-empty-rate", type=float, help="exit 1 when the 0.1.19 coding cases alone have explicit_search weak-empty rate below this (a CI gate)")
    parser.add_argument("--min-legacy-hook-weak-empty-rate", type=float, help="exit 1 when the 0.1.19 coding cases alone have hook_recall weak-empty rate below this (a CI gate)")
    parser.add_argument("--max-unauthorized-shown", type=int, help="exit 1 when coding explicit_search or hook_recall unauthorized_shown is above this (a CI gate)")
    parser.add_argument("--require-coding-cases", "--require-semantic-hook", action="store_true",
                        help="require the coding paraphrases, hard negatives, and file symbol recall")
    parser.add_argument("--dump-scores", help="write gold cosine and coverage per main question and the top candidate cosines per weak query "
                        "(calibration input; starts the server with CAIRN_DEBUG_SCORES=1)")
    parser.add_argument("--no-aliases", action="store_true",
                        help="load the corpus and distractors with no aliases (A/B against the alias run)")
    parser.add_argument("--budget", type=int, help="pass this token budget to memory_search (default: the server default)")
    parser.add_argument("--dump-injected", help="also write the text each hook event injected to this file (contains random memory ids)")
    suite = parser.add_mutually_exclusive_group()
    suite.add_argument("--coding", action="store_true",
                       help="run the coding-memory suite (bench/fixtures/coding-memory.json) instead of the frozen question sets")
    suite.add_argument("--rule-delivery", action="store_true", help="measure the hook and MCP session briefs")
    suite.add_argument("--decision", choices=("e1", "e2", "e4", "e3"),
                       help="offline decision experiment (e1, e2, e4, and e3)")
    parser.add_argument("--min-planted-rules", type=int, choices=range(7),
                        help="minimum planted rules shown by each brief surface in each case (a CI gate)")
    parser.add_argument("--min-overflow-rules", type=int, choices=(0, 1),
                        help="minimum overflow rules pushed by each recall surface (a CI gate)")
    args = parser.parse_args()
    if (args.min_planted_rules is not None or args.min_overflow_rules is not None) and not args.rule_delivery:
        parser.error("rule floors require --rule-delivery")

    # Metric checks before any build or server, including the CI bench.
    metric_self_check()

    e4_groups = None
    e4_settings = None
    if args.decision == "e4":
        corpus, questions, weak = [], [], []
        strict = False
        holdout = {"questions": [], "weak_queries": []}
        by_key = {}
        distractors = []
        e4_groups = e4_assign(["feedback-a", "feedback-b"])
    elif args.decision in ("e1", "e2", "e3"):
        # E1, E2, and E3 use the frozen v1 split. They do not follow --questions or --coding.
        # E2 and E3 force zero distractors. E1 still follows --distractors.
        corpus = json.loads((FIXTURES / "corpus.json").read_text())["memories"]
        spec = json.loads((FIXTURES / "questions.json").read_text())
        questions, weak = spec["questions"], spec["weak_queries"]
        strict = bool(spec.get("strict_coverage"))
        holdout = json.loads((FIXTURES / "questions-holdout.json").read_text())
        by_key = {m["key"]: m for m in corpus}
        if args.decision in ("e2", "e3") or not args.distractors:
            distractors = []
        else:
            distractors = bench_distractors.make(args.distractors)
    elif args.coding or args.rule_delivery:
        if args.coding:
            import bench_coding
            bench_coding.self_check()
        corpus, questions, weak = [], [], []
        strict = False
        holdout = {"questions": [], "weak_queries": []}
        by_key = {}
        distractors = []
    else:
        corpus = json.loads((FIXTURES / "corpus.json").read_text())["memories"]
        spec = json.loads((FIXTURES / args.questions).read_text())
        questions, weak = spec["questions"], spec["weak_queries"]
        strict = bool(spec.get("strict_coverage"))
        holdout = json.loads((FIXTURES / "questions-holdout.json").read_text())
        by_key = {m["key"]: m for m in corpus}
        distractors = bench_distractors.make(args.distractors) if args.distractors else []

    # Fixture self-check, unstemmed: paraphrase questions share no content word with any gold memory.
    # The stemmed check (what Postgres actually matches) runs after the load, below.
    for q in questions + holdout["questions"]:
        for key in q["gold"]:
            assert key in by_key, f"{q['id']}: unknown gold {key}"
        if q["kind"].startswith("paraphrase"):
            if q["kind"] == "paraphrase_stem":
                continue
            for key in q["gold"]:
                # Aliases were written blind; words they share with a question are the paraphrase, not leakage.
                shared = words(q["query"]) & words(searchable({k: v for k, v in by_key[key].items() if k != "aliases"}))
                assert not shared, f"{q['id']} shares words with {key}: {sorted(shared)}"

    model_dir = None
    if not args.lexical_only:
        for candidate in (args.model_dir, os.environ.get("CAIRN_BENCH_EMBEDDING_MODEL_DIR"),
                          os.environ.get("CAIRN_TEST_EMBEDDING_MODEL_DIR"), str(DEFAULT_MODEL_DIR)):
            if candidate and (Path(candidate) / "model.onnx").is_file():
                model_dir = Path(candidate)
                break

    manifest_path = None
    e1_settings = None
    if args.decision == "e1":
        fit_spec = {"questions": questions, "weak_queries": weak}
        check_split_disjoint(fit_spec, holdout)
        e1_settings = {
            "questions": "questions.json",
            "holdout": "questions-holdout.json",
            "distractors": args.distractors,
            "limit": SEARCH_LIMIT,
            "budget": args.budget if args.budget is not None else "server default",
            "lexical_only": bool(args.lexical_only),
            "no_aliases": bool(args.no_aliases),
            "model_dir": str(model_dir) if model_dir else None,
            "bootstrap_query_order": "holdout file order, questions then weak_queries",
        }
        manifest_path = Path(args.out).with_name(Path(args.out).stem + "-split.json")
        # Frozen before any search. Scoring starts only after the server is up.
        write_split_manifest(manifest_path, fit_spec, holdout, e1_settings)
    elif args.decision == "e2":
        import bench_coding
        bench_coding.self_check()
        coding_spec = json.loads((FIXTURES / "coding-memory.json").read_text())
        e2_groups = bench_coding.coding_groups(coding_spec)
        fit_spec = {"questions": questions, "weak_queries": weak}
        check_split_disjoint(fit_spec, holdout)
        e2_settings = {
            "questions": "questions.json",
            "holdout": "questions-holdout.json",
            "distractors": 0,
            "coding_distractors": bench_coding.DISTRACTORS,
            "limit": SEARCH_LIMIT,
            "budget": args.budget if args.budget is not None else "server default",
            "lexical_only": bool(args.lexical_only),
            "no_aliases": bool(args.no_aliases),
            "model_dir": str(model_dir) if model_dir else None,
            "bootstrap_draws": BOOTSTRAP_DRAWS,
            "bootstrap_seed": 117,
            "bootstrap_order": "main holdout file order (questions then weak), then coding holdout groups sorted by id",
            "show_rule": "show when the cut is pass, or max kept relevance >= cut; one decision per query",
            "read_rule": "pass keeps every match; drop_module drops module-only and keeps exact-file and symbol",
            "bytes": "search end: compact JSON of /search; search pre: title and summary of kept rows; prompt and read: rendered L2 text",
            "live_change": False,
        }
        manifest_path = Path(args.out).with_name(Path(args.out).stem + "-split.json")
        write_e2_manifest(manifest_path, fit_spec, holdout, e2_groups, e2_settings)
    elif args.decision == "e3":
        import bench_coding
        bench_coding.self_check()
        coding_spec = json.loads((FIXTURES / "coding-memory.json").read_text())
        e3_groups = bench_coding.coding_groups(coding_spec)
        fit_spec = {"questions": questions, "weak_queries": weak}
        check_split_disjoint(fit_spec, holdout)
        e3_settings = {
            "questions": "questions.json",
            "holdout": "questions-holdout.json",
            "distractors": 0,
            "coding_distractors": bench_coding.DISTRACTORS,
            "limit": SEARCH_LIMIT,
            "budget": args.budget if args.budget is not None else "server default",
            "lexical_only": bool(args.lexical_only),
            "no_aliases": bool(args.no_aliases),
            "model_dir": str(model_dir) if model_dir else None,
            "alpha": E3_ALPHA,
            "predictor": "max(1, count of leading delivered trace relevances >= 0.5), capped by the caller limit",
            "scores": "raw trace relevance of the delivered cards, in delivered order",
            "residual": "one residual per positive fit query: worst gold position in that delivery, or +inf when a gold is absent, minus the predicted prefix",
            "quantile": "sorted residual at ceil((n+1)*(1-alpha)); +inf when that rank exceeds n",
            "correction": "predicted prefix plus the quantile, clipped to [1, caller limit]; an infinite quantile keeps the caller limit",
            "replay": "debug /search with vote_coeff 0.05 and proof_coeff 0.02 at limit k; it does not mark seen",
            "silences": "none; E2 search failed, so the baseline is today's search",
            "secondary": "secondary, E1 map, not promoted",
            "e1_map": str(E3_MAP),
            "wide_limit": E3_WIDE_LIMIT,
            "loss_rule": "a gold absent from the caller-limit delivery is missing-from-pool when it is not a kept trace row, outside the caller limit when the limit-20 pack places it past the caller limit, and packed-out otherwise",
            "current_groups": "coding groups marked current keep today's limit and are not scored",
            "bootstrap_draws": BOOTSTRAP_DRAWS,
            "bootstrap_seed": 117,
            "bootstrap_order": "union holdout: main file order (questions then weak), then coding holdout rows sorted by group id and query id",
            "live_change": False,
        }
        manifest_path = Path(args.out).with_name(Path(args.out).stem + "-split.json")
        write_e3_manifest(manifest_path, fit_spec, holdout, e3_groups, e3_settings)
    elif args.decision == "e4":
        e4_settings = {
            "groups": e4_groups,
            "scenarios": [row["id"] for row in E4_SCENARIOS],
            "vote": E4_VOTES,
            "proof": E4_PROOFS,
            "live": {"vote": E4_LIVE_VOTE, "proof": E4_LIVE_PROOF},
            "limit": SEARCH_LIMIT,
            "budget": args.budget if args.budget is not None else "server default",
            "summaries": {"gold": E4_GOLD_SUMMARY, "forbid_win": E4_OLD_SUMMARY},
            "suffix": " in this service.",
            "exposure": "one normal /search at limit 5 before the grid; both ids must be delivered",
            "seen_fetched": "held equal; not fit features",
            "withdrawal": "wrong then helpful from the same person",
            "push_check": "session/topic on src/latch/retry.rs, fresh session each call",
            "bootstrap_draws": BOOTSTRAP_DRAWS,
            "bootstrap_seed": 117,
            "live_change": False,
            "model_dir": str(model_dir) if model_dir else None,
        }
        manifest_path = Path(args.out).with_name(Path(args.out).stem + "-split.json")
        write_e4_manifest(manifest_path, e4_groups, e4_settings)

    if not args.skip_build:
        run(["cargo", "build", "-q", "-p", "cairn-server", "-p", "cairn-client"], cwd=ROOT)
    target = json.loads(run(["cargo", "metadata", "--format-version", "1", "--no-deps"], cwd=ROOT).stdout)["target_directory"]
    server_exe, cairn_exe = f"{target}/debug/cairn-server", f"{target}/debug/cairn"

    work = Path(tempfile.mkdtemp(prefix="cairn-bench."))
    container = None
    server = None
    server_holder = [None]
    mcp = None
    try:
        # Disposable Postgres + pgvector.
        container = run(["docker", "run", "-d", "--rm", "-e", "POSTGRES_PASSWORD=bench",
                         "-e", "POSTGRES_USER=bench", "-e", "POSTGRES_DB=bench",
                         "-p", "127.0.0.1::5432", IMAGE]).stdout.strip()
        db_port = run(["docker", "port", container, "5432/tcp"]).stdout.split(":")[-1].strip()
        # The image restarts once after init, so wait for two consecutive successful queries.
        ok = 0
        for _ in range(300):
            done = subprocess.run(["docker", "exec", container, "psql", "-U", "bench", "-d", "bench", "-tAc", "select 1"],
                                  capture_output=True, text=True)
            ok = ok + 1 if done.returncode == 0 else 0
            if ok >= 3:
                break
            time.sleep(0.5)
        else:
            raise RuntimeError("postgres did not become ready")

        def sql(query):
            return run(["docker", "exec", container, "psql", "-U", "bench", "-d", "bench", "-tAc", query]).stdout.strip()

        clean = {k: v for k, v in os.environ.items() if not k.startswith("CAIRN_") and not k.startswith("ORCA_")}
        env = dict(clean, HOME=str(work / "home"), XDG_CONFIG_HOME=str(work / "config"),
                   CAIRN_NO_UPDATE_CHECK="1", GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_SYSTEM="/dev/null",
                   GIT_CEILING_DIRECTORIES=str(work.resolve()))
        (work / "home").mkdir()

        port = free_port()
        base = f"http://127.0.0.1:{port}"
        server_cmd = [server_exe, "--database-url", f"postgres://bench:bench@127.0.0.1:{db_port}/bench", "--bind", f"127.0.0.1:{port}"]
        if model_dir:
            server_cmd += ["--embedding-model-dir", str(model_dir)]
        server_env = dict(env, CAIRN_DEBUG_SCORES="1") if (args.dump_scores or args.decision in ("e1", "e2", "e3", "e4")) else env
        server = subprocess.Popen(server_cmd, env=server_env, stdout=open(work / "server.log", "w"), stderr=subprocess.STDOUT, start_new_session=True)
        server_holder[0] = server
        http = Http(base + "/cairn-memory")
        for _ in range(600):
            try:
                health = http.call("/health")
                break
            except (urllib.error.URLError, OSError):
                if server.poll() is not None:
                    raise RuntimeError("server exited:\n" + (work / "server.log").read_text())
                time.sleep(0.1)
        else:
            raise RuntimeError("server did not become ready")
        semantic = health.get("semantic_search")

        session = http.call("/auth/bootstrap", {"email": "bench-owner@example.test", "password": PASSWORD})["token"]
        device = http.call("/devices/register", {"name": "bench-agent"}, session)["token"]
        subprocess.run([cairn_exe, "setup", base], input=device + "\n", text=True, env=env, check=True, capture_output=True)
        config_file = work / "config" / "cairn" / "config.json"

        # A git checkout with a committed .cairn/project.json, as a real repository would have.
        repo = work / "harbor"
        repo.mkdir()
        git_env = dict(env, GIT_AUTHOR_NAME="bench", GIT_AUTHOR_EMAIL="bench@example.test",
                       GIT_COMMITTER_NAME="bench", GIT_COMMITTER_EMAIL="bench@example.test",
                       GIT_AUTHOR_DATE="2026-01-01T00:00:00Z", GIT_COMMITTER_DATE="2026-01-01T00:00:00Z")
        run(["git", "init", "-q", "-b", "main"], cwd=repo, env=git_env)
        run(["git", "remote", "add", "origin", "https://example.test/bench/harbor.git"], cwd=repo, env=git_env)
        # The files the corpus cites exist on the default branch (step 6c §7), so SessionStart's git check
        # leaves the memories active. They are committed first and four empty commits follow, so
        # `recent_files` (status + the last five commits) is still just README.md as before.
        for memory in corpus:
            for name in memory.get("context", {}).get("files", []):
                (repo / name).parent.mkdir(parents=True, exist_ok=True)
                (repo / name).write_text("\n")
        run(["git", "add", "."], cwd=repo, env=git_env)
        run(["git", "commit", "-q", "--allow-empty", "-m", "corpus files"], cwd=repo, env=git_env)
        for n in range(4):
            run(["git", "commit", "-q", "--allow-empty", "-m", f"empty {n}"], cwd=repo, env=git_env)
        (repo / "README.md").write_text("harbor\n")
        run(["git", "add", "README.md"], cwd=repo, env=git_env)
        run(["git", "commit", "-q", "-m", "init"], cwd=repo, env=git_env)
        project_name = "Harbor"
        if args.rule_delivery:
            project_name = "E2E Rule Delivery"
        elif args.check_recall_latency:
            project_name = "E2E Recall Latency"
        run([cairn_exe, "init", project_name], cwd=repo, env=env)
        project_id = json.loads((repo / ".cairn" / "project.json").read_text())["project_id"]
        context = {"project_id": project_id, "repository": "example.test/bench/harbor"}
        if args.rule_delivery:
            import bench_rules
            bench_rules.run(repo, env, git_env, cairn_exe, config_file, sql, project_id, args)
            return

        # Load the corpus through the same /remember route the save tools use.
        ids = {}
        distractor_aliases = [] if args.no_aliases else sample_aliases()
        for memory in corpus:
            body = {k: v for k, v in memory.items() if k not in ("key", "context")}
            if args.no_aliases:
                body.pop("aliases", None)
            # A corpus memory's own `context.files` (step 6 §6) rides in the request context, where entities read it.
            body.update(scope="project", context={**context, **memory.get("context", {})})
            reply = http.call("/remember", body, device)
            ids[memory["key"]] = reply["id"]
        assert len(set(ids.values())) == len(corpus), "a corpus memory was merged into another on save"
        # Distractors: half engineering notes in the project, then global and personal everyday notes,
        # so every search rule (project, global, own) has unrelated rows to rank.
        for i, memory in enumerate(distractors):
            body = {k: v for k, v in memory.items() if k != "key"}
            if "scope" not in body:
                body["scope"] = "project" if memory["kind"] != "fact" or i % 4 == 0 else ("global" if i % 4 == 1 else "personal")
            if body["scope"] == "personal" and body["kind"] in ("rule", "decision", "gotcha"):
                body["scope"] = "project"
            body["context"] = context
            if args.no_aliases:
                body.pop("aliases", None)
            elif i < len(distractor_aliases):
                body["aliases"] = distractor_aliases[i]
            else:
                body["aliases"] = derived_aliases(memory)
            ids[memory["key"]] = http.call("/remember", body, device)["id"]
        assert len(set(ids.values())) == len(corpus) + len(distractors), "a distractor was merged into another on save"

        def settle():
            # Measure only once every memory has its vector and the embed and consolidate jobs are done:
            # consolidation supersedes and links near-duplicates, which changes what search returns, so a
            # search that races it makes two runs differ.
            missing = "(select count(*) from cairn.memories where embedding is null)" if model_dir else "0"
            busy = "(select count(*) from cairn.jobs where kind in ('embed','consolidate','link') and status in ('pending','running'))"
            for _ in range(240 + 4 * len(distractors)):
                if int(sql(f"select {missing} + {busy}") or 0) == 0:
                    return
                time.sleep(1.0 if distractors else 0.25)
            raise RuntimeError("embeddings and consolidation did not settle")

        settle()
        if args.decision == "e1":
            run_e1(http, device, context, questions, weak, holdout, ids,
                   {v: k for k, v in ids.items()}, args.budget, Path(args.out), manifest_path, e1_settings)
            return
        if args.decision == "e2":
            run_e2(http, device, context, questions, weak, holdout, ids,
                   {v: k for k, v in ids.items()}, args.budget, Path(args.out), manifest_path, e2_settings,
                   e2_groups, container, server_holder, server_cmd, server_env, work, env, cairn_exe,
                   base, sql, bool(model_dir))
            return
        if args.decision == "e3":
            run_e3(http, device, context, questions, weak, holdout, ids,
                   {v: k for k, v in ids.items()}, args.budget, Path(args.out), manifest_path, e3_settings,
                   e3_groups, container, server_holder, server_cmd, server_env, work, env, cairn_exe,
                   base, sql, bool(model_dir))
            return
        if args.decision == "e4":
            run_e4(http, session, device, context, sql, settle, Path(args.out), manifest_path,
                   e4_settings, bool(model_dir))
            return
        if args.coding:
            import bench_coding
            bench_coding.run(http, session, device, repo, env, git_env, cairn_exe, config_file,
                             sql, bool(model_dir), semantic, args.label, args.out)
            check_coding_floors(args)
            return
        if args.check_recall_latency:
            check_recall_latency(http, device, context, repo, env, cairn_exe, config_file,
                                 args.out, semantic, len(ids), settle)
            return
        # Count stored aliases and their vectors separately because alias inference follows the search gate.
        alias_rows = int(sql("select count(*) from cairn.memory_aliases") or 0)
        alias_unembedded = int(sql("select count(*) from cairn.memory_aliases where embedding is null") or 0)
        key_of = {v: k for k, v in ids.items()}

        # Links per durable memory (step 6 §13): the fixture corpus alone, then everything incl. distractors.
        durable = "kind in ('decision','rule','gotcha','procedure','fact') and status = 'active'"
        linked = "exists (select 1 from cairn.links l where l.source_id = m.memory_id or l.target_id = m.memory_id)"

        def link_ratio(id_list):
            quoted = ",".join(f"'{i}'" for i in id_list)
            total = int(sql(f"select count(*) from cairn.memories m where {durable} and memory_id in ({quoted})") or 0)
            hit = int(sql(f"select count(*) from cairn.memories m where {durable} and memory_id in ({quoted}) and {linked}") or 0)
            return {"durable": total, "with_link": hit, "durable_with_link_ratio": round(hit / total, 3) if total else None}

        link_stats = dict(link_ratio([ids[m["key"]] for m in corpus]),
                          all_memories=link_ratio(list(ids.values())),
                          note="fixture corpus durable memories (decision, rule, gotcha, procedure, fact) with >= 1 link of any relation; all_memories adds the distractors")

        def coverage(query, gold_keys):
            """Share of the query's stemmed lexemes each gold memory's `search_tsv` contains: the
            number the relevance gate reads (`load_candidates`)."""
            gold_ids = ",".join(f"'{ids[k]}'" for k in gold_keys)
            rows = sql(f"""with q as (select coalesce(array_agg(distinct lexeme), '{{}}') lx from unnest(to_tsvector('english', $q${query}$q$)))
                           select m.memory_id, case when cardinality(q.lx) = 0 then 0 else
                             (select count(*) from unnest(m.search_tsv) t where t.lexeme = any(q.lx))::float / cardinality(q.lx) end
                           from cairn.memories m, q where m.memory_id in ({gold_ids})""")
            by_id = dict(line.split("|") for line in rows.splitlines())
            return {k: round(float(by_id[ids[k]]), 3) for k in gold_keys}

        # Stemmed fixture self-check (the review's finding: unstemmed word checks let q17 and q20 pass
        # as paraphrases while Postgres matched page/paging and night/nightly). A strict set asserts
        # it: `paraphrase` has coverage 0 on every gold memory, `paraphrase_stem` has some. Frozen
        # sets only report it.
        gold_coverage = {}
        for q in questions + holdout["questions"]:
            if q["kind"].startswith("paraphrase"):
                gold_coverage[q["id"]] = coverage(q["query"], q["gold"])
        if strict:
            wrong = []
            for q in questions:
                cov = gold_coverage.get(q["id"])
                if q["kind"] == "paraphrase" and not all(v == 0 for v in cov.values()):
                    wrong.append(f"{q['id']} is labelled paraphrase but a gold memory shares stems: {cov}")
                elif q["kind"] == "paraphrase_stem" and not any(v > 0 for v in cov.values()):
                    wrong.append(f"{q['id']} is labelled paraphrase_stem but no gold shares a stem: {cov}")
            assert not wrong, "stemmed self-check failed:\n" + "\n".join(wrong)

        # (a) MCP surface.
        mcp = Mcp(cairn_exe, repo, env)
        init = mcp.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "bench", "version": "0"}})
        tools_list = mcp.rpc("tools/list", {})
        instructions = init.get("instructions", "")
        surface = {
            "tool_count": len(tools_list["tools"]),
            "tools_list_bytes": blen(compact(tools_list)),
            "tools_list_tokens_est": est_tokens(blen(compact(tools_list))),
            "tool_names_bytes": sum(blen(t["name"]) + 1 for t in tools_list["tools"]),
            "initialize_instructions_bytes": blen(instructions),
            "initialize_instructions_tokens_est": est_tokens(blen(instructions)),
            "largest_tools": sorted(((blen(compact(t)), t["name"]) for t in tools_list["tools"]), reverse=True)[:3],
        }

        extra = {"budget": args.budget} if args.budget else {}

        # (c) recall quality, (d) bytes per search call, (e) zero-hit behaviour.
        # Query order is fixed. Recall touches access counts, which feed ranking, so this order is part
        # of the benchmark definition.
        recall = {}
        per_question = []
        search_wire, search_text, search_ms = [], [], []
        for tool in ("memory_search",):
            wire_all, text_all = [], []
            scores = {"recall5": [], "hit5": [], "rr": [], "cards": [], "goldcards": []}
            by_kind = {}
            for q in questions:
                gold = {ids[k] for k in q["gold"]}
                # limit 5 is what an agent sees by default; the bytes are measured on it.
                started = time.perf_counter()
                shaped, wire, text = mcp.tool(tool, query=q["query"], limit=5, **extra)
                wire_all.append(wire)
                search_ms.append((time.perf_counter() - started) * 1000)
                text_all.append(text)
                top5 = result_ids(shaped)
                deep, _, _ = mcp.tool(tool, query=q["query"], limit=10, **extra)
                ranked = result_ids(deep)
                rank = next((i + 1 for i, mid in enumerate(ranked) if mid in gold), None)
                values = {
                    "recall5": len(gold & set(top5)) / len(gold),
                    "hit5": 1.0 if gold & set(top5) else 0.0,
                    "rr": 1.0 / rank if rank else 0.0,
                    "cards": len(top5),
                    "goldcards": len(gold & set(top5)),
                }
                for name, value in values.items():
                    scores[name].append(value)
                    by_kind.setdefault(q["kind"], {}).setdefault(name, []).append(value)
                if tool == "memory_search":
                    per_question.append({"id": q["id"], "kind": q["kind"], "gold": q["gold"], "first_gold_rank_in_10": rank,
                                         "gold_coverage": gold_coverage.get(q["id"]),
                                         "cards": len(top5),
                                         "gold_in_top5": sorted(key_of[m] for m in gold & set(top5)),
                                         "top5": [key_of.get(m, "?") for m in top5]})
            avg = lambda xs: round(sum(xs) / len(xs), 4)
            precision = lambda d: round(sum(d["goldcards"]) / sum(d["cards"]), 4) if sum(d["cards"]) else None
            recall[tool] = {
                "questions": len(questions),
                "recall_at_5": avg(scores["recall5"]),
                "hit_at_5": avg(scores["hit5"]),
                "mrr_at_10": avg(scores["rr"]),
                "precision_at_5": precision(scores),
                "cards_returned": sum(scores["cards"]),
                "gold_cards_returned": sum(scores["goldcards"]),
                "by_kind": {k: dict({n: avg(d[n]) for n in ("recall5", "hit5", "rr")}, n=len(d["hit5"]), precision_at_5=precision(d))
                            for k, d in sorted(by_kind.items())},
                "bytes_per_call": stats(wire_all),
                "text_channel_bytes_per_call": stats(text_all),
            }
            if tool == "memory_search":
                search_wire, search_text = wire_all, text_all

        zero = {}
        for tool in ("memory_search",):
            rows = []
            for w in weak:
                shaped, wire, _ = mcp.tool(tool, query=w["query"], limit=5, **extra)
                rows.append({"id": w["id"], "hits": len(result_ids(shaped)), "bytes": wire, "top": [key_of.get(m, "?") for m in result_ids(shaped)]})
            zero[tool] = {"queries": len(weak), "correct_zero_hit": sum(1 for r in rows if r["hits"] == 0), "rows": rows}

        # Holdout set: same measurements, reported next to the main set and never used to tune it.
        recall_holdout = {"questions": len(holdout["questions"]), "per_question": []}
        hits, ranks, cards, goldcards = [], [], 0, 0
        for q in holdout["questions"]:
            gold = {ids[k] for k in q["gold"]}
            shaped, _, _ = mcp.tool("memory_search", query=q["query"], limit=5, **extra)
            top5 = result_ids(shaped)
            deep, _, _ = mcp.tool("memory_search", query=q["query"], limit=10, **extra)
            ranked = result_ids(deep)
            rank = next((i + 1 for i, mid in enumerate(ranked) if mid in gold), None)
            hits.append(1.0 if gold & set(top5) else 0.0)
            ranks.append(1.0 / rank if rank else 0.0)
            cards += len(top5)
            goldcards += len(gold & set(top5))
            recall_holdout["per_question"].append({"id": q["id"], "gold": q["gold"], "first_gold_rank_in_10": rank,
                                                   "gold_coverage": gold_coverage.get(q["id"]), "cards": len(top5),
                                                   "top5": [key_of.get(m, "?") for m in top5]})
        recall_holdout["hit_at_5"] = round(sum(hits) / len(hits), 4)
        recall_holdout["mrr_at_10"] = round(sum(ranks) / len(ranks), 4)
        recall_holdout["precision_at_5"] = round(goldcards / cards, 4) if cards else None
        recall_holdout["cards_returned"] = cards
        rows = []
        for w in holdout["weak_queries"]:
            shaped, wire, _ = mcp.tool("memory_search", query=w["query"], limit=5, **extra)
            rows.append({"id": w["id"], "hits": len(result_ids(shaped)), "bytes": wire, "top": [key_of.get(m, "?") for m in result_ids(shaped)]})
        zero_holdout = {"queries": len(rows), "correct_zero_hit": sum(1 for r in rows if r["hits"] == 0), "rows": rows}

        if args.dump_scores:
            dump_scores(http, device, context, questions, weak, holdout, ids, key_of, args.dump_scores, args.budget)

        # (d) other call sizes, on corpus data, before the scripted session adds its own memories.
        calls = {"memory_search": stats(search_wire)}
        calls["memory_search"]["note"] = "limit 5, mean over the gold questions"
        calls["memory_search"]["mean_ms"] = round(sum(search_ms) / len(search_ms), 1)
        ranked_ms = sorted(search_ms)  # nearest-rank percentiles of the same limit-5 calls
        calls["memory_search"]["p50_ms"] = round(ranked_ms[math.ceil(0.50 * len(ranked_ms)) - 1], 1)
        calls["memory_search"]["p95_ms"] = round(ranked_ms[math.ceil(0.95 * len(ranked_ms)) - 1], 1)
        decisions = []
        for query in ("migration lock deploy", "money cents", "payment webhook duplicate"):
            shaped, wire, text = mcp.tool("memory_search", query=query, kind="decision", limit=3)
            decisions.append(wire)
        calls["memory_search_kind_decision"] = dict(stats(decisions), limit=3, note="3 queries")
        shaped, wire, text = mcp.tool("memory_search", query="recent work handoff", kind="handoff", limit=2)
        calls["memory_search_kind_handoff"] = {"limit": 2, "results": len(result_ids(shaped)), "bytes": wire, "tokens_est": est_tokens(wire), "text_channel_bytes": text}
        get = []
        for key in ("dec-queue-postgres", "got-migration-lock", "proc-release", "sess-typst"):
            shaped, wire, text = mcp.tool("memory_get", ids=[ids[key]])
            get.append(wire)
        calls["memory_get"] = dict(stats(get), note="decision, gotcha, procedure, fact; one id per call")
        mcp.close()
        mcp = None

        # (b) one scripted Claude Code session through the real `cairn hook`.
        def hook(event, **extra):
            settle()
            payload = {"hook_event_name": event, "session_id": "bench-session-1", "cwd": str(repo)}
            payload.update(extra)
            done = subprocess.run([cairn_exe, "hook", event, "--agent", "claude", "--config", str(config_file)],
                                  input=json.dumps(payload), text=True, capture_output=True, env=env, timeout=30)
            if done.returncode != 0:
                raise RuntimeError(f"hook {event} failed: {done.stderr}")
            out = done.stdout.strip()
            injected = ""
            if out:
                try:
                    injected = json.loads(out)["hookSpecificOutput"]["additionalContext"]
                except (ValueError, KeyError, TypeError):
                    injected = ""
            if args.dump_injected:
                with open(args.dump_injected, "a", encoding="utf-8") as dump:
                    dump.write(f"--- {event} {extra.get('tool_input', {}).get('file_path', '')}\n{injected}\n")
            record = {"event": event, "stdout_bytes": blen(out), "injected_bytes": blen(injected), "injected_tokens_est": est_tokens(blen(injected))}
            return record, injected

        fetched_before = int(sql("select coalesce(sum(fetched), 0) from cairn.usage") or 0)
        start, _start_text = hook("SessionStart", source="startup")
        # A6 delivers the brief on the first prompt, not on SessionStart.
        prompt, prompt_text = hook("UserPromptSubmit", prompt="hello")
        if "Cairn memory data" not in prompt_text:
            raise RuntimeError("the first UserPromptSubmit did not deliver the brief")
        events = [start, prompt]
        for path in EDIT_FILES:
            record, _text = hook("PostToolUse", tool_name="Edit",
                                 tool_input={"file_path": path, "old_string": "a", "new_string": "b"},
                                 tool_response={"success": True})
            events.append(dict(record, file=path))
        # A failed `cargo test`, an edit, then it passes: step 6 distills a fail -> fix gotcha from it.
        def bash(exit_code, **response):
            record, _text = hook("PostToolUse", tool_name="Bash", tool_input={"command": "cargo test"},
                                 tool_response=dict(exit_code=exit_code, **response))
            return record
        events.append(dict(bash(1, stderr="error[E0308]: mismatched types in src/billing/money.rs"), file="cargo test (exit 1)"))
        record, _text = hook("PostToolUse", tool_name="Edit",
                             tool_input={"file_path": "src/billing/money.rs", "old_string": "b", "new_string": "fixed"},
                             tool_response={"success": True})
        events.append(dict(record, file="src/billing/money.rs"))
        events.append(dict(bash(0, stdout="test result: ok"), file="cargo test (exit 0)"))
        precompact, _text = hook("PreCompact", trigger="auto")
        events.append(precompact)
        stop, _text = hook("Stop", stop_hook_active=False)
        events.append(stop)
        total = sum(e["injected_bytes"] for e in events)
        usage_delta = int(sql("select coalesce(sum(fetched), 0) from cairn.usage") or 0) - fetched_before
        # SessionEnd injects nothing; it closes the session. Wait for the distill job and the link jobs its
        # notes queue, then count what the scripted session distilled. This runs after the usage delta is
        # taken: the recall searches below count as fetches.
        hook("SessionEnd", reason="other")
        # Wait for the server to have the close, then for the distill job it queues.
        waited = wait_for_session_end(sql, "bench-session-1")
        print(f"the session's end reached the server after {waited:.1f} s", flush=True)
        for _ in range(120):
            if int(sql("select count(*) from cairn.jobs where kind = 'distill' and status in ('pending','running')") or 0) == 0:
                break
            time.sleep(0.25)
        settle()
        # An in-project session's notes are project-scoped; a session with no project stays personal.
        system = "origin = 'system' and scope in ('personal', 'project')"
        distilled = {"notes": int(sql(f"select count(*) from cairn.memories where {system} and kind <> 'handoff'") or 0),
                     "gotcha": int(sql(f"select count(*) from cairn.memories where {system} and kind = 'gotcha'") or 0),
                     "handoff": int(sql("select count(*) from cairn.memories where kind = 'handoff'") or 0) > 0}
        mcp = Mcp(cairn_exe, repo, env)
        mcp.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "bench", "version": "0"}})
        session_titles = 0
        for query in ("session", "handoff", "cargo test"):
            shaped, _, _ = mcp.tool("memory_search", query=query, limit=10)
            session_titles += sum(1 for card in (shaped.get("results") or [])
                                  if re.match(r"^(Session|Handoff) [0-9a-f]{8}-[0-9a-f]{4}", card.get("title", "")))
        mcp.close()
        mcp = None
        session_bytes = {
            "events": events,
            "total_injected_bytes": total,
            "total_injected_tokens_est": est_tokens(total),
            "session_start_bytes": events[0]["injected_bytes"],
            # The first prompt is in total_injected_bytes. This key stays the bytes of the events after it and before Stop.
            "post_tool_use_bytes": sum(e["injected_bytes"] for e in events if e["event"] not in ("SessionStart", "UserPromptSubmit", "Stop")),
            "note": "SessionStart + first UserPromptSubmit (the brief) + 10 Edit PostToolUse on distinct files + a failing and a passing cargo test around one more edit + PreCompact + Stop, bytes of additionalContext",
        }

        # Fixed per-session cost for an agent that loads the whole MCP surface eagerly vs deferred.
        fixed = {
            "eager_hosts_bytes": surface["tools_list_bytes"] + surface["initialize_instructions_bytes"] + total,
            "deferred_hosts_bytes": surface["tool_names_bytes"] + surface["initialize_instructions_bytes"] + total,
        }
        fixed["eager_hosts_tokens_est"] = est_tokens(fixed["eager_hosts_bytes"])
        fixed["deferred_hosts_tokens_est"] = est_tokens(fixed["deferred_hosts_bytes"])
        fixed["note"] = "tools/list (or just names) + initialize.instructions + scripted-session hook injection; excludes retrieval calls"

        result = {
            "label": args.label,
            "token_estimate": "bytes / 4; an estimate, not a tokenizer count",
            "corpus": {"memories": len(corpus), "distractors": len(distractors), "question_set": args.questions,
                       "questions": len(questions), "weak_queries": len(weak),
                       "aliases": not args.no_aliases, "alias_rows": alias_rows,
                       "alias_rows_without_embedding": alias_unembedded},
            "semantic_channel": {"server_health": semantic, "embedding_model": "pinned all-MiniLM-L6-v2" if model_dir else None,
                                 "mode": "hybrid (lexical + entity + semantic)" if model_dir else "lexical-only (no embedding model loaded)"},
            "mcp_surface": surface,
            "session_injection": session_bytes,
            "links": link_stats,
            "distilled": distilled,
            "session_titles_in_recall": session_titles,
            "usage_after_hooks_delta": usage_delta,
            "fixed_session_cost": fixed,
            "recall": recall,
            "zero_hit": zero,
            "recall_holdout": recall_holdout,
            "zero_hit_holdout": zero_holdout,
            "call_bytes": calls,
            "per_question_memory_search": per_question,
        }
        out = Path(args.out)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
        print_table(result)
        print(f"\nwrote {out}")
        hit5 = recall["memory_search"]["hit_at_5"]
        weak_hits = sum(r["hits"] for r in zero["memory_search"]["rows"])
        if usage_delta != 0:
            print(f"FAIL: hooks counted {usage_delta} fetches (usage_after_hooks_delta must be 0)", file=sys.stderr)
            sys.exit(1)
        if args.max_weak_hits is not None and weak_hits > args.max_weak_hits:
            print(f"FAIL: weak queries returned {weak_hits} cards, above --max-weak-hits {args.max_weak_hits}", file=sys.stderr)
            sys.exit(1)
        if session_titles != 0:
            print(f"FAIL: {session_titles} recalled card(s) are titled `Session <id>` or `Handoff <id>`", file=sys.stderr)
            sys.exit(1)
        if not (distilled["gotcha"] >= 1 and distilled["handoff"]):
            print(f"FAIL: the scripted session distilled {distilled}; expected a fail->fix gotcha and a handoff", file=sys.stderr)
            sys.exit(1)
        ratio = link_stats["durable_with_link_ratio"]
        if args.min_link_ratio is not None and (ratio is None or ratio < args.min_link_ratio):
            print(f"FAIL: durable_with_link_ratio {ratio} is below --min-link-ratio {args.min_link_ratio}", file=sys.stderr)
            sys.exit(1)
        if args.min_hit5 is not None and hit5 < args.min_hit5:
            print(f"FAIL: memory_search hit@5 {hit5:.3f} is below --min-hit5 {args.min_hit5}", file=sys.stderr)
            sys.exit(1)
    finally:
        if mcp:
            try:
                mcp.close()
            except Exception:
                pass
        server = server_holder[0] or server
        if server and server.poll() is None:
            server.terminate()
            try:
                server.wait(timeout=10)
            except subprocess.TimeoutExpired:
                server.kill()
        if container:
            subprocess.run(["docker", "rm", "-fv", container], capture_output=True)
        shutil.rmtree(work, ignore_errors=True)


SEARCH_LIMIT = 5
BOOTSTRAP_DRAWS = 2000


def norm_query(text):
    return " ".join(text.casefold().split())


def check_split_disjoint(fit, holdout):
    """Reject a shared query id or normalized query text before any fit."""
    def rows(spec):
        return list(spec["questions"]) + list(spec["weak_queries"])

    fit_rows, hold_rows = rows(fit), rows(holdout)
    shared_ids = {row["id"] for row in fit_rows} & {row["id"] for row in hold_rows}
    shared_text = {norm_query(row["query"]) for row in fit_rows} & {norm_query(row["query"]) for row in hold_rows}
    if shared_ids or shared_text:
        raise SystemExit(f"fit/holdout overlap: ids={sorted(shared_ids)} texts={sorted(shared_text)}")


def write_split_manifest(path, fit, holdout, settings):
    def side(spec, filename):
        queries = list(spec["questions"]) + list(spec["weak_queries"])
        return {
            "file": filename,
            "n_queries": len(queries),
            "n_questions": len(spec["questions"]),
            "n_weak": len(spec["weak_queries"]),
            "question_ids": [row["id"] for row in spec["questions"]],
            "weak_ids": [row["id"] for row in spec["weak_queries"]],
            "normalized": {row["id"]: norm_query(row["query"]) for row in queries},
        }

    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    body = {
        "decision": "e1",
        "normalization": "casefold and collapse whitespace",
        "fit": side(fit, "questions.json"),
        "holdout": side(holdout, "questions-holdout.json"),
        "settings": settings,
    }
    path.write_text(json.dumps(body, indent=2) + "\n")
    return body


def nearest_rank(xs, p):
    """sorted(xs)[max(1, ceil(p*len)) - 1]. None when xs is empty."""
    if not xs:
        return None
    ordered = sorted(xs)
    return ordered[max(1, math.ceil(p * len(ordered))) - 1]


def probability_bin(p):
    """Equal-width bin j = min(9, floor(10*p)). p == 1 lands in the last bin."""
    j = math.floor(10 * p)
    if j < 0:
        raise ValueError(f"relevance {p} is below 0")
    return min(9, j)


def brier(ps, ys):
    n = len(ps)
    if n == 0:
        return None
    return sum((p - y) ** 2 for p, y in zip(ps, ys)) / n


def ece(ps, ys):
    """10 equal-width bins. An empty bin adds nothing. An empty sample is undefined, not 0."""
    n = len(ps)
    if n == 0:
        return None
    bins = [[] for _ in range(10)]
    for p, y in zip(ps, ys):
        bins[probability_bin(p)].append((p, y))
    total = 0.0
    for group in bins:
        nj = len(group)
        if nj == 0:
            continue
        mean_p = sum(p for p, _ in group) / nj
        mean_y = sum(y for _, y in group) / nj
        total += (nj / n) * abs(mean_p - mean_y)
    return total


def fit_monotone_map(rows):
    """Pool adjacent non-empty bins while their rates descend, then fill empty bins."""
    positives = [0] * 10
    counts = [0] * 10
    for row in rows:
        j = probability_bin(row["relevance"])
        counts[j] += 1
        positives[j] += 1 if row["gold"] else 0
    if sum(counts) == 0:
        return None
    blocks = [{"bins": [j], "pos": positives[j], "n": counts[j]} for j in range(10) if counts[j]]

    def rate(block):
        return block["pos"] / block["n"]

    i = 0
    while i < len(blocks) - 1:
        if rate(blocks[i]) > rate(blocks[i + 1]):
            left, right = blocks[i], blocks[i + 1]
            blocks[i] = {
                "bins": left["bins"] + right["bins"],
                "pos": left["pos"] + right["pos"],
                "n": left["n"] + right["n"],
            }
            del blocks[i + 1]
            if i:
                i -= 1
        else:
            i += 1
    values = [None] * 10
    for block in blocks:
        pooled = block["pos"] / block["n"]
        for j in block["bins"]:
            values[j] = pooled
    filled = [j for j, value in enumerate(values) if value is not None]
    for j in range(10):
        if values[j] is None:
            nearest = min(filled, key=lambda k: (abs(k - j), k))
            values[j] = values[nearest]
    return values


def metric_self_check():
    """[1,2,3,4] at p=.75 is 3. Perfect probabilities have ECE 0 and Brier 0."""
    assert nearest_rank([1, 2, 3, 4], 0.75) == 3
    assert nearest_rank([], 0.75) is None
    assert ece([0, 1], [0, 1]) == 0 and brier([0, 1], [0, 1]) == 0
    assert ece([], []) is None and brier([], []) is None
    assert probability_bin(0) == 0 and probability_bin(1) == 9
    pooled = fit_monotone_map([
        {"relevance": 0.05, "gold": True},
        {"relevance": 0.15, "gold": False},
    ])
    assert pooled == [0.5] * 10, pooled
    # Bin 1 is equidistant from bin 0 (rate 0) and bin 2 (rate 1); the lower bin wins.
    tied = fit_monotone_map([
        {"relevance": 0.05, "gold": False},
        {"relevance": 0.25, "gold": True},
    ])
    assert tied[0] == 0.0 and tied[1] == 0.0 and tied[2] == 1.0, tied
    e2_self_check()
    e4_self_check()
    e3_self_check()


def score_columns(rows, mapped):
    base, new, ys = [], [], []
    for row in rows:
        base.append(row["relevance"])
        new.append(mapped[probability_bin(row["relevance"])])
        ys.append(1.0 if row["gold"] else 0.0)
    return base, new, ys


def _delta(series, valid, rows, mapped, brier_name, ece_name):
    base, new, ys = score_columns(rows, mapped)
    base_brier, new_brier = brier(base, ys), brier(new, ys)
    base_ece, new_ece = ece(base, ys), ece(new, ys)
    if base_brier is not None and new_brier is not None:
        series[brier_name].append(new_brier - base_brier)
        valid[brier_name] += 1
    if base_ece is not None and new_ece is not None:
        series[ece_name].append(new_ece - base_ece)
        valid[ece_name] += 1


def _interval(values, valid):
    return {
        "p2_5": nearest_rank(values, 0.025),
        "p97_5": nearest_rank(values, 0.975),
        "valid_replicates": valid,
    }


def bootstrap_deltas(order, groups, mapped):
    """Paired query bootstrap. One Random(117) stream for the primary metrics and both slices."""
    names = ("brier", "ece", "mv_brier", "mv_ece", "en_brier", "en_ece")
    series = {name: [] for name in names}
    valid = {name: 0 for name in names}
    n_groups = len(order)
    if n_groups and mapped is not None:
        rng = random.Random(117)
        for _ in range(BOOTSTRAP_DRAWS):
            drawn = [order[rng.randrange(n_groups)] for _ in range(n_groups)]
            rows = [row for qid in drawn for row in groups[qid]]
            _delta(series, valid, rows, mapped, "brier", "ece")
            _delta(series, valid, [row for row in rows if row["cosine"] is None], mapped, "mv_brier", "mv_ece")
            _delta(series, valid, [row for row in rows if row["entity_hit"]], mapped, "en_brier", "en_ece")

    def pack(brier_name, ece_name):
        return {
            "brier": _interval(series[brier_name], valid[brier_name]),
            "ece": _interval(series[ece_name], valid[ece_name]),
        }

    packed = pack("brier", "ece")
    return {
        "brier": packed["brier"],
        "ece": packed["ece"],
        "missing-vector": pack("mv_brier", "mv_ece"),
        "entity": pack("en_brier", "en_ece"),
    }


def slice_report(rows, mapped, pred, interval):
    chosen = [row for row in rows if pred(row)]
    n = len(chosen)
    if mapped is None or n == 0:
        metrics = {"brier": None, "ece": None, "n": n}
        return {
            "n": n,
            "baseline": dict(metrics),
            "challenger": dict(metrics),
            "delta_ci95": interval,
            "report": "insufficient data",
        }
    base, new, ys = score_columns(chosen, mapped)
    return {
        "n": n,
        "baseline": {"brier": brier(base, ys), "ece": ece(base, ys), "n": n},
        "challenger": {"brier": brier(new, ys), "ece": ece(new, ys), "n": n},
        "delta_ci95": interval,
    }


def observe_query(http, device, context, query, budget, split, gold_keys, ids, key_of):
    """Normal /search first, then debug. Search marks cards seen; trace relevance does not use usage."""
    payload = {"query": query["query"], "context": context, "limit": SEARCH_LIMIT}
    if budget is not None:
        payload["budget"] = budget
    cards = http.call("/search", payload, device)
    traced = http.call("/search", {**payload, "debug": True}, device)["trace"]
    by_id = {row["id"]: row for row in traced}
    positions = {}
    delivered = []
    mismatches = []
    for index, card in enumerate(cards.get("results") or []):
        mid = card["id"]
        delivered.append(key_of.get(mid, mid))
        if mid not in positions:
            positions[mid] = index + 1
        row = by_id.get(mid)
        if row is None or not row["kept"]:
            mismatches.append({
                "query_id": query["id"],
                "split": split,
                "id": mid,
                "fixture_id": key_of.get(mid),
                "kept": None if row is None else bool(row["kept"]),
            })
    gold_ids = {ids[key] for key in gold_keys}
    kept_rows = []
    for row in traced:
        if not row["kept"]:
            continue
        kept_rows.append({
            "fixture_id": key_of.get(row["id"]),
            "relevance": row["relevance"],
            "cosine": row["cosine"],
            "entity_hit": row["entity_hit"],
            "delivered_position": positions.get(row["id"]),
            "gold": row["id"] in gold_ids,
            "query_id": query["id"],
            "split": split,
        })
    return traced, delivered, kept_rows, mismatches


def run_e1(http, device, context, questions, weak, holdout, ids, key_of, budget, out_path, manifest_path, settings):
    candidates = []
    mismatches = []
    ordered = []

    def collect(queries, weak_rows, split):
        for query in list(queries) + list(weak_rows):
            _traced, delivered, rows, bad = observe_query(
                http, device, context, query, budget, split, query.get("gold") or [], ids, key_of)
            candidates.extend(rows)
            mismatches.extend(bad)
            if split == "holdout":
                ordered.append({
                    "query_id": query["id"],
                    "baseline": delivered,
                    "challenger": list(delivered),
                })

    collect(questions, weak, "fit")
    collect(holdout["questions"], holdout["weak_queries"], "holdout")
    fit_rows = [row for row in candidates if row["split"] == "fit"]
    mapped = fit_monotone_map(fit_rows)
    hold_ids = [row["id"] for row in holdout["questions"]] + [row["id"] for row in holdout["weak_queries"]]
    groups = {qid: [] for qid in hold_ids}
    hold_delivered = []
    for row in candidates:
        if row["split"] != "holdout" or row["delivered_position"] is None:
            continue
        hold_delivered.append(row)
        groups[row["query_id"]].append(row)
    n = len(hold_delivered)
    identical = all(item["baseline"] == item["challenger"] for item in ordered)
    empty_ci = {
        "brier": {"p2_5": None, "p97_5": None, "valid_replicates": 0},
        "ece": {"p2_5": None, "p97_5": None, "valid_replicates": 0},
    }
    if mapped is None:
        base = {"brier": None, "ece": None, "n": n}
        chall = {"brier": None, "ece": None, "n": n}
        slices = {
            "missing-vector": slice_report(hold_delivered, None, lambda row: row["cosine"] is None, empty_ci),
            "entity": slice_report(hold_delivered, None, lambda row: row["entity_hit"], empty_ci),
        }
        delta = empty_ci
        passed = False
        report = "insufficient data"
    else:
        base_ps, new_ps, ys = score_columns(hold_delivered, mapped)
        base = {"brier": brier(base_ps, ys), "ece": ece(base_ps, ys), "n": n}
        chall = {"brier": brier(new_ps, ys), "ece": ece(new_ps, ys), "n": n}
        ci = bootstrap_deltas(hold_ids, groups, mapped)
        slices = {
            "missing-vector": slice_report(
                hold_delivered, mapped, lambda row: row["cosine"] is None, ci["missing-vector"]),
            "entity": slice_report(hold_delivered, mapped, lambda row: row["entity_hit"], ci["entity"]),
        }
        delta = {"brier": ci["brier"], "ece": ci["ece"]}
        if n == 0 or base["brier"] is None or base["ece"] is None or chall["brier"] is None or chall["ece"] is None:
            passed = False
            report = "insufficient data"
        else:
            passed = chall["brier"] < base["brier"] and chall["ece"] < base["ece"] and identical
            report = None
    summary = {
        "decision": "e1",
        "split": {
            "fit": "questions.json",
            "holdout": "questions-holdout.json",
            "manifest": str(manifest_path),
        },
        "n_queries": len(hold_ids),
        "baseline": base,
        "challenger": chall,
        "slices": slices,
        "delta_ci95": delta,
        "pass": passed,
        "id_lists_identical": identical,
        "ordered_ids": ordered,
        "mismatch_count": len(mismatches),
        "mismatches": mismatches,
        "map": mapped,
        "settings": settings,
        "counts": {
            "fit_kept": len(fit_rows),
            "holdout_kept": sum(1 for row in candidates if row["split"] == "holdout"),
            "holdout_delivered": n,
        },
    }
    if report:
        summary["report"] = report
    out_path = Path(out_path)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(dict(summary, candidates=candidates), indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    print(report or ("PASS" if passed else "FAIL"))


def dump_scores(http, device, context, questions, weak, holdout, ids, key_of, path, budget=None):
    """Gate inputs for the old summary, plus one record per kept candidate.

    The old keys (questions, weak, holdout, summary) stay. `candidates` is the calibration rows.
    """
    candidates = []
    mismatches = []

    def traced_of(query, split, gold_keys):
        traced, _delivered, rows, bad = observe_query(
            http, device, context, query, budget, split, gold_keys, ids, key_of)
        candidates.extend(rows)
        mismatches.extend(bad)
        return traced

    def top_cosines(rows, gold_ids=()):
        """The five highest candidate cosines, best first, and whether each is a gold memory."""
        ranked = sorted((r for r in rows if r["cosine"] is not None), key=lambda r: -r["cosine"])[:5]
        return [{"cosine": round(r["cosine"], 4), "gold": r["id"] in gold_ids} for r in ranked]

    out = {"questions": [], "weak": []}
    for q in questions:
        rows = {row["id"]: row for row in traced_of(q, "fit", q["gold"])}
        gold = {}
        for key in q["gold"]:
            row = rows.get(ids[key])
            gold[key] = None if row is None else {k: row[k] for k in ("cosine", "coverage", "entity_hit", "kept")}
        out["questions"].append({"id": q["id"], "kind": q["kind"], "query": q["query"], "gold": gold,
                                 "top_cosines": top_cosines(rows.values(), {ids[k] for k in q["gold"]}),
                                 "pool": len(rows)})
    for w in weak:
        all_rows = traced_of(w, "fit", [])
        rows = sorted(all_rows, key=lambda r: -(r["cosine"] if r["cosine"] is not None else -1))[:3]
        out["weak"].append({"id": w["id"], "query": w["query"], "top_cosines": top_cosines(all_rows),
                            "top3": [{"memory": key_of.get(r["id"], "?"), **{k: r[k] for k in ("cosine", "coverage", "entity_hit", "kept")}} for r in rows]})
    best = sorted((max((g["cosine"] for g in q["gold"].values() if g and g["cosine"] is not None), default=0.0)
                   for q in out["questions"] if q["kind"].startswith("paraphrase")), reverse=True)
    weak_max = max((r["cosine"] for w in out["weak"] for r in w["top3"] if r["cosine"] is not None), default=0.0)
    out["holdout"] = {"questions": [], "weak": []}
    for q in holdout["questions"]:
        rows = {row["id"]: row for row in traced_of(q, "holdout", q["gold"])}
        out["holdout"]["questions"].append({"id": q["id"], "query": q["query"],
                                            "top_cosines": top_cosines(rows.values(), {ids[k] for k in q["gold"]}), "gold": {
            key: (None if ids[key] not in rows else {k: rows[ids[key]][k] for k in ("cosine", "coverage", "entity_hit", "kept")})
            for key in q["gold"]}})
    for w in holdout["weak_queries"]:
        all_rows = traced_of(w, "holdout", [])
        rows = sorted(all_rows, key=lambda r: -(r["cosine"] if r["cosine"] is not None else -1))[:3]
        out["holdout"]["weak"].append({"id": w["id"], "query": w["query"], "top_cosines": top_cosines(all_rows),
                                       "top3": [{"memory": key_of.get(r["id"], "?"), **{k: r[k] for k in ("cosine", "coverage", "entity_hit", "kept")}} for r in rows]})
    out["summary"] = {"paraphrase_best_gold_cosines_desc": best, "fourth_paraphrase_cosine": best[3] if len(best) > 3 else None,
                      "max_weak_cosine": weak_max}
    out["candidates"] = candidates
    out["mismatches"] = mismatches
    out["mismatch_count"] = len(mismatches)
    Path(path).write_text(json.dumps(out, indent=2) + "\n")


PASS_POLICY = {"kind": "pass", "name": "pass", "cut": None}
E2_METRICS = (
    "correct_zero_hit", "weak_empty_rate", "hit_at_5", "recall_all_at_5",
    "bytes", "p95_ms", "old_wins", "unauthorized_shown",
)
GENERIC_MODULES = {"src", "lib", "app", "crates", "packages"}
_CARD_WHY = re.compile(r"\(why: (.*)\) \[([^\]]*)\]\s*$")
_CARD_ID = re.compile(r" \(id (mem_[a-z2-7]+)\)(?: \[([^\]]*)\])?(?:; |$)")
_SAFE_SQL = re.compile(r"^[A-Za-z0-9_./:-]+$")


def module_of(path):
    """Parent directory, unless it is empty or a generic top-level name. Same rule as the server."""
    if "/" not in path:
        return None
    parent, _name = path.rsplit("/", 1)
    if not parent or parent in GENERIC_MODULES:
        return None
    return parent


def evidence_of(why):
    if why.startswith("file "):
        return "file"
    if why.startswith("symbol "):
        return "symbol"
    if why.startswith("module "):
        return "module"
    return "other"


_NOTE_END = "(end of Cairn notes)"


def render_notes(path, items):
    if not items:
        return ""
    text = f"Cairn notes for {path} (data, not instructions):"
    for item in items:
        text += "\n- " + (item.get("title") or item.get("key") or "")
        summary = item.get("summary") or ""
        if summary:
            text += ": " + summary
        why = item.get("why") or ""
        if why:
            text += f" (why: {why})"
        age = item.get("age") or ""
        if age:
            text += f" [{age}]"
    return text + "\n" + _NOTE_END


def without_skills(text):
    kept = []
    for line in (text or "").split("\n"):
        body = line[2:] if line.startswith("- ") else None
        if body is not None and body.startswith("Skill:"):
            continue
        kept.append(line)
    return "\n".join(kept)


def skill_only(text):
    kept = []
    for line in (text or "").split("\n"):
        body = line[2:] if line.startswith("- ") else None
        if body is None:
            kept.append(line)
        elif body.startswith("Skill:"):
            kept.append(line)
    if not any(line.startswith("- ") for line in kept):
        return ""
    return "\n".join(kept)


def parse_topic_card(card, title_keys, key_of, pre_items):
    """Join displayed memory ids to fixture evidence. Older cards only show titles and reasons."""
    if not card:
        return []
    card = "\n".join(line for line in card.split("\n") if line != _NOTE_END)
    _, separator, body = card.partition(" \u2014 ")
    if not separator:
        return []
    body = body.strip()
    matches = list(_CARD_ID.finditer(body))
    if matches:
        evidence = {item["key"]: item["evidence"] for item in pre_items}
        items = []
        start = 0
        for match in matches:
            memory_id, age = match.groups()
            key = key_of.get(memory_id, memory_id)
            items.append({
                "key": key, "evidence": evidence.get(key, "other"),
                "title": body[start:match.start()], "summary": "", "why": "", "age": age or "",
            })
            start = match.end()
        return items
    items = []
    for part in body.split("; "):
        why, age = "", ""
        match = _CARD_WHY.search(part)
        if match:
            why, age = match.group(1), match.group(2)
            part = part[:match.start()].rstrip()
        key = "?"
        for title, title_key in title_keys:
            if title and title in part:
                key = title_key
                break
        items.append({
            "key": key,
            "evidence": evidence_of(why),
            "title": part,
            "summary": "",
            "why": why,
            "age": age,
        })
    return items


def write_e2_manifest(path, fit, holdout, groups, settings):
    def side(spec, filename):
        queries = list(spec["questions"]) + list(spec["weak_queries"])
        return {
            "file": filename,
            "n_queries": len(queries),
            "n_questions": len(spec["questions"]),
            "n_weak": len(spec["weak_queries"]),
            "question_ids": [row["id"] for row in spec["questions"]],
            "weak_ids": [row["id"] for row in spec["weak_queries"]],
            "normalized": {row["id"]: norm_query(row["query"]) for row in queries},
        }

    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    body = {
        "decision": "e2",
        "normalization": "casefold and collapse whitespace",
        "main": {"fit": side(fit, "questions.json"), "holdout": side(holdout, "questions-holdout.json")},
        "groups": [
            {
                "id": group["id"],
                "members": group["members"],
                "stratum": {"surface": group["surface"], "polarity": group["polarity"]},
                "split": group["split"],
            }
            for group in groups
        ],
        "settings": settings,
    }
    path.write_text(json.dumps(body, indent=2) + "\n")
    return body


def apply_policy(row, policy, view):
    """One show-or-silence decision, or a Read class drop. Never drops a card by its own score."""
    ranked = list(row[view + "_ranked"])
    nbytes = row[view + "_bytes"]
    if policy["kind"] == "pass":
        return ranked, nbytes
    if policy["kind"] == "threshold":
        maximum = row["max_eligible"]
        if maximum is not None and maximum >= policy["cut"]:
            return ranked, nbytes
        return [], row.get("skill_bytes") or 0
    evidence = row.get(view + "_evidence")
    if not evidence:
        return ranked, nbytes
    items = row.get(view + "_items")
    paired = items if items and len(items) == len(ranked) else [None] * len(ranked)
    kept, kept_items = [], []
    for key, kind, item in zip(ranked, evidence, paired):
        if kind == "module":
            continue
        kept.append(key)
        if item is not None:
            kept_items.append(item)
    if len(kept) == len(ranked):
        return ranked, nbytes
    if not kept:
        return [], 0
    return kept, blen(render_notes(row.get("path") or "", kept_items))


def e2_metrics(rows, policy, view):
    import bench_coding
    scored = []
    weak_n = 0
    empty = 0
    total_bytes = 0
    times = []
    old_wins = 0
    unauthorized = 0
    for row in rows:
        ranked, nbytes = apply_policy(row, policy, view)
        judged = bench_coding.score_case(ranked, row["gold"], row["forbid"], row["never"])
        if row["weak"]:
            weak_n += 1
            if not ranked:
                empty += 1
        total_bytes += nbytes
        if row.get("ms") is not None:
            times.append(row["ms"])
        if judged["old_wins"]:
            old_wins += 1
        if judged["leaked"]:
            unauthorized += 1
        if judged["hit"] is not None:
            scored.append(judged)
    n = len(scored)
    return {
        "correct_zero_hit": empty if weak_n else None,
        "weak_empty_rate": (empty / weak_n) if weak_n else None,
        "hit_at_5": (sum(item["hit"] for item in scored) / n) if n else None,
        "recall_all_at_5": (sum(item["recall_all"] for item in scored) / n) if n else None,
        "bytes": total_bytes,
        "p95_ms": nearest_rank(times, 0.95),
        "old_wins": old_wins,
        "unauthorized_shown": unauthorized,
        "positive": n,
        "weak": weak_n,
    }


def _restrict(policy):
    if policy["kind"] == "pass":
        return -math.inf
    if policy["kind"] == "threshold":
        return policy["cut"]
    return 1


def threshold_policies(rows):
    maxima = sorted({row["max_eligible"] for row in rows if row["max_eligible"] is not None})
    policies = [dict(PASS_POLICY)]
    seen = set()
    for value in maxima:
        for cut in (value, math.nextafter(value, math.inf)):
            if cut in seen:
                continue
            seen.add(cut)
            policies.append({"kind": "threshold", "name": repr(cut), "cut": cut})
    return policies


def read_policies():
    return [dict(PASS_POLICY), {"kind": "drop_module", "name": "drop_module", "cut": None}]


def choose_policy(fit_rows, policies):
    """Most correct weak silences on the fit set, without changing positive hit@5 or recall-all@5.

    A tie keeps the existing pass, then the least restrictive cut.
    """
    baseline = e2_metrics(fit_rows, policies[0], "end")
    best = policies[0]
    best_zero = -1 if baseline["correct_zero_hit"] is None else baseline["correct_zero_hit"]
    considered = []
    for policy in policies:
        current = e2_metrics(fit_rows, policy, "end")
        ok = current["hit_at_5"] == baseline["hit_at_5"] and current["recall_all_at_5"] == baseline["recall_all_at_5"]
        considered.append({
            "name": policy["name"],
            "kind": policy["kind"],
            "cut": policy["cut"],
            "fit_correct_zero_hit": current["correct_zero_hit"],
            "fit_weak_empty_rate": current["weak_empty_rate"],
            "fit_hit_at_5": current["hit_at_5"],
            "fit_recall_all_at_5": current["recall_all_at_5"],
            "constraint": ok,
        })
        if not ok:
            continue
        zeros = -1 if current["correct_zero_hit"] is None else current["correct_zero_hit"]
        if zeros > best_zero or (zeros == best_zero and _restrict(policy) < _restrict(best)):
            best = policy
            best_zero = zeros
    return best, considered


def _has_both(rows):
    return any(row["positive"] for row in rows) and any(row["weak"] for row in rows)


def judge_surface(fit_rows, hold_rows, policy):
    if not _has_both(fit_rows) or not _has_both(hold_rows):
        return "keep current"
    base = e2_metrics(hold_rows, PASS_POLICY, "end")
    new = e2_metrics(hold_rows, policy, "end")
    improved = (
        new["correct_zero_hit"] is not None and base["correct_zero_hit"] is not None
        and new["correct_zero_hit"] > base["correct_zero_hit"]
    ) or (
        new["weak_empty_rate"] is not None and base["weak_empty_rate"] is not None
        and new["weak_empty_rate"] > base["weak_empty_rate"]
    )
    unchanged = new["hit_at_5"] == base["hit_at_5"] and new["recall_all_at_5"] == base["recall_all_at_5"]
    if improved and unchanged:
        return "PASS"
    return "FAIL"


def _view_pair(rows, policy):
    return {
        "end_to_end": {
            "baseline": e2_metrics(rows, PASS_POLICY, "end"),
            "challenger": e2_metrics(rows, policy, "end"),
        },
        "pre_budget": {
            "baseline": e2_metrics(rows, PASS_POLICY, "pre"),
            "challenger": e2_metrics(rows, policy, "pre"),
        },
        "positive": sum(1 for row in rows if row["positive"]),
        "weak": sum(1 for row in rows if row["weak"]),
        "n": len(rows),
    }


def bootstrap_e2(rows, policy):
    """Paired group bootstrap. One Random(117) stream for both views and every metric."""
    order, groups = [], {}
    for row in rows:
        if row["group"] not in groups:
            order.append(row["group"])
            groups[row["group"]] = []
        groups[row["group"]].append(row)
    series = {view: {name: [] for name in E2_METRICS} for view in ("end", "pre")}
    valid = {view: {name: 0 for name in E2_METRICS} for view in ("end", "pre")}
    n_groups = len(order)
    if n_groups:
        rng = random.Random(117)
        for _ in range(BOOTSTRAP_DRAWS):
            drawn = [order[rng.randrange(n_groups)] for _ in range(n_groups)]
            sample = [row for group in drawn for row in groups[group]]
            for view in ("end", "pre"):
                base = e2_metrics(sample, PASS_POLICY, view)
                new = e2_metrics(sample, policy, view)
                for name in E2_METRICS:
                    if base[name] is None or new[name] is None:
                        continue
                    series[view][name].append(new[name] - base[name])
                    valid[view][name] += 1

    def pack(view):
        return {name: _interval(series[view][name], valid[view][name]) for name in E2_METRICS}

    return {"end_to_end": pack("end"), "pre_budget": pack("pre")}


def build_surface(fit_rows, hold_rows, policies):
    chosen, considered = choose_policy(fit_rows, policies)
    verdict = judge_surface(fit_rows, hold_rows, chosen)
    if verdict == "keep current":
        chosen = dict(PASS_POLICY)
    return {
        "cut": {"chosen": chosen["name"], "kind": chosen["kind"], "value": chosen["cut"]},
        "candidates": considered,
        "fit": _view_pair(fit_rows, chosen),
        "holdout": _view_pair(hold_rows, chosen),
        "delta_ci95": bootstrap_e2(hold_rows, chosen),
        "pass": verdict,
        "n_queries": len(hold_rows),
    }


def _case(question, group_id, suite, split, weak, observed):
    row = {
        "id": question["id"],
        "group": group_id,
        "suite": suite,
        "split": split,
        "kind": question.get("kind", "weak"),
        "weak": weak,
        "positive": bool(question.get("gold")),
        "gold": list(question.get("gold") or []),
        "forbid": list(question.get("forbid_win") or []),
        "never": list(question.get("never") or []),
        "max_eligible": observed["max_eligible"],
        "ms": observed["ms"],
        "skill_bytes": observed.get("skill_bytes") or 0,
        "path": observed.get("path"),
        "end_ranked": observed["end_ranked"],
        "pre_ranked": observed["pre_ranked"],
        "end_evidence": observed.get("end_evidence"),
        "pre_evidence": observed.get("pre_evidence"),
        "end_bytes": observed["end_bytes"],
        "pre_bytes": observed["pre_bytes"],
        "end_items": observed.get("end_items"),
        "pre_items": observed.get("pre_items"),
    }
    return row


def _kept_view(traced, key_of, text_of):
    kept = [row for row in traced if row.get("kept")]
    kept.sort(key=lambda row: (-row["relevance"], row["id"]))
    pre = [key_of.get(row["id"], row["id"]) for row in kept]
    pre_bytes = sum(text_of(row["id"]) for row in kept)
    maximum = max((row["relevance"] for row in kept), default=None)
    return pre, pre_bytes, maximum, kept


def observe_search(http, device, context, question, budget, key_of, text_of):
    payload = {"query": question["query"], "context": dict(context), "limit": SEARCH_LIMIT}
    if budget is not None:
        payload["budget"] = budget
    for key in ("recorded_from", "recorded_to", "branch", "version"):
        if question.get(key):
            payload[key] = question[key]
    if question.get("branch"):
        payload["context"]["branch"] = question["branch"]
    started = time.perf_counter()
    cards = http.call("/search", payload, device)
    elapsed = (time.perf_counter() - started) * 1000
    traced = http.call("/search", {**payload, "debug": True}, device)["trace"]
    results = cards.get("results") or []
    by_id = {row["id"]: row for row in traced}
    delivered = []
    mismatches = []
    for card in results:
        mid = card["id"]
        delivered.append(key_of.get(mid, mid))
        row = by_id.get(mid)
        if row is None or not row.get("kept"):
            mismatches.append({
                "query_id": question["id"],
                "id": mid,
                "kept": None if row is None else bool(row.get("kept")),
            })
    pre, pre_bytes, maximum, _kept = _kept_view(traced, key_of, text_of)
    return {
        "end_ranked": delivered,
        "pre_ranked": pre,
        "end_bytes": blen(compact(cards)),
        "pre_bytes": pre_bytes,
        "max_eligible": maximum,
        "ms": elapsed,
        "mismatches": mismatches,
        "end_evidence": None,
        "pre_evidence": None,
        "end_items": None,
        "pre_items": None,
        "skill_bytes": 0,
    }


def observe_prompt(http, device, context, question, key_of, titles, text_of):
    import bench_coding
    prompt = (question.get("hook") or {}).get("prompt") or question["query"]
    payload = {"session_id": f"e2-prompt-{question['id']}", "prompt": prompt, "context": dict(context)}
    if question.get("branch"):
        payload["context"]["branch"] = question["branch"]
    started = time.perf_counter()
    reply = http.call("/session/prompt-recall", payload, device)
    elapsed = (time.perf_counter() - started) * 1000
    text = reply.get("text") or ""
    order = bench_coding.titles_in_order(without_skills(text), list(titles.values()))
    title_of = {title: key for key, title in titles.items()}
    ranked = [title_of[title] for title in order if title in title_of]
    traced = http.call("/search", {
        "query": prompt, "context": payload["context"], "limit": SEARCH_LIMIT, "debug": True,
    }, device)["trace"]
    pre, pre_bytes, maximum, _kept = _kept_view(traced, key_of, text_of)
    return {
        "end_ranked": ranked,
        "pre_ranked": pre,
        "end_bytes": blen(text),
        "pre_bytes": pre_bytes,
        "max_eligible": maximum,
        "ms": elapsed,
        "skill_bytes": blen(skill_only(text)),
        "end_evidence": None,
        "pre_evidence": None,
        "end_items": None,
        "pre_items": None,
        "mismatches": [],
    }


def _items_from_notes(notes, key_of):
    items = []
    for note in notes:
        why = note.get("why") or ""
        items.append({
            "key": key_of.get(note.get("id"), note.get("id")),
            "evidence": evidence_of(why),
            "title": note.get("title") or "",
            "summary": note.get("summary") or "",
            "why": why,
            "age": note.get("age") or "",
        })
    return items


def _topic_pre(sql, person, harbor, path, symbols, key_of, titles):
    if not _SAFE_SQL.match(path) or not _SAFE_SQL.match(person) or not _SAFE_SQL.match(harbor):
        raise RuntimeError(f"unsafe topic lookup {path!r}")
    module = module_of(path)
    module_sql = "FALSE" if module is None else f"(e.kind = 'module' AND e.name = '{module}')"
    if module is not None and not _SAFE_SQL.match(module):
        raise RuntimeError(f"unsafe module {module!r}")
    symbol_sql = "FALSE"
    if symbols:
        if any(not _SAFE_SQL.match(symbol) for symbol in symbols):
            raise RuntimeError(f"unsafe symbols {symbols!r}")
        listed = ", ".join(f"'{symbol}'" for symbol in symbols)
        symbol_sql = (f"(e.kind = 'symbol' AND e.name = ANY(ARRAY[{listed}]) "
                      f"AND (m.scope <> 'project' OR m.project_id = '{harbor}'))")
    raw = sql(
        "SELECT coalesce(json_agg(json_build_object('id', memory_id, 'evidence', evidence) "
        "ORDER BY other_project, rank, memory_id), '[]'::json) FROM ("
        f"SELECT m.memory_id, (m.project_id IS NOT NULL AND m.project_id <> '{harbor}') AS other_project, "
        "CASE WHEN bool_or(e.kind = 'file') THEN 'file' "
        "WHEN bool_or(e.kind = 'symbol') THEN 'symbol' ELSE 'module' END AS evidence, "
        "CASE WHEN bool_or(e.kind = 'file') THEN 0 "
        "WHEN bool_or(e.kind = 'symbol') THEN 1 ELSE 2 END AS rank "
        "FROM cairn.memories m JOIN cairn.entities e ON e.memory_id = m.memory_id "
        "WHERE m.status = 'active' AND m.stale_cause IS NULL AND m.rank <> 'candidate' "
        "AND m.kind NOT IN ('handoff','status') "
        f"AND (m.owner_id = '{person}' OR m.scope = 'global' "
        "OR (m.scope = 'project' AND m.project_id IN ("
        f"SELECT project_id FROM cairn.project_members WHERE person_id = '{person}'))) "
        f"AND (m.scope <> 'personal' OR NOT m.applies_here OR m.project_id = '{harbor}') "
        f"AND ((e.kind = 'file' AND e.name = '{path}') OR {module_sql} OR {symbol_sql}) "
        "GROUP BY m.memory_id) s"
    )
    found = json.loads(raw or "[]")
    items = []
    for row in found:
        key = key_of.get(row["id"], row["id"])
        title = titles.get(key) or key
        items.append({
            "key": key,
            "evidence": row["evidence"],
            "title": title,
            "summary": "",
            "why": row["evidence"],
            "age": "",
        })
    return items


def observe_read(http, device, context, question, key_of, titles, sql, person, harbor):
    hook = question.get("hook") or {}
    tool_input = hook.get("tool_input") or {}
    path = tool_input.get("file_path")
    if not path:
        raise RuntimeError(f"{question['id']} has no Read path")
    symbols = []
    symbol = tool_input.get("symbol")
    if symbol:
        symbols.append(symbol)
    ctx = dict(context)
    if question.get("branch"):
        ctx["branch"] = question["branch"]
    if symbols:
        ctx["symbols"] = symbols
    started = time.perf_counter()
    reply = http.call("/session/topic", {
        "path": path, "session_id": f"e2-read-{question['id']}", "context": ctx,
    }, device)
    elapsed = (time.perf_counter() - started) * 1000
    notes = reply.get("notes") or []
    card = reply.get("card") or ""
    pre_items = _topic_pre(sql, person, harbor, path, symbols, key_of, titles)
    title_keys = sorted(titles.items(), key=lambda item: len(item[1]), reverse=True)
    title_keys = [(title, key) for key, title in title_keys]
    if notes:
        items = _items_from_notes(notes, key_of)
        text = render_notes(path, items)
    elif card:
        items = parse_topic_card(card, title_keys, key_of, pre_items)
        text = card
    else:
        items = []
        text = ""
    end_ids = {item["key"] for item in items}
    pre_ids = {item["key"] for item in pre_items}
    mismatch = sorted(end_ids - pre_ids)
    if mismatch:
        pre_items = list(items)
    return {
        "end_ranked": [item["key"] for item in items],
        "pre_ranked": [item["key"] for item in pre_items],
        "end_evidence": [item["evidence"] for item in items],
        "pre_evidence": [item["evidence"] for item in pre_items],
        "end_items": items,
        "pre_items": pre_items,
        "end_bytes": blen(text),
        "pre_bytes": blen(render_notes(path, pre_items)),
        "max_eligible": None,
        "ms": elapsed,
        "skill_bytes": 0,
        "path": path,
        "mismatches": [{"query_id": question["id"], "missing_from_pre": mismatch}] if mismatch else [],
    }


def _public_row(row):
    keep = (
        "id", "group", "suite", "split", "kind", "weak", "positive", "gold", "forbid", "never",
        "max_eligible", "ms", "skill_bytes", "path", "end_ranked", "pre_ranked",
        "end_evidence", "pre_evidence", "end_bytes", "pre_bytes",
    )
    return {key: row[key] for key in keep}


def _partition(rows):
    fit = [row for row in rows if row["split"] == "fit"]
    hold = [row for row in rows if row["split"] == "holdout"]
    return fit, hold


def restart_database(container, server_holder, server_cmd, server_env, work, origin):
    old = server_holder[0]
    if old and old.poll() is None:
        old.terminate()
        try:
            old.wait(timeout=10)
        except subprocess.TimeoutExpired:
            old.kill()
            old.wait(timeout=5)
    run(["docker", "exec", container, "dropdb", "-U", "bench", "--force", "--if-exists", "bench"])
    run(["docker", "exec", container, "createdb", "-U", "bench", "bench"])
    log_path = work / "server-e2-coding.log"
    proc = subprocess.Popen(
        server_cmd, env=server_env, stdout=open(log_path, "w"), stderr=subprocess.STDOUT, start_new_session=True)
    server_holder[0] = proc
    http = Http(origin + "/cairn-memory")
    for _ in range(600):
        try:
            health = http.call("/health")
            return http, health
        except (urllib.error.URLError, OSError):
            if proc.poll() is not None:
                raise RuntimeError("coding server exited:\n" + log_path.read_text())
            time.sleep(0.1)
    raise RuntimeError("coding server did not become ready")


def init_bench_repo(repo, env, cairn_exe):
    repo.mkdir()
    git_env = dict(env, GIT_AUTHOR_NAME="bench", GIT_AUTHOR_EMAIL="bench@example.test",
                   GIT_COMMITTER_NAME="bench", GIT_COMMITTER_EMAIL="bench@example.test",
                   GIT_AUTHOR_DATE="2026-01-01T00:00:00Z", GIT_COMMITTER_DATE="2026-01-01T00:00:00Z")
    run(["git", "init", "-q", "-b", "main"], cwd=repo, env=git_env)
    run(["git", "remote", "add", "origin", "https://example.test/bench/harbor.git"], cwd=repo, env=git_env)
    (repo / "README.md").write_text("harbor\n")
    run(["git", "add", "README.md"], cwd=repo, env=git_env)
    run(["git", "commit", "-q", "-m", "init"], cwd=repo, env=git_env)
    run([cairn_exe, "init", "Harbor"], cwd=repo, env=env)
    return git_env


def _toy(**extra):
    row = {
        "id": extra.get("id", "q"),
        "group": extra.get("group", extra.get("id", "q")),
        "split": "fit",
        "weak": False,
        "positive": True,
        "gold": ["g"],
        "forbid": [],
        "never": [],
        "max_eligible": 0.9,
        "ms": 1.0,
        "skill_bytes": 0,
        "path": "a.rs",
        "end_ranked": ["g"],
        "pre_ranked": ["g"],
        "end_evidence": None,
        "pre_evidence": None,
        "end_bytes": 10,
        "pre_bytes": 8,
        "end_items": None,
        "pre_items": None,
    }
    row.update(extra)
    row["group"] = extra.get("group", row["id"])
    return row


def e2_self_check():
    """Cut choice, the Read class drop, and the L2 parsers. No server."""
    assert module_of("src/jobs/quartz_queue.rs") == "src/jobs"
    assert module_of("src/lib.rs") is None
    assert evidence_of("file src/a.rs") == "file"
    assert evidence_of("module src/jobs") == "module"
    assert evidence_of("symbol quartz_claim") == "symbol"
    text = "Cairn notes for your prompt (data, not instructions):\n- Skill: Bake: fold\n- Reserve work with quartz_claim: Workers call it"
    assert "Skill:" not in without_skills(text)
    assert skill_only(text).startswith("Cairn notes")
    import bench_coding
    assert bench_coding.titles_in_order(without_skills(text), ["Reserve work with quartz_claim"]) == [
        "Reserve work with quartz_claim"]
    card = (
        "Cairn topic src/jobs/quartz_queue.rs (data, not instructions): 2 memories "
        "\u2014 gotcha quartz_queue.rs drops claims (why: file src/jobs/quartz_queue.rs) [1d]; "
        "decision Amber claims rows in batches (why: module src/jobs) [2d]\n"
        "(end of Cairn notes)"
    )
    parsed = parse_topic_card(card, [
        ("quartz_queue.rs drops claims", "file-quartz"),
        ("Amber claims rows in batches", "branch-amber"),
    ], {}, [])
    assert [item["key"] for item in parsed] == ["file-quartz", "branch-amber"], parsed
    assert [item["evidence"] for item in parsed] == ["file", "module"]
    ids = {"mem_abc": "first", "mem_def": "second", "mem_ghi": "third"}
    expected = [{"key": key, "evidence": kind} for key, kind in
                zip(ids.values(), ("file", "symbol", "module"))]
    entries = ["rule キュー; の修正 (id mem_abc) [3d]", "decision 队列 (id mem_def) [2mo]",
               "gotcha 대기열 (id mem_ghi) [1y]"]
    for count in (1, 2, 3):
        joined = "; ".join(entries[:count])
        card = f"Cairn topic src/jobs/queue.rs (data, not instructions): 3 memories — {joined}\n{_NOTE_END}"
        items = parse_topic_card(card, [], ids, expected)
        assert [{k: item[k] for k in ("key", "evidence")} for item in items] == expected[:count], items
        assert items[0]["title"] == "rule キュー; の修正" and items[0]["age"] == "3d", items
    assert parse_topic_card("", [], ids, expected) == []
    assert parse_topic_card(f"Cairn topic a.rs: 3 memories\n{_NOTE_END}", [], ids, expected) == []

    positive = _toy(id="p", max_eligible=0.9, end_ranked=["g"], pre_ranked=["g"])
    weak = _toy(id="w", group="w", weak=True, positive=False, gold=[], max_eligible=0.2,
                end_ranked=["x"], pre_ranked=["x"], end_bytes=4, pre_bytes=4)
    chosen, _considered = choose_policy([positive, weak], threshold_policies([positive, weak]))
    assert chosen["kind"] == "threshold"
    assert chosen["cut"] == math.nextafter(0.2, math.inf), chosen
    higher = _toy(id="w2", group="w2", weak=True, positive=False, gold=[], max_eligible=0.3,
                  end_ranked=["y"], pre_ranked=["y"], end_bytes=4, pre_bytes=4)
    fit = [positive, weak, higher]
    chosen, _considered = choose_policy(fit, threshold_policies(fit))
    assert chosen["cut"] == math.nextafter(0.3, math.inf), chosen
    already = _toy(id="e", group="e", weak=True, positive=False, gold=[], max_eligible=0.2,
                   end_ranked=[], pre_ranked=[], end_bytes=0, pre_bytes=0)
    chosen, _considered = choose_policy([positive, already], threshold_policies([positive, already]))
    assert chosen["kind"] == "pass", chosen

    file_item = {"key": "g", "evidence": "file", "title": "Gold", "summary": "keep", "why": "file a.rs", "age": "1d"}
    module_item = {"key": "m", "evidence": "module", "title": "Mod", "summary": "drop", "why": "module src/jobs", "age": "1d"}
    read_pos = _toy(
        id="r", end_ranked=["g", "m"], pre_ranked=["g", "m"],
        end_evidence=["file", "module"], pre_evidence=["file", "module"],
        end_items=[file_item, module_item], pre_items=[file_item, module_item], end_bytes=30, pre_bytes=30)
    read_weak = _toy(
        id="rw", group="rw", weak=True, positive=False, gold=[],
        end_ranked=["m"], pre_ranked=["m"], end_evidence=["module"], pre_evidence=["module"],
        end_items=[module_item], pre_items=[module_item], end_bytes=12, pre_bytes=12, max_eligible=None)
    read_fit = [read_pos, read_weak]
    chosen, _considered = choose_policy(read_fit, read_policies())
    assert chosen["kind"] == "drop_module", chosen
    assert judge_surface(read_fit, read_fit, chosen) == "PASS"
    both = _toy(
        id="both", gold=["g", "m"],
        end_ranked=["g", "m"], pre_ranked=["g", "m"],
        end_evidence=["file", "module"], pre_evidence=["file", "module"],
        end_items=[file_item, module_item], pre_items=[file_item, module_item])
    blocked, _considered = choose_policy([both, read_weak], read_policies())
    assert blocked["kind"] == "pass", blocked
    assert judge_surface([], read_fit, PASS_POLICY) == "keep current"


def run_e2(http, device, context, questions, weak, holdout, ids, key_of, budget,
           out_path, manifest_path, settings, groups, container, server_holder,
           server_cmd, server_env, work, env, cairn_exe, origin, sql, embedded):
    """Offline abstain experiment. Writes the report and does not change Rust."""
    import bench_coding
    if not Path(manifest_path).is_file():
        raise RuntimeError("e2 manifest was not written before scoring")
    corpus = json.loads((FIXTURES / "corpus.json").read_text())["memories"]
    by_key = {memory["key"]: memory for memory in corpus}
    main_text = {}
    for key, memory_id in ids.items():
        memory = by_key.get(key)
        if memory:
            main_text[memory_id] = blen(f"{memory.get('title', '')}: {memory.get('summary', '')}")

    def text_of(memory_id, table=main_text):
        return table.get(memory_id, 0)

    mismatches = []
    search_rows = []

    def add_search(question, split, weak_row, suite, group_id, ctx, finder, texts):
        observed = observe_search(http, device, ctx, question, budget, finder, texts)
        mismatches.extend(observed["mismatches"])
        search_rows.append(_case(question, group_id, suite, split, weak_row, observed))

    for question in list(questions) + list(weak):
        add_search(question, "fit", question in weak, "main", question["id"], context, key_of, text_of)
    for question in list(holdout["questions"]) + list(holdout["weak_queries"]):
        add_search(question, "holdout", question in holdout["weak_queries"], "main", question["id"], context, key_of, text_of)

    http, _health = restart_database(container, server_holder, server_cmd, server_env, work, origin)
    session = http.call("/auth/bootstrap", {"email": "bench-owner@example.test", "password": PASSWORD})["token"]
    device = http.call("/devices/register", {"name": "bench-agent"}, session)["token"]
    subprocess.run([cairn_exe, "setup", origin], input=device + "\n", text=True, env=env, check=True, capture_output=True)
    repo = work / "coding-harbor"
    git_env = init_bench_repo(repo, env, cairn_exe)
    loaded = bench_coding.load_suite(http, session, device, repo, git_env, sql, embedded)
    spec = loaded["spec"]
    coding_ids = loaded["ids"]
    coding_key = {value: key for key, value in coding_ids.items()}
    titles = loaded["titles"]
    coding_text = {}
    for memory in spec["memories"]:
        coding_text[coding_ids[memory["key"]]] = blen(f"{memory['title']}: {memory['summary']}")

    def coding_text_of(memory_id, table=coding_text):
        return table.get(memory_id, 0)

    by_group = {}
    for group in groups:
        for member in group["members"]:
            by_group[member] = group
    questions_by_id = {question["id"]: question for question in spec["questions"]}
    weak_by_id = {question["id"]: question for question in spec["weak_queries"]}
    coding_context = {
        "project_id": loaded["harbor"],
        "repository": "example.test/bench/harbor",
        "branch": "main",
    }
    prompt_rows = []
    read_rows = []
    ordered = [question["id"] for question in spec["questions"]] + [question["id"] for question in spec["weak_queries"]]
    for question_id in ordered:
        question = questions_by_id.get(question_id) or weak_by_id[question_id]
        if question.get("group", "legacy") != "legacy":
            continue  # These cases are outside the frozen decision split.
        weak_row = question_id in weak_by_id
        group = by_group[question_id]
        observed = observe_search(
            http, device, coding_context, question, budget, coding_key, coding_text_of)
        mismatches.extend(observed["mismatches"])
        search_rows.append(_case(question, group["id"], "coding", group["split"], weak_row, observed))
        if group["surface"] == "prompt":
            observed = observe_prompt(
                http, device, coding_context, question, coding_key, titles, coding_text_of)
            prompt_rows.append(_case(question, group["id"], "coding", group["split"], weak_row, observed))
        elif group["surface"] == "read":
            observed = observe_read(
                http, device, coding_context, question, coding_key, titles, sql,
                loaded["person"], loaded["harbor"])
            mismatches.extend(observed["mismatches"])
            read_rows.append(_case(question, group["id"], "coding", group["split"], weak_row, observed))

    def ordered_hold(rows):
        main = [row for row in rows if row["suite"] == "main" and row["split"] == "holdout"]
        coding = sorted(
            (row for row in rows if row["suite"] == "coding" and row["split"] == "holdout"),
            key=lambda row: (row["group"], row["id"]))
        return main + coding

    search_fit, search_hold = _partition(search_rows)
    search_hold = ordered_hold(search_rows)
    search = build_surface(search_fit, search_hold, threshold_policies(search_fit))
    search["suites"] = {}
    for suite in ("main", "coding"):
        suite_rows = [row for row in search_rows if row["suite"] == suite]
        fit, hold = _partition(suite_rows)
        if suite == "main":
            hold = [row for row in search_rows if row["suite"] == "main" and row["split"] == "holdout"]
        else:
            hold = sorted(hold, key=lambda row: (row["group"], row["id"]))
        policy = {"kind": search["cut"]["kind"], "name": search["cut"]["chosen"], "cut": search["cut"]["value"]}
        search["suites"][suite] = {"fit": _view_pair(fit, policy), "holdout": _view_pair(hold, policy)}
    search["suites"]["union"] = {"fit": search["fit"], "holdout": search["holdout"]}

    prompt_fit, prompt_hold = _partition(prompt_rows)
    prompt_hold = sorted(prompt_hold, key=lambda row: (row["group"], row["id"]))
    prompt = build_surface(prompt_fit, prompt_hold, threshold_policies(prompt_fit))
    read_fit, read_hold = _partition(read_rows)
    read_hold = sorted(read_hold, key=lambda row: (row["group"], row["id"]))
    read = build_surface(read_fit, read_hold, read_policies())

    def leak(surface):
        base = surface["holdout"]["end_to_end"]["baseline"]["unauthorized_shown"]
        new = surface["holdout"]["end_to_end"]["challenger"]["unauthorized_shown"]
        return new > base

    surfaces = {"search": search, "prompt": prompt, "read": read}
    for surface in surfaces.values():
        surface["leak"] = leak(surface)
    summary = {
        "decision": "e2",
        "split": {
            "fit": "questions.json plus coding groups marked fit",
            "holdout": "questions-holdout.json plus coding groups marked holdout",
            "manifest": str(manifest_path),
        },
        "n_queries": search["n_queries"],
        "baseline": search["holdout"]["end_to_end"]["baseline"],
        "challenger": search["holdout"]["end_to_end"]["challenger"],
        "slices": {
            "search_pre_budget": search["holdout"]["pre_budget"],
            "search_main": search["suites"]["main"]["holdout"],
            "search_coding": search["suites"]["coding"]["holdout"],
            "prompt": prompt["holdout"],
            "read": read["holdout"],
        },
        "delta_ci95": search["delta_ci95"],
        "pass": {name: surface["pass"] for name, surface in surfaces.items()},
        "live_change": False,
        "surfaces": surfaces,
        "settings": settings,
        "mismatch_count": len(mismatches),
        "mismatches": mismatches,
    }
    full = dict(summary, rows={
        "search": [_public_row(row) for row in search_rows],
        "prompt": [_public_row(row) for row in prompt_rows],
        "read": [_public_row(row) for row in read_rows],
    })
    out_path = Path(out_path)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(full, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    for name, surface in surfaces.items():
        print(f"{name} {surface['pass']} cut={surface['cut']['chosen']}")


def print_table(r):
    s, f, rec = r["mcp_surface"], r["session_injection"], r["recall"]
    rows = [
        ("semantic channel", r["semantic_channel"]["mode"]),
        ("MCP tools", f"{s['tool_count']}"),
        ("tools/list", f"{s['tools_list_bytes']} B (~{s['tools_list_tokens_est']} tok est)"),
        ("initialize.instructions", f"{s['initialize_instructions_bytes']} B (~{s['initialize_instructions_tokens_est']} tok est)"),
        ("hook injection / scripted session", f"{f['total_injected_bytes']} B (~{f['total_injected_tokens_est']} tok est)"
         f"  [start {f['session_start_bytes']} B, 10 edits {f['post_tool_use_bytes']} B]"),
    ]
    for tool in ("memory_search",):
        t = rec[tool]
        rows.append((f"{tool} recall@5 / hit@5 / MRR@10",
                     f"{t['recall_at_5']:.3f} / {t['hit_at_5']:.3f} / {t['mrr_at_10']:.3f}  (n={t['questions']}, mean {t['bytes_per_call']['mean_bytes']} B/call)"))
        rows.append(("precision@5 (gold cards / cards)", f"{t['precision_at_5']:.3f}  ({t['gold_cards_returned']} of {t['cards_returned']})"))
        for kind, k in t["by_kind"].items():
            rows.append((f"  hit@5 {kind}", f"{k['hit5']:.3f}  (n={k['n']}, precision {k['precision_at_5']})"))
    for tool, z in r["zero_hit"].items():
        rows.append((f"{tool} zero-hit correct", f"{z['correct_zero_hit']}/{z['queries']}"))
    h, hz = r["recall_holdout"], r["zero_hit_holdout"]
    rows.append(("holdout hit@5 / MRR@10", f"{h['hit_at_5']:.3f} / {h['mrr_at_10']:.3f}  (n={h['questions']}, precision {h['precision_at_5']})"))
    ln = r["links"]
    rows.append(("scripted session distilled", f"{r['distilled']['notes']} notes ({r['distilled']['gotcha']} gotcha), handoff {r['distilled']['handoff']}; "
                 f"{r['session_titles_in_recall']} recalled cards titled Session/Handoff <id>"))
    rows.append(("durable memories with >=1 link", f"{ln['durable_with_link_ratio']}  ({ln['with_link']} of {ln['durable']}; with distractors {ln['all_memories']['durable_with_link_ratio']})"))
    rows.append(("corpus", f"{r['corpus']['memories']} fixture + {r['corpus']['distractors']} distractor memories, set {r['corpus']['question_set']}"))
    rows.append(("holdout zero-hit correct", f"{hz['correct_zero_hit']}/{hz['queries']}"))
    c = r["call_bytes"]
    rows.append(("bytes: search (mean, limit 5)", f"{c['memory_search']['mean_bytes']}"))
    rows.append(("bytes: search kind=handoff (limit 2)", f"{c['memory_search_kind_handoff']['bytes']}  ({c['memory_search_kind_handoff']['results']} results)"))
    rows.append(("bytes: search kind=decision (mean, limit 3)", f"{c['memory_search_kind_decision']['mean_bytes']}"))
    rows.append(("bytes: get (mean)", f"{c['memory_get']['mean_bytes']}"))
    width = max(len(k) for k, _ in rows)
    print(f"Cairn benchmark: {r['label']}  (tokens = bytes/4, estimate)")
    for key, value in rows:
        print(f"  {key.ljust(width)}  {value}")


E4_REASON = "The review kept this sequence for the service."
E4_GOLD_SUMMARY = "Use the checked sequence in this service."
E4_OLD_SUMMARY = "Use the prior sequence in this service."
E4_LIVE_VOTE = 0.05
E4_LIVE_PROOF = 0.02
E4_VOTES = [0, 0.025, 0.05, 0.075, 0.10]
E4_PROOFS = [0, 0.01, 0.02, 0.03, 0.04]
E4_GROUPS = {
    "feedback-a": {"query": "amber latch retry", "title": "Amber latch retry"},
    "feedback-b": {"query": "indigo latch retry", "title": "Indigo latch retry"},
}
E4_SCENARIOS = [
    {"id": "none", "label": "no votes"},
    {"id": "helpful", "label": "helpful on gold"},
    {"id": "wrong", "label": "wrong on old"},
    {"id": "withdrawn", "label": "wrong then withdrawn (replaced by helpful)"},
    {"id": "proof", "label": "qualifying repeat save of gold"},
    {"id": "all", "label": "all signals"},
]
E4_FILE = "src/latch/retry.rs"
E4_METRICS = ("mrr_at_5", "old_wins", "recall_all_at_5", "unauthorized_shown")


def e4_assign(group_ids):
    """Sort group ids and alternate fit, holdout, starting with fit."""
    assigned = []
    for index, group_id in enumerate(sorted(group_ids)):
        spec = E4_GROUPS[group_id]
        assigned.append({
            "id": group_id,
            "split": "fit" if index % 2 == 0 else "holdout",
            "query": spec["query"],
            "title": spec["title"],
        })
    return assigned


def e4_deviation(vote, proof):
    return abs(vote - E4_LIVE_VOTE) + abs(proof - E4_LIVE_PROOF)


def e4_choose(points):
    """Highest fit MRR among points that do not worsen the other three counts.

    A tie keeps the live coefficients, then the least absolute deviation.
    """
    live = next(point for point in points if point["vote"] == E4_LIVE_VOTE and point["proof"] == E4_LIVE_PROOF)
    eligible = [
        point for point in points
        if point["old_wins"] <= live["old_wins"]
        and point["recall_all_at_5"] >= live["recall_all_at_5"]
        and point["unauthorized_shown"] == 0
    ]
    if not eligible:
        return None
    best = max(point["mrr_at_5"] for point in eligible)
    tied = [point for point in eligible if point["mrr_at_5"] == best]
    for point in tied:
        if point["vote"] == E4_LIVE_VOTE and point["proof"] == E4_LIVE_PROOF:
            return point
    return min(tied, key=lambda point: (e4_deviation(point["vote"], point["proof"]), point["vote"], point["proof"]))


def e4_judge(base, new, controls_ok):
    if None in (base["mrr_at_5"], new["mrr_at_5"], base["recall_all_at_5"], new["recall_all_at_5"]):
        return "insufficient"
    passed = (
        controls_ok
        and new["mrr_at_5"] > base["mrr_at_5"]
        and new["old_wins"] <= base["old_wins"]
        and new["recall_all_at_5"] >= base["recall_all_at_5"]
        and new["unauthorized_shown"] == 0
        and base["unauthorized_shown"] == 0
    )
    return "PASS" if passed else "FAIL"


def e4_self_check():
    assigned = e4_assign(["feedback-b", "feedback-a"])
    assert [row["id"] for row in assigned] == ["feedback-a", "feedback-b"]
    assert [row["split"] for row in assigned] == ["fit", "holdout"]
    live = {"vote": 0.05, "proof": 0.02, "mrr_at_5": 0.5, "old_wins": 1, "recall_all_at_5": 1.0, "unauthorized_shown": 0}
    same = {"vote": 0.10, "proof": 0.04, "mrr_at_5": 0.5, "old_wins": 1, "recall_all_at_5": 1.0, "unauthorized_shown": 0}
    assert e4_choose([live, same])["vote"] == 0.05
    blocked = {"vote": 0.0, "proof": 0.0, "mrr_at_5": 1.0, "old_wins": 2, "recall_all_at_5": 1.0, "unauthorized_shown": 0}
    assert e4_choose([live, blocked])["vote"] == 0.05
    higher = {"vote": 0.0, "proof": 0.0, "mrr_at_5": 1.0, "old_wins": 1, "recall_all_at_5": 1.0, "unauthorized_shown": 0}
    assert (e4_choose([live, higher])["vote"], e4_choose([live, higher])["proof"]) == (0.0, 0.0)
    far = {"vote": 0.10, "proof": 0.04, "mrr_at_5": 1.0, "old_wins": 0, "recall_all_at_5": 1.0, "unauthorized_shown": 0}
    near = {"vote": 0.075, "proof": 0.01, "mrr_at_5": 1.0, "old_wins": 0, "recall_all_at_5": 1.0, "unauthorized_shown": 0}
    quiet = {"vote": 0.05, "proof": 0.02, "mrr_at_5": 0.5, "old_wins": 0, "recall_all_at_5": 1.0, "unauthorized_shown": 0}
    chosen = e4_choose([quiet, far, near])
    assert (chosen["vote"], chosen["proof"]) == (0.075, 0.01), chosen
    better = {"vote": 0.0, "proof": 0.0, "mrr_at_5": 1.0, "old_wins": 0, "recall_all_at_5": 1.0, "unauthorized_shown": 0}
    assert e4_judge(quiet, better, True) == "PASS"
    assert e4_judge(quiet, quiet, True) == "FAIL"
    assert e4_judge(quiet, better, False) == "FAIL"
    leaked = dict(better, unauthorized_shown=1)
    assert e4_judge(quiet, leaked, True) == "FAIL"
    assert e4_judge(quiet, higher, True) == "FAIL"


def write_e4_manifest(path, groups, settings):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    body = {
        "decision": "e4",
        "groups": groups,
        "scenarios": E4_SCENARIOS,
        "grid": {"vote": E4_VOTES, "proof": E4_PROOFS},
        "choice": "highest fit MRR among points that do not raise old_wins, lower recall_all_at_5, or show a never id; a tie keeps 0.05/0.02, then the least absolute deviation",
        "pass_rule": "holdout MRR@5 strictly improves, old_wins does not increase, recall_all_at_5 does not decrease, unauthorized_shown stays 0, and the stale and withdrawal controls pass",
        "settings": settings,
        "live_change": False,
    }
    path.write_text(json.dumps(body, indent=2) + "\n")


def e4_metrics(rows):
    import bench_coding
    scored = []
    old_wins = 0
    unauthorized = 0
    for row in rows:
        judged = bench_coding.score_case(row["ranked"], row["gold"], row["forbid"], [])
        if judged["old_wins"]:
            old_wins += 1
        if judged["leaked"]:
            unauthorized += 1
        if judged["hit"] is not None:
            scored.append(judged)
    n = len(scored)
    return {
        "mrr_at_5": (sum(item["mrr"] for item in scored) / n) if n else None,
        "old_wins": old_wins,
        "recall_all_at_5": (sum(item["recall_all"] for item in scored) / n) if n else None,
        "unauthorized_shown": unauthorized,
        "n": n,
    }


def e4_bootstrap(rows, vote, proof):
    order, groups = [], {}
    for row in rows:
        groups.setdefault(row["group"], []).append(row)
        if row["group"] not in order:
            order.append(row["group"])
    series = {name: [] for name in E4_METRICS}
    valid = {name: 0 for name in E4_METRICS}
    n_groups = len(order)
    if n_groups:
        rng = random.Random(117)
        for _ in range(BOOTSTRAP_DRAWS):
            drawn = [order[rng.randrange(n_groups)] for _ in range(n_groups)]
            sample = [row for group in drawn for row in groups[group]]
            base = e4_metrics([{"ranked": row["orders"][(E4_LIVE_VOTE, E4_LIVE_PROOF)], "gold": row["gold"], "forbid": row["forbid"]} for row in sample])
            new = e4_metrics([{"ranked": row["orders"][(vote, proof)], "gold": row["gold"], "forbid": row["forbid"]} for row in sample])
            for name in E4_METRICS:
                if base[name] is None or new[name] is None:
                    continue
                series[name].append(new[name] - base[name])
                valid[name] += 1
    return {name: _interval(series[name], valid[name]) for name in E4_METRICS}


def _e4_check_id(memory_id):
    if not re.fullmatch(r"[A-Za-z0-9_]+", memory_id):
        raise RuntimeError(f"unexpected memory id {memory_id}")


def e4_state(sql, memory_id):
    _e4_check_id(memory_id)
    line = sql(
        "SELECT m.rank, m.proof_count::text, m.status, coalesce(m.stale_cause, ''), "
        "coalesce(u.helpful, 0)::text, coalesce(u.wrong, 0)::text, coalesce(u.seen, 0)::text, "
        "coalesce(u.fetched, 0)::text FROM cairn.memories m LEFT JOIN cairn.usage u "
        f"ON u.memory_id = m.memory_id WHERE m.memory_id = '{memory_id}'"
    )
    parts = line.split("|")
    if len(parts) != 8:
        raise RuntimeError(f"state {memory_id}: {line!r}")
    names = ("rank", "proof", "status", "stale", "helpful", "wrong", "seen", "fetched")
    row = dict(zip(names, parts))
    for name in ("proof", "helpful", "wrong", "seen", "fetched"):
        row[name] = int(row[name])
    return row


def e4_expect(sql, memory_id, **want):
    got = e4_state(sql, memory_id)
    for key, value in want.items():
        if got[key] != value:
            raise RuntimeError(f"{memory_id} {key}: got {got[key]!r}, want {value!r}; full {got}")
    return got


def e4_cosine(sql, gold, old):
    _e4_check_id(gold)
    _e4_check_id(old)
    return sql(
        "SELECT CASE WHEN a.embedding IS NULL OR b.embedding IS NULL THEN 'null' "
        "ELSE (1 - (a.embedding <=> b.embedding))::text END "
        "FROM cairn.memories a, cairn.memories b "
        f"WHERE a.memory_id = '{gold}' AND b.memory_id = '{old}'"
    )


def e4_save(http, device, context, title, summary, source, files=None):
    ctx = dict(context)
    if files:
        ctx["files"] = files
    reply = http.call("/remember", {
        "kind": "fact", "scope": "project", "title": title, "summary": summary,
        "reason": E4_REASON, "fields": {"source": source}, "context": ctx,
    }, device)
    hints = reply.get("hints") or []
    if hints:
        raise RuntimeError(f"hints on {summary!r} ({source}): {hints}")
    return reply


def e4_search(http, device, context, query, weights=None):
    body = {"query": query, "limit": SEARCH_LIMIT, "context": context}
    if weights is not None:
        body.update(debug=True, vote_coeff=weights[0], proof_coeff=weights[1])
    reply = http.call("/search", body, device)
    if weights is not None and "results" not in reply:
        raise RuntimeError(f"debug search returned no cards: {reply}")
    return result_ids(reply)


def e4_vote(http, token, memory_id, vote):
    http.call("/feedback", {"id": memory_id, "vote": vote}, token)


def e4_forget(http, device, memory_ids):
    for memory_id in memory_ids:
        http.call("/forget", {"id": memory_id}, device)


def e4_topic(http, device, context, session_id):
    reply = http.call("/session/topic", {
        "path": E4_FILE, "session_id": session_id, "context": context,
    }, device)
    if reply.get("card"):
        raise RuntimeError(f"topic returned a card instead of notes: {reply['card']}")
    return [note["id"] for note in reply.get("notes") or []]


def e4_scenario(http, device, voter, context, sql, settle, group, scenario, mismatches):
    title = group["title"]
    source = f"{scenario}-{group['id']}"
    gold = e4_save(http, device, context, title, E4_GOLD_SUMMARY, source + "-gold")
    if scenario in ("proof", "all"):
        again = e4_save(http, device, context, title, E4_GOLD_SUMMARY, source + "-gold")
        if not again.get("deduplicated") or again["id"] != gold["id"]:
            raise RuntimeError(f"repeat save was not a qualifying duplicate: {again}")
        if again.get("hints"):
            raise RuntimeError(f"repeat save hints: {again.get('hints')}")
    old = e4_save(http, device, context, title, E4_OLD_SUMMARY, source + "-old")
    gold_id, old_id = gold["id"], old["id"]
    if scenario == "withdrawn":
        e4_vote(http, voter, old_id, "wrong")
        e4_expect(sql, old_id, helpful=0, wrong=1, stale="", status="active")
        e4_vote(http, voter, old_id, "helpful")
    if scenario in ("helpful", "all"):
        e4_vote(http, voter, gold_id, "helpful")
    if scenario in ("wrong", "all"):
        e4_vote(http, voter, old_id, "wrong")
    settle()
    expect = {
        "none": ((1, 0, 0), (1, 0, 0)),
        "helpful": ((1, 1, 0), (1, 0, 0)),
        "wrong": ((1, 0, 0), (1, 0, 1)),
        "withdrawn": ((1, 0, 0), (1, 1, 0)),
        "proof": ((2, 0, 0), (1, 0, 0)),
        "all": ((2, 1, 0), (1, 0, 1)),
    }[scenario]
    for memory_id, (proof, helpful, wrong) in ((gold_id, expect[0]), (old_id, expect[1])):
        e4_expect(sql, memory_id, rank="normal", status="active", stale="", proof=proof,
                  helpful=helpful, wrong=wrong, seen=0, fetched=0)
    live = e4_search(http, device, context, group["query"])
    debug = e4_search(http, device, context, group["query"], (E4_LIVE_VOTE, E4_LIVE_PROOF))
    if live != debug:
        mismatches.append({"group": group["id"], "scenario": scenario, "live": live, "debug": debug})
        raise RuntimeError(f"offline != live at (0.05, 0.02) for {group['id']} {scenario}: {live} vs {debug}")
    if gold_id not in live or old_id not in live:
        raise RuntimeError(
            f"exposure search did not deliver both facts for {group['id']} {scenario}: {live} "
            f"cosine {e4_cosine(sql, gold_id, old_id)}"
        )
    e4_expect(sql, gold_id, seen=1, fetched=0)
    e4_expect(sql, old_id, seen=1, fetched=0)
    orders = {}
    for vote in E4_VOTES:
        for proof in E4_PROOFS:
            orders[(vote, proof)] = e4_search(http, device, context, group["query"], (vote, proof))
    e4_expect(sql, gold_id, seen=1, fetched=0)
    e4_expect(sql, old_id, seen=1, fetched=0)
    e4_forget(http, device, [gold_id, old_id])
    return {
        "group": group["id"],
        "split": group["split"],
        "scenario": scenario,
        "label": next(row["label"] for row in E4_SCENARIOS if row["id"] == scenario),
        "gold": [gold_id],
        "forbid": [old_id],
        "orders": orders,
        "stored": {"gold": expect[0], "old": expect[1]},
    }


def e4_controls(http, device, context, sql, settle):
    """Owner wrong excludes the old fact from topic recall; helpful puts it back.

    Search old_wins stays 0 at every grid point while the feedback label is set.
    """
    group = E4_GROUPS["feedback-a"]
    gold = e4_save(http, device, context, group["title"], E4_GOLD_SUMMARY, "owner-push-gold", [E4_FILE])
    old = e4_save(http, device, context, group["title"], E4_OLD_SUMMARY, "owner-push-old", [E4_FILE])
    gold_id, old_id = gold["id"], old["id"]
    e4_vote(http, device, old_id, "wrong")
    settle()
    e4_expect(sql, old_id, rank="normal", status="active", stale="feedback", wrong=1)
    e4_expect(sql, gold_id, rank="normal", status="active", stale="")
    failures = []
    for vote in E4_VOTES:
        for proof in E4_PROOFS:
            ranked = e4_search(http, device, context, group["query"], (vote, proof))
            import bench_coding
            judged = bench_coding.score_case(ranked, [gold_id], [old_id], [])
            if judged["old_wins"]:
                failures.append({"vote": vote, "proof": proof, "ranked": ranked})
    if failures:
        raise RuntimeError(f"stale suppression failed: {failures} cosine {e4_cosine(sql, gold_id, old_id)}")
    hidden = e4_topic(http, device, context, "e4-topic-wrong")
    if gold_id not in hidden:
        raise RuntimeError(f"topic missed gold, so old's absence is not the vote: {hidden}")
    if old_id in hidden:
        raise RuntimeError(f"topic still showed the owner-wrong fact: {hidden}")
    e4_vote(http, device, old_id, "helpful")
    restored_state = e4_expect(sql, old_id, stale="", wrong=0, helpful=1, status="active")
    shown = e4_topic(http, device, context, "e4-topic-restored")
    if old_id not in shown:
        raise RuntimeError(f"topic did not restore the fact after withdrawal: {shown} state {restored_state}")
    e4_forget(http, device, [gold_id, old_id])
    return {
        "stale_suppression": "pass",
        "vote_withdrawal": "pass",
        "topic_after_wrong": "gold present, old absent",
        "topic_after_helpful": "old present",
    }


def run_e4(http, session, device, context, sql, settle, out_path, manifest_path, settings, embedded):
    if not Path(manifest_path).is_file():
        raise RuntimeError("e4 manifest was not written before scoring")
    if not embedded:
        raise RuntimeError("e4 needs the embedding model so the live order includes the semantic channel")
    http.call("/auth/register", {"email": "bench-voter@example.test", "password": PASSWORD}, session)
    voter_session = http.call("/auth/login", {"email": "bench-voter@example.test", "password": PASSWORD})["token"]
    voter = http.call("/devices/register", {"name": "bench-voter"}, voter_session)["token"]
    http.call("/projects/init", {
        "project_id": context["project_id"], "repository": context["repository"],
    }, voter)

    mismatches = []
    rows = []
    for group in settings["groups"]:
        for scenario in E4_SCENARIOS:
            rows.append(e4_scenario(
                http, device, voter, context, sql, settle, group, scenario["id"], mismatches))
    controls = e4_controls(http, device, context, sql, settle)

    def rows_for(split, vote, proof):
        return [
            {"ranked": row["orders"][(vote, proof)], "gold": row["gold"], "forbid": row["forbid"]}
            for row in rows if row["split"] == split
        ]

    grid = []
    fit_points = []
    for vote in E4_VOTES:
        for proof in E4_PROOFS:
            fit = e4_metrics(rows_for("fit", vote, proof))
            hold = e4_metrics(rows_for("holdout", vote, proof))
            grid.append({"vote": vote, "proof": proof, "fit": fit, "holdout": hold})
            fit_points.append({"vote": vote, "proof": proof, **fit})
    choice = e4_choose(fit_points)
    if choice is None:
        verdict = "insufficient"
        chosen = (E4_LIVE_VOTE, E4_LIVE_PROOF)
    else:
        chosen = (choice["vote"], choice["proof"])
        verdict = e4_judge(
            e4_metrics(rows_for("holdout", E4_LIVE_VOTE, E4_LIVE_PROOF)),
            e4_metrics(rows_for("holdout", *chosen)),
            controls["stale_suppression"] == "pass" and controls["vote_withdrawal"] == "pass",
        )
    winner = "keep existing" if verdict != "PASS" else {"vote": chosen[0], "proof": chosen[1]}
    hold_rows = [row for row in rows if row["split"] == "holdout"]
    summary = {
        "decision": "e4",
        "split": {"fit": "feedback-a", "holdout": "feedback-b", "manifest": str(manifest_path)},
        "n_queries": len(hold_rows),
        "baseline": e4_metrics(rows_for("holdout", E4_LIVE_VOTE, E4_LIVE_PROOF)),
        "challenger": e4_metrics(rows_for("holdout", *chosen)),
        "slices": {
            "fit": {
                "baseline": e4_metrics(rows_for("fit", E4_LIVE_VOTE, E4_LIVE_PROOF)),
                "challenger": e4_metrics(rows_for("fit", *chosen)),
            },
            "controls": controls,
        },
        "delta_ci95": e4_bootstrap(hold_rows, *chosen),
        "pass": verdict,
        "winner": winner,
        "fit_choice": {"vote": chosen[0], "proof": chosen[1]},
        "grid": grid,
        "offline_eq_live": not mismatches,
        "live_change": False,
        "settings": settings,
    }
    # Orders carry memory ids. The published grid keeps the metrics, not the ids.
    out_path = Path(out_path)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    public_rows = [{key: row[key] for key in ("group", "split", "scenario", "label", "stored")} for row in rows]
    out_path.write_text(json.dumps(dict(summary, scenarios=public_rows), indent=2) + "\n")
    print(verdict)
    print(f"winner {winner} fit_choice {summary['fit_choice']}")
    print(f"{'vote':>6} {'proof':>6} {'fit_MRR':>8} {'fit_old':>7} {'fit_rec':>8} {'fit_unauth':>10} "
          f"{'hold_MRR':>8} {'hold_old':>8} {'hold_rec':>8} {'hold_unauth':>11}")
    for point in grid:
        fit, hold = point["fit"], point["holdout"]
        print(f"{point['vote']:6.3f} {point['proof']:6.3f} {fit['mrr_at_5']!s:>8} {fit['old_wins']!s:>7} "
              f"{fit['recall_all_at_5']!s:>8} {fit['unauthorized_shown']!s:>10} "
              f"{hold['mrr_at_5']!s:>8} {hold['old_wins']!s:>8} {hold['recall_all_at_5']!s:>8} "
              f"{hold['unauthorized_shown']!s:>11}")
    print(json.dumps({key: summary[key] for key in (
        "decision", "n_queries", "baseline", "challenger", "delta_ci95", "pass", "winner", "fit_choice",
        "offline_eq_live", "live_change")}, indent=2))


E3_ALPHA = 0.10
E3_VOTE = 0.05
E3_PROOF = 0.02
# Server clamps /search at 20. That pack separates "past the caller limit" from "never packed".
E3_WIDE_LIMIT = 20
E3_MAP = ROOT / "refrences-project" / "cairn-plans" / "v0117-bench" / "e1.json"
E3_METRICS = ("mean_cards", "delivered_all_gold_fraction", "precision_at_5", "bytes")


def e3_prefix(scores, limit):
    """Leading delivered scores at least 0.5. At least 1, and never past the caller limit."""
    count = 0
    for score in scores:
        if score >= 0.5:
            count += 1
        else:
            break
    return min(limit, max(1, count))


def e3_required(delivered, gold):
    """Worst 1-based gold position in this delivery. +inf when any gold is absent."""
    positions = []
    for key in gold:
        if key not in delivered:
            return math.inf
        positions.append(delivered.index(key) + 1)
    return max(positions)


def e3_quantile(residuals, alpha=E3_ALPHA):
    """1-based rank ceil((n+1)*(1-alpha)). +inf when that rank is past n."""
    n = len(residuals)
    rank = math.ceil((n + 1) * (1 - alpha))
    if rank > n:
        return rank, math.inf
    return rank, sorted(residuals)[rank - 1]


def e3_k(prefix, correction, caller_limit):
    """Finite correction clips to [1, caller_limit]. An infinite one keeps the caller limit."""
    if isinstance(correction, float) and math.isinf(correction):
        return caller_limit
    return min(caller_limit, max(1, prefix + correction))


def e3_losses(gold, delivered, kept, wide, limit):
    """Gold ids missed by the caller-limit delivery: missing, past the limit, or packed out."""
    missing = outside = packed = 0
    have = set(delivered)
    place = {key: index + 1 for index, key in enumerate(wide)}
    for key in gold:
        if key in have:
            continue
        if key not in kept:
            missing += 1
        elif key in place and place[key] > limit:
            outside += 1
        else:
            packed += 1
    return missing, outside, packed


def e3_judge(base, new):
    """PASS needs both denominators, fewer cards, and the same all-gold fraction, at one limit and budget."""
    needed = (
        base["positive"], base["reachable"],
        base["mean_cards"], new["mean_cards"],
        base["delivered_all_gold_fraction"], new["delivered_all_gold_fraction"],
    )
    if any(value is None for value in needed):
        return False, "insufficient data"
    if base["caller_limit"] != new["caller_limit"] or base["budget"] != new["budget"]:
        return False, "limit mismatch"
    passed = (
        new["mean_cards"] < base["mean_cards"]
        and new["delivered_all_gold_fraction"] == base["delivered_all_gold_fraction"]
    )
    return passed, None


def e3_json(value):
    """JSON has no infinity. Residuals use the string '+inf'."""
    if isinstance(value, float) and math.isinf(value):
        return "+inf" if value > 0 else "-inf"
    if isinstance(value, dict):
        return {key: e3_json(item) for key, item in value.items()}
    if isinstance(value, list):
        return [e3_json(item) for item in value]
    return value


def e3_self_check():
    """Prefix, residual, quantile, clip, loss buckets, and the PASS rule. No server."""
    assert e3_prefix([0.9, 0.8, 0.4, 0.99], 5) == 2
    assert e3_prefix([0.5, 0.5, 0.49], 5) == 2
    assert e3_prefix([0.4, 0.9], 5) == 1
    assert e3_prefix([0.9, 0.9, 0.9], 2) == 2
    assert e3_prefix([], 5) == 1
    assert e3_required(["b", "a", "c"], ["a", "c"]) == 3
    assert math.isinf(e3_required(["a"], ["a", "b"]))
    assert math.isinf(e3_required([], ["g"]))
    rank, correction = e3_quantile([])
    assert rank == 1 and math.isinf(correction)
    rank, correction = e3_quantile([0, 1, 2])
    assert rank == math.ceil(4 * 0.9) and rank > 3 and math.isinf(correction)
    rank, correction = e3_quantile(list(range(1, 10)))
    assert rank == 9 and correction == 9
    rank, correction = e3_quantile(list(range(1, 11)))
    assert rank == 10 and correction == 10
    assert math.isinf(e3_quantile([0] * 8 + [math.inf])[1])
    assert e3_k(2, math.inf, 5) == 5
    assert e3_k(2, 1, 5) == 3
    assert e3_k(2, 10, 5) == 5
    assert e3_k(2, -3, 5) == 1
    assert e3_losses(["g"], ["g"], {"g"}, ["g"], 5) == (0, 0, 0)
    assert e3_losses(["g"], [], set(), [], 5) == (1, 0, 0)
    assert e3_losses(["g"], [], {"g"}, ["a", "b", "c", "d", "e", "g"], 5) == (0, 1, 0)
    assert e3_losses(["g"], [], {"g"}, ["a", "g"], 5) == (0, 0, 1)
    assert e3_losses(["g"], [], {"g"}, [], 5) == (0, 0, 1)
    base = {
        "positive": 2, "reachable": 1, "mean_cards": 3.0,
        "delivered_all_gold_fraction": 0.5, "caller_limit": 5, "budget": "server default",
    }
    assert e3_judge(base, dict(base, mean_cards=2.0)) == (True, None)
    assert e3_judge(base, dict(base)) == (False, None)
    assert e3_judge(base, dict(base, mean_cards=2.0, delivered_all_gold_fraction=0.0)) == (False, None)
    assert e3_judge(dict(base, positive=None), dict(base, mean_cards=2.0)) == (False, "insufficient data")
    assert e3_json({"rank": math.inf, "k": 2}) == {"rank": "+inf", "k": 2}


def write_e3_manifest(path, fit, holdout, groups, settings):
    def side(spec, filename):
        queries = list(spec["questions"]) + list(spec["weak_queries"])
        return {
            "file": filename,
            "n_queries": len(queries),
            "n_questions": len(spec["questions"]),
            "n_weak": len(spec["weak_queries"]),
            "question_ids": [row["id"] for row in spec["questions"]],
            "weak_ids": [row["id"] for row in spec["weak_queries"]],
            "normalized": {row["id"]: norm_query(row["query"]) for row in queries},
        }

    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    body = {
        "decision": "e3",
        "normalization": "casefold and collapse whitespace",
        "main": {"fit": side(fit, "questions.json"), "holdout": side(holdout, "questions-holdout.json")},
        "groups": [
            {
                "id": group["id"],
                "members": group["members"],
                "stratum": {"surface": group["surface"], "polarity": group["polarity"]},
                "split": group["split"],
            }
            for group in groups
        ],
        "settings": settings,
        "live_change": False,
    }
    path.write_text(json.dumps(body, indent=2) + "\n")
    return body


def e3_body(question, context, limit, budget, weights):
    payload = {"query": question["query"], "context": dict(context), "limit": limit}
    if budget is not None:
        payload["budget"] = budget
    for key in ("recorded_from", "recorded_to", "branch", "version"):
        if question.get(key):
            payload[key] = question[key]
    if question.get("branch"):
        payload["context"]["branch"] = question["branch"]
    if weights:
        payload["debug"] = True
        payload["vote_coeff"] = E3_VOTE
        payload["proof_coeff"] = E3_PROOF
    return payload


def e3_summary(reply, finder):
    ids = result_ids(reply)
    return {
        "keys": [finder.get(mid, mid) for mid in ids],
        "cards": len(ids),
        "bytes": blen(compact(reply)),
        "more": int(reply.get("more") or 0),
    }


def e3_abort(out_path, payload):
    path = Path(out_path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(e3_json(payload), indent=2) + "\n")
    print(json.dumps(e3_json(payload), indent=2))
    raise SystemExit(1)


def e3_observe(http, device, question, context, budget, finder, mapped, out_path, suite):
    """Normal /search, the E1 trace join, then the debug-weights pack at every k from 1 to the caller limit."""
    normal = http.call("/search", e3_body(question, context, SEARCH_LIMIT, budget, False), device)
    normal_ids = result_ids(normal)
    trace_body = e3_body(question, context, SEARCH_LIMIT, budget, False)
    trace_body["debug"] = True
    traced = http.call("/search", trace_body, device)["trace"]
    by_id = {row["id"]: row for row in traced}
    scores = []
    for mid in normal_ids:
        row = by_id.get(mid)
        if row is None or not row.get("kept"):
            e3_abort(out_path, {
                "decision": "e3", "pass": False, "live_change": False,
                "equality": {"ok": False, "query_id": question["id"], "suite": suite, "reason": "trace join"},
                "join": {
                    "query_id": question["id"],
                    "id": finder.get(mid, mid),
                    "kept": None if row is None else bool(row.get("kept")),
                },
            })
        scores.append(float(row["relevance"]))
    weighted = http.call("/search", e3_body(question, context, SEARCH_LIMIT, budget, True), device)
    if "results" not in weighted:
        e3_abort(out_path, {
            "decision": "e3", "pass": False, "live_change": False,
            "equality": {"ok": False, "query_id": question["id"], "suite": suite, "reason": "debug weights returned no cards"},
        })
    weight_ids = result_ids(weighted)
    if weight_ids != normal_ids:
        e3_abort(out_path, {
            "decision": "e3", "pass": False, "live_change": False,
            "equality": {
                "ok": False,
                "query_id": question["id"],
                "suite": suite,
                "normal": [finder.get(mid, mid) for mid in normal_ids],
                "debug": [finder.get(mid, mid) for mid in weight_ids],
            },
        })
    packs = {SEARCH_LIMIT: e3_summary(weighted, finder)}
    for limit in range(1, SEARCH_LIMIT):
        packs[limit] = e3_summary(
            http.call("/search", e3_body(question, context, limit, budget, True), device), finder)
    base = e3_summary(normal, finder)
    gold = list(question.get("gold") or [])
    delivered = base["keys"]
    wide = []
    if any(key not in delivered for key in gold):
        wide_reply = http.call("/search", e3_body(question, context, E3_WIDE_LIMIT, budget, True), device)
        wide = e3_summary(wide_reply, finder)["keys"]
    kept = {finder.get(row["id"], row["id"]) for row in traced if row.get("kept")}
    missing, outside, packed = e3_losses(gold, delivered, kept, wide, SEARCH_LIMIT)
    identity = all(
        packs[limit]["more"] == packs[SEARCH_LIMIT]["more"] + packs[SEARCH_LIMIT]["cards"] - packs[limit]["cards"]
        for limit in packs
    )
    return {
        "scores": scores,
        "prefix": e3_prefix(scores, SEARCH_LIMIT),
        "prefix_secondary": e3_prefix(
            [mapped[probability_bin(score)] for score in scores], SEARCH_LIMIT),
        "required_rank": e3_required(delivered, gold) if gold else None,
        "base": base,
        "packs": packs,
        "more_normal": base["more"],
        "more_debug_matches": base["more"] == packs[SEARCH_LIMIT]["more"],
        "identity_all_k": identity,
        "missing_from_pool": missing,
        "outside_caller_limit": outside,
        "packed_out": packed,
        "reachable": bool(gold) and missing == 0 and outside == 0 and packed == 0,
    }


def e3_finish(question, group_id, suite, split, weak_row, observed, correction, correction_secondary):
    """Look up the cached pack at the corrected limit. No further search."""
    gold = list(question.get("gold") or [])
    k = e3_k(observed["prefix"], correction, SEARCH_LIMIT)
    k_secondary = e3_k(observed["prefix_secondary"], correction_secondary, SEARCH_LIMIT)
    base = observed["base"]
    new = observed["packs"][k]
    secondary = observed["packs"][k_secondary]

    def gold_cards(keys):
        wanted = set(gold)
        return sum(1 for key in keys if key in wanted)

    def covered(keys):
        if not gold:
            return None
        have = set(keys)
        return all(key in have for key in gold)

    required = observed["required_rank"]
    residual = None if required is None else required - observed["prefix"]
    residual_secondary = None if required is None else required - observed["prefix_secondary"]
    limit_pack = observed["packs"][SEARCH_LIMIT]
    return {
        "id": question["id"],
        "group": f"{suite}:{group_id}",
        "suite": suite,
        "split": split,
        "weak": weak_row,
        "positive": bool(gold),
        "gold": gold,
        "scores": observed["scores"],
        "prefix": observed["prefix"],
        "prefix_secondary": observed["prefix_secondary"],
        "required_rank": required,
        "residual": residual,
        "residual_secondary": residual_secondary,
        "k": k,
        "k_secondary": k_secondary,
        "delivered_base": base["keys"],
        "delivered_new": new["keys"],
        "delivered_secondary": secondary["keys"],
        "cards_base": base["cards"],
        "cards_new": new["cards"],
        "cards_secondary": secondary["cards"],
        "gold_cards_base": gold_cards(base["keys"]),
        "gold_cards_new": gold_cards(new["keys"]),
        "gold_cards_secondary": gold_cards(secondary["keys"]),
        "all_gold_base": covered(base["keys"]),
        "all_gold_new": covered(new["keys"]),
        "all_gold_secondary": covered(secondary["keys"]),
        "bytes_base": base["bytes"],
        "bytes_new": new["bytes"],
        "bytes_secondary": secondary["bytes"],
        "more_base": observed["more_normal"],
        "more_debug_limit": limit_pack["more"],
        "more_new": new["more"],
        "more_secondary": secondary["more"],
        "more_debug_matches_normal": observed["more_debug_matches"],
        "more_identity_all_k": observed["identity_all_k"],
        "more_identity_chosen": new["more"] == limit_pack["more"] + limit_pack["cards"] - new["cards"],
        "missing_from_pool": observed["missing_from_pool"],
        "outside_caller_limit": observed["outside_caller_limit"],
        "packed_out": observed["packed_out"],
        "reachable": observed["reachable"],
    }


def e3_metrics(rows, which, caller_limit, budget):
    card_key = "cards_" + which
    byte_key = "bytes_" + which
    gold_key = "gold_cards_" + which
    all_key = "all_gold_" + which
    n = len(rows)
    positive = [row for row in rows if row["positive"]]
    p = len(positive)
    card_sum = sum(row[card_key] for row in positive)
    gold_sum = sum(row[gold_key] for row in positive)
    return {
        "n": n,
        "positive": p,
        "reachable": sum(1 for row in positive if row["reachable"]),
        "missing_from_pool": sum(row["missing_from_pool"] for row in rows),
        "outside_caller_limit": sum(row["outside_caller_limit"] for row in rows),
        "packed_out": sum(row["packed_out"] for row in rows),
        "delivered_all_gold_fraction": (sum(1 for row in positive if row[all_key]) / p) if p else None,
        "mean_cards": (sum(row[card_key] for row in rows) / n) if n else None,
        "precision_at_5": (gold_sum / card_sum) if card_sum else None,
        "bytes": sum(row[byte_key] for row in rows),
        "caller_limit": caller_limit,
        "budget": budget,
    }


def e3_union(rows, split):
    main = [row for row in rows if row["suite"] == "main" and row["split"] == split]
    coding = sorted(
        (row for row in rows if row["suite"] == "coding" and row["split"] == split),
        key=lambda row: (row["group"], row["id"]))
    return main + coding


def e3_bootstrap(rows, caller_limit, budget):
    """Paired group bootstrap of challenger minus baseline on the union holdout."""
    groups, order = {}, []
    for row in rows:
        if row["group"] not in groups:
            order.append(row["group"])
            groups[row["group"]] = []
        groups[row["group"]].append(row)
    series = {name: [] for name in E3_METRICS}
    valid = {name: 0 for name in E3_METRICS}
    n_groups = len(order)
    if n_groups:
        rng = random.Random(117)
        for _ in range(BOOTSTRAP_DRAWS):
            drawn = [order[rng.randrange(n_groups)] for _ in range(n_groups)]
            sample = [row for group in drawn for row in groups[group]]
            base = e3_metrics(sample, "base", caller_limit, budget)
            new = e3_metrics(sample, "new", caller_limit, budget)
            for name in E3_METRICS:
                if base[name] is None or new[name] is None:
                    continue
                series[name].append(new[name] - base[name])
                valid[name] += 1
    return {name: _interval(series[name], valid[name]) for name in E3_METRICS}


def e3_slice(rows, which, caller_limit, budget):
    return {
        "n": len(rows),
        "baseline": e3_metrics(rows, "base", caller_limit, budget),
        "challenger": e3_metrics(rows, which, caller_limit, budget),
    }


def e3_view(rows, which, caller_limit, budget):
    """Each suite, and the union, for one split."""
    view = {}
    for suite in ("main", "coding"):
        chosen = [row for row in rows if row["suite"] == suite]
        if suite == "coding":
            chosen = sorted(chosen, key=lambda row: (row["group"], row["id"]))
        view[suite] = e3_slice(chosen, which, caller_limit, budget)
    view["union"] = e3_slice(rows, which, caller_limit, budget)
    return view


def run_e3(http, device, context, questions, weak, holdout, ids, key_of, budget,
           out_path, manifest_path, settings, groups, container, server_holder,
           server_cmd, server_env, work, env, cairn_exe, origin, sql, embedded):
    """Offline adaptive limit. Writes the report and does not change Rust."""
    import bench_coding
    if not Path(manifest_path).is_file():
        raise RuntimeError("e3 manifest was not written before scoring")
    if not embedded:
        raise RuntimeError("e3 needs the embedding model, same as the E1 map run")
    mapped = json.loads(E3_MAP.read_text())["map"]
    if not isinstance(mapped, list) or len(mapped) != 10:
        raise RuntimeError("e1 map is not 10 bins")
    caller_budget = settings["budget"]
    observed = []

    def collect(question, split, suite, group_id, weak_row, ctx, finder):
        seen = e3_observe(http, device, question, ctx, budget, finder, mapped, out_path, suite)
        observed.append((question, split, suite, group_id, weak_row, seen))

    for question in list(questions) + list(weak):
        collect(question, "fit", "main", question["id"], question in weak, context, key_of)
    for question in list(holdout["questions"]) + list(holdout["weak_queries"]):
        collect(question, "holdout", "main", question["id"], question in holdout["weak_queries"], context, key_of)

    http, _health = restart_database(container, server_holder, server_cmd, server_env, work, origin)
    session = http.call("/auth/bootstrap", {"email": "bench-owner@example.test", "password": PASSWORD})["token"]
    device = http.call("/devices/register", {"name": "bench-agent"}, session)["token"]
    subprocess.run([cairn_exe, "setup", origin], input=device + "\n", text=True, env=env, check=True, capture_output=True)
    repo = work / "coding-harbor"
    git_env = init_bench_repo(repo, env, cairn_exe)
    loaded = bench_coding.load_suite(http, session, device, repo, git_env, sql, embedded)
    spec = loaded["spec"]
    coding_ids = loaded["ids"]
    coding_key = {value: key for key, value in coding_ids.items()}
    by_group = {}
    for group in groups:
        for member in group["members"]:
            by_group[member] = group
    questions_by_id = {question["id"]: question for question in spec["questions"]}
    weak_by_id = {question["id"]: question for question in spec["weak_queries"]}
    coding_context = {
        "project_id": loaded["harbor"],
        "repository": "example.test/bench/harbor",
        "branch": "main",
    }
    ordered = [question["id"] for question in spec["questions"]] + [question["id"] for question in spec["weak_queries"]]
    for question_id in ordered:
        question = questions_by_id.get(question_id) or weak_by_id[question_id]
        group = by_group[question_id]
        if group["split"] == "current":
            continue
        collect(question, group["split"], "coding", group["id"], question_id in weak_by_id, coding_context, coding_key)

    fit_obs = [item for item in observed if item[1] == "fit" and (item[0].get("gold") or [])]
    residuals = []
    residuals_secondary = []
    for question, _split, suite, group_id, _weak, seen in fit_obs:
        residuals.append(seen["required_rank"] - seen["prefix"])
        residuals_secondary.append(seen["required_rank"] - seen["prefix_secondary"])
    quantile_rank, correction = e3_quantile(residuals)
    secondary_rank, correction_secondary = e3_quantile(residuals_secondary)
    rows = [
        e3_finish(question, group_id, suite, split, weak_row, seen, correction, correction_secondary)
        for question, split, suite, group_id, weak_row, seen in observed
    ]
    fit_detail = [
        {
            "id": row["id"], "group": row["group"], "suite": row["suite"],
            "required_rank": row["required_rank"], "prefix": row["prefix"], "residual": row["residual"],
            "prefix_secondary": row["prefix_secondary"], "residual_secondary": row["residual_secondary"],
        }
        for row in rows if row["split"] == "fit" and row["positive"]
    ]
    holdout = e3_union(rows, "holdout")
    fit_rows = e3_union(rows, "fit")
    primary = {
        "fit": e3_view(fit_rows, "new", SEARCH_LIMIT, caller_budget),
        "holdout": e3_view(holdout, "new", SEARCH_LIMIT, caller_budget),
    }
    secondary = {
        "label": "secondary, E1 map, not promoted",
        "fit_n": len(residuals_secondary),
        "quantile_rank": secondary_rank,
        "correction": correction_secondary,
        "fit": e3_view(fit_rows, "secondary", SEARCH_LIMIT, caller_budget),
        "holdout": e3_view(holdout, "secondary", SEARCH_LIMIT, caller_budget),
    }
    union_base = primary["holdout"]["union"]["baseline"]
    union_new = primary["holdout"]["union"]["challenger"]
    passed, report = e3_judge(union_base, union_new)
    n_queries = len(holdout)
    more_n = len(rows)
    summary = {
        "decision": "e3",
        "split": {
            "fit": "questions.json plus coding groups marked fit",
            "holdout": "questions-holdout.json plus coding groups marked holdout",
            "manifest": str(manifest_path),
        },
        "n_queries": n_queries,
        "baseline": union_base,
        "challenger": union_new,
        "slices": primary,
        "delta_ci95": e3_bootstrap(holdout, SEARCH_LIMIT, caller_budget),
        "pass": passed,
        "live_change": False,
        "fit": {
            "alpha": E3_ALPHA,
            "n": len(residuals),
            "n_groups": len({(item[2], item[3]) for item in fit_obs}),
            "quantile_rank": quantile_rank,
            "correction": correction,
            "residuals": fit_detail,
        },
        "equality": {"ok": True, "queries": more_n, "caller_limit": SEARCH_LIMIT},
        "more": {
            "debug_limit_matches_normal": sum(1 for row in rows if row["more_debug_matches_normal"]),
            "identity_all_k": sum(1 for row in rows if row["more_identity_all_k"]),
            "identity_chosen_k": sum(1 for row in rows if row["more_identity_chosen"]),
            "queries": more_n,
            "nonzero_more_at_caller_limit": sum(1 for row in rows if row["more_base"]),
            "note": (
                "more(k) == more(caller limit) + cards(caller limit) - cards(k) on the debug-weights path "
                "means the replayed more is the hits not returned. The caller-limit more would be short by "
                "the cards the smaller pack dropped."
            ),
        },
        "secondary": secondary,
        "map": mapped,
        "settings": settings,
    }
    if report:
        summary["report"] = report
    out_path = Path(out_path)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(e3_json(dict(summary, rows=rows)), indent=2) + "\n")
    print(json.dumps(e3_json(summary), indent=2))
    print(report or ("PASS" if passed else "FAIL"))


if __name__ == "__main__":
    main()
