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


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def run(cmd, **kwargs):
    return subprocess.run(cmd, check=True, text=True, capture_output=True, **kwargs)


class Http:
    def __init__(self, base):
        self.base = base

    def call(self, path, payload=None, token=None):
        data = None if payload is None else json.dumps(payload).encode()
        headers = {"Content-Type": "application/json"} if data is not None else {}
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
                    assert 'why: matches "sol"' in hit, f"Sol rule was not delivered for {session_id}"
                # The hook's first prompt carries the brief, which already reserves the Sol rule.
                if group == "hook" and name == "prompt":
                    assert "Cairn memory data" in hit, f"hook prompt did not deliver the brief for {session_id}"
                    delivered = hit.count("Sol means Codex on high effort")
                    assert delivered == 1, (
                        f"Sol rule appeared {delivered} times for {session_id}; expected once"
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
    parser.add_argument("--dump-scores", help="write gold cosine and coverage per main question and the top candidate cosines per weak query "
                        "(calibration input; starts the server with CAIRN_DEBUG_SCORES=1)")
    parser.add_argument("--no-aliases", action="store_true",
                        help="load the corpus and distractors with no aliases (A/B against the alias run)")
    parser.add_argument("--budget", type=int, help="pass this token budget to memory_search (default: the server default)")
    parser.add_argument("--dump-injected", help="also write the text each hook event injected to this file (contains random memory ids)")
    parser.add_argument("--coding", action="store_true",
                        help="run the coding-memory suite (bench/fixtures/coding-memory.json) instead of the frozen question sets")
    args = parser.parse_args()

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

    if not args.skip_build:
        run(["cargo", "build", "-q", "-p", "cairn-server", "-p", "cairn-client"], cwd=ROOT)
    target = json.loads(run(["cargo", "metadata", "--format-version", "1", "--no-deps"], cwd=ROOT).stdout)["target_directory"]
    server_exe, cairn_exe = f"{target}/debug/cairn-server", f"{target}/debug/cairn"

    work = Path(tempfile.mkdtemp(prefix="cairn-bench."))
    container = None
    server = None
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
                   CAIRN_NO_UPDATE_CHECK="1", GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_SYSTEM="/dev/null")
        (work / "home").mkdir()

        port = free_port()
        base = f"http://127.0.0.1:{port}"
        server_cmd = [server_exe, "--database-url", f"postgres://bench:bench@127.0.0.1:{db_port}/bench", "--bind", f"127.0.0.1:{port}"]
        if model_dir:
            server_cmd += ["--embedding-model-dir", str(model_dir)]
        server_env = dict(env, CAIRN_DEBUG_SCORES="1") if args.dump_scores else env
        server = subprocess.Popen(server_cmd, env=server_env, stdout=open(work / "server.log", "w"), stderr=subprocess.STDOUT, start_new_session=True)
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
        run([cairn_exe, "init", "E2E Recall Latency" if args.check_recall_latency else "Harbor"], cwd=repo, env=env)
        project_id = json.loads((repo / ".cairn" / "project.json").read_text())["project_id"]
        context = {"project_id": project_id, "repository": "example.test/bench/harbor"}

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
        if args.coding:
            import bench_coding
            bench_coding.run(http, session, device, repo, env, git_env, cairn_exe, config_file,
                             sql, bool(model_dir), semantic, args.label, args.out)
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
            dump_scores(http, device, context, questions, weak, holdout, ids, key_of, args.dump_scores)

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
        calls["memory_get"] = dict(stats(get), note="decision, gotcha, procedure, note; one id per call")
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
            return {"event": event, "stdout_bytes": blen(out), "injected_bytes": blen(injected), "injected_tokens_est": est_tokens(blen(injected))}

        fetched_before = int(sql("select coalesce(sum(fetched), 0) from cairn.usage") or 0)
        events = [hook("SessionStart", source="startup")]
        for path in EDIT_FILES:
            events.append(dict(hook("PostToolUse", tool_name="Edit",
                                    tool_input={"file_path": path, "old_string": "a", "new_string": "b"},
                                    tool_response={"success": True}), file=path))
        # A failed `cargo test`, an edit, then it passes: step 6 distills a fail -> fix gotcha from it.
        bash = lambda exit_code, **response: hook("PostToolUse", tool_name="Bash", tool_input={"command": "cargo test"},
                                                  tool_response=dict(exit_code=exit_code, **response))
        events.append(dict(bash(1, stderr="error[E0308]: mismatched types in src/billing/money.rs"), file="cargo test (exit 1)"))
        events.append(dict(hook("PostToolUse", tool_name="Edit",
                                tool_input={"file_path": "src/billing/money.rs", "old_string": "b", "new_string": "fixed"},
                                tool_response={"success": True}), file="src/billing/money.rs"))
        events.append(dict(bash(0, stdout="test result: ok"), file="cargo test (exit 0)"))
        events.append(hook("PreCompact", trigger="auto"))
        events.append(hook("Stop", stop_hook_active=False))
        total = sum(e["injected_bytes"] for e in events)
        usage_delta = int(sql("select coalesce(sum(fetched), 0) from cairn.usage") or 0) - fetched_before
        # SessionEnd injects nothing; it closes the session. Wait for the distill job and the link jobs its
        # notes queue, then count what the scripted session distilled. This runs after the usage delta is
        # taken: the recall searches below count as fetches.
        hook("SessionEnd", reason="other")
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
            "post_tool_use_bytes": sum(e["injected_bytes"] for e in events[1:-1]),
            "note": "SessionStart + 10 Edit PostToolUse on distinct files + a failing and a passing cargo test around one more edit + PreCompact + Stop, bytes of additionalContext",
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
        if server and server.poll() is None:
            server.terminate()
            try:
                server.wait(timeout=10)
            except subprocess.TimeoutExpired:
                server.kill()
        if container:
            subprocess.run(["docker", "rm", "-fv", container], capture_output=True)
        shutil.rmtree(work, ignore_errors=True)


def dump_scores(http, device, context, questions, weak, holdout, ids, key_of, path):
    """Gate inputs: the gold memories' cosine and coverage per question, and the three highest
    candidate cosines per weak query. Main set first (calibration input, spec 4.3); the holdout is
    dumped under `holdout` to report where its misses fall, never to tune."""
    def trace(query):
        return http.call("/search", {"query": query, "context": context, "debug": True}, device)["trace"]

    def top_cosines(rows, gold_ids=()):
        """The five highest candidate cosines, best first, and whether each is a gold memory."""
        ranked = sorted((r for r in rows if r["cosine"] is not None), key=lambda r: -r["cosine"])[:5]
        return [{"cosine": round(r["cosine"], 4), "gold": r["id"] in gold_ids} for r in ranked]

    out = {"questions": [], "weak": []}
    for q in questions:
        rows = {row["id"]: row for row in trace(q["query"])}
        gold = {}
        for key in q["gold"]:
            row = rows.get(ids[key])
            gold[key] = None if row is None else {k: row[k] for k in ("cosine", "coverage", "entity_hit", "kept")}
        out["questions"].append({"id": q["id"], "kind": q["kind"], "query": q["query"], "gold": gold,
                                 "top_cosines": top_cosines(rows.values(), {ids[k] for k in q["gold"]}),
                                 "pool": len(rows)})
    for w in weak:
        all_rows = trace(w["query"])
        rows = sorted(all_rows, key=lambda r: -(r["cosine"] if r["cosine"] is not None else -1))[:3]
        out["weak"].append({"id": w["id"], "query": w["query"], "top_cosines": top_cosines(all_rows),
                            "top3": [{"memory": key_of.get(r["id"], "?"), **{k: r[k] for k in ("cosine", "coverage", "entity_hit", "kept")}} for r in rows]})
    best = sorted((max((g["cosine"] for g in q["gold"].values() if g and g["cosine"] is not None), default=0.0)
                   for q in out["questions"] if q["kind"].startswith("paraphrase")), reverse=True)
    weak_max = max((r["cosine"] for w in out["weak"] for r in w["top3"] if r["cosine"] is not None), default=0.0)
    out["holdout"] = {"questions": [], "weak": []}
    for q in holdout["questions"]:
        rows = {row["id"]: row for row in trace(q["query"])}
        out["holdout"]["questions"].append({"id": q["id"], "query": q["query"],
                                            "top_cosines": top_cosines(rows.values(), {ids[k] for k in q["gold"]}), "gold": {
            key: (None if ids[key] not in rows else {k: rows[ids[key]][k] for k in ("cosine", "coverage", "entity_hit", "kept")})
            for key in q["gold"]}})
    for w in holdout["weak_queries"]:
        all_rows = trace(w["query"])
        rows = sorted(all_rows, key=lambda r: -(r["cosine"] if r["cosine"] is not None else -1))[:3]
        out["holdout"]["weak"].append({"id": w["id"], "query": w["query"], "top_cosines": top_cosines(all_rows),
                                       "top3": [{"memory": key_of.get(r["id"], "?"), **{k: r[k] for k in ("cosine", "coverage", "entity_hit", "kept")}} for r in rows]})
    out["summary"] = {"paraphrase_best_gold_cosines_desc": best, "fourth_paraphrase_cosine": best[3] if len(best) > 3 else None,
                      "max_weak_cosine": weak_max}
    Path(path).write_text(json.dumps(out, indent=2) + "\n")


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


if __name__ == "__main__":
    main()
