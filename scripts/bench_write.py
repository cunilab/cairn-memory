#!/usr/bin/env python3
"""Exercise write-side session guarantees against a disposable Postgres server.

`--save-latency` measures one POST /remember at idle and under an embedding backlog.
"""
import argparse
import hashlib
import json
import math
import os
import platform
import re
import shutil
import subprocess
import tempfile
import time
import urllib.error
from pathlib import Path

from bench import DEFAULT_MODEL_DIR, Http, IMAGE, PASSWORD, ROOT, free_port, run, wait_for_session_end

SEED_COUNT = 512
WARMUPS = 10
SAMPLE_COUNT = 100
BACKLOG_MIN = 128
_JOB_ALPHABET = "abcdefghijklmnopqrstuvwxyz234567"
_ID = re.compile(r"^[a-z0-9_]{1,128}$")
_QUEUE_SQL = """
SET search_path TO cairn, public;
SELECT
  (SELECT count(*) FROM jobs j
    WHERE j.kind = 'embed' AND j.status = 'pending' AND j.not_before <= now()
      AND NOT EXISTS (
        SELECT 1 FROM memories m
         WHERE m.memory_id = j.job_key
           AND NOT (m.scope <> 'project' OR NOT EXISTS (
                SELECT 1 FROM projects p
                 WHERE p.project_id = m.project_id AND p.archived_at IS NOT NULL)))),
  (SELECT count(*) FROM jobs WHERE kind = 'embed' AND status = 'running');
"""


def nearest_rank(values, fraction):
    ordered = sorted(values)
    if not ordered:
        raise RuntimeError("no samples for percentile")
    rank = math.ceil(fraction * len(ordered)) - 1
    if rank < 0 or rank >= len(ordered):
        raise RuntimeError(f"percentile rank {rank} outside {len(ordered)}")
    return ordered[rank]


def check_percentile():
    # Same nearest-rank index as scripts/bench.py: ceil(p * n) - 1 on the sorted samples.
    if nearest_rank(list(range(1, 101)), 0.50) != 50 or nearest_rank(list(range(1, 101)), 0.95) != 95:
        raise RuntimeError("nearest-rank percentile self-check failed")
    if nearest_rank([4, 1, 3, 2], 0.50) != 2:
        raise RuntimeError("percentile sort self-check failed")


def job_id():
    raw = os.urandom(16)
    buffer = bits = 0
    chars = []
    for byte in raw:
        buffer = (buffer << 8) | byte
        bits += 8
        while bits >= 5:
            bits -= 5
            chars.append(_JOB_ALPHABET[(buffer >> bits) & 31])
    if bits:
        chars.append(_JOB_ALPHABET[(buffer << (5 - bits)) & 31])
    ident = "job_" + "".join(chars)
    if not re.fullmatch(r"job_[a-z2-7]{26}", ident):
        raise RuntimeError("job id self-check failed")
    return ident


def quote_id(value):
    if not _ID.fullmatch(value):
        raise RuntimeError("refusing to interpolate an unexpected id")
    return "'" + value + "'"


def fact_body(number, project_id):
    token = f"{number:04d}"
    source = f"bench/source/fact-{token}.txt"
    return {
        "kind": "fact",
        "scope": "project",
        "title": f"Bench project fact {token} row",
        "summary": f"Numbered project fact {token} records one distinct bench observation for the save path.",
        "reason": "Kept as a stable project fact for the latency baseline.",
        "evidence": [source],
        "fields": {"source": source},
        "context": {"project_id": project_id},
    }


def check_fact_shape():
    body = fact_body(7, "proj_same_length_id")
    if len(body["title"]) < 8 or len(body["summary"]) < 20 or len(body["reason"]) < 20:
        raise RuntimeError("fact is below the save quality minimum")
    if not body["evidence"] or not body["fields"].get("source"):
        raise RuntimeError("fact is missing source evidence")
    if "session_id" in body or "supersedes" in body:
        raise RuntimeError("fact includes session_id or supersedes")
    sizes = [len(json.dumps(fact_body(n, "proj_same_length_id"), sort_keys=True, separators=(",", ":"))) for n in (0, 621)]
    if sizes[0] != sizes[1]:
        raise RuntimeError("payload size is not fixed")


def accept_receipt(body, seen):
    if not isinstance(body, dict):
        raise RuntimeError("receipt was not an object")
    ident = body.get("id")
    if not isinstance(ident, str) or not ident:
        raise RuntimeError("receipt missing id")
    if body.get("deduplicated") is not False or ident in seen:
        raise RuntimeError("duplicate receipt")
    seen.add(ident)
    return ident


def check_receipt_rules():
    seen = set()
    accept_receipt({"id": "mem_a", "deduplicated": False}, seen)
    try:
        accept_receipt({"id": "mem_a", "deduplicated": False}, seen)
    except RuntimeError:
        pass
    else:
        raise RuntimeError("duplicate receipt self-check failed")
    try:
        accept_receipt({"id": "mem_b", "deduplicated": True}, set())
    except RuntimeError:
        pass
    else:
        raise RuntimeError("deduplicated receipt self-check failed")
    try:
        accept_receipt({}, set())
    except RuntimeError:
        return
    raise RuntimeError("missing receipt self-check failed")


def resolve_model_dir(explicit):
    model_dir = None
    for candidate in (explicit, os.environ.get("CAIRN_BENCH_EMBEDDING_MODEL_DIR"),
                      os.environ.get("CAIRN_TEST_EMBEDDING_MODEL_DIR"), str(DEFAULT_MODEL_DIR)):
        if candidate and (Path(candidate) / "model.onnx").is_file():
            model_dir = Path(candidate)
            break
    if model_dir is None:
        raise RuntimeError("embedding model not found")
    return model_dir


def psql(container, script):
    done = subprocess.run(
        ["docker", "exec", "-i", container, "psql", "-U", "bench", "-d", "bench", "-v", "ON_ERROR_STOP=1", "-q", "-tA"],
        input=script, text=True, capture_output=True)
    if done.returncode != 0:
        raise RuntimeError(done.stderr.strip() or "psql failed")
    return done.stdout.strip()


def queue_counts(container):
    lines = [line for line in psql(container, _QUEUE_SQL).splitlines() if line.strip()]
    if len(lines) != 1 or lines[0].count("|") != 1:
        raise RuntimeError("queue count query did not return one row")
    queued, running = lines[0].split("|")
    return int(queued), int(running)


def requeue_seeds(container, memory_ids):
    if len(memory_ids) != SEED_COUNT:
        raise RuntimeError("refusing to requeue a partial seed set")
    array = "ARRAY[" + ",".join(quote_id(memory_id) for memory_id in memory_ids) + "]::text[]"
    values = ",".join("(" + quote_id(job_id()) + "," + quote_id(memory_id) + ")" for memory_id in memory_ids)
    # Lock pending and running embed rows so a claim cannot start on a seed this transaction clears.
    psql(container, f"""
SET search_path TO cairn, public;
BEGIN;
SELECT j.job_id FROM jobs j
 WHERE j.kind = 'embed' AND j.job_key = ANY({array}) AND j.status IN ('pending', 'running')
 FOR UPDATE;
UPDATE memories AS m
   SET embedding = NULL, embedding_model = NULL, embedding_source = NULL
 WHERE m.memory_id = ANY({array})
   AND NOT EXISTS (
        SELECT 1 FROM jobs AS j
         WHERE j.kind = 'embed' AND j.job_key = m.memory_id AND j.status = 'running');
INSERT INTO jobs (job_id, kind, job_key)
SELECT v.job_id, 'embed', v.memory_id
  FROM (VALUES {values}) AS v(job_id, memory_id)
 WHERE NOT EXISTS (
        SELECT 1 FROM jobs AS j
         WHERE j.kind = 'embed' AND j.job_key = v.memory_id AND j.status = 'running')
ON CONFLICT (kind, job_key) WHERE status = 'pending' DO NOTHING;
COMMIT;
""")


def settle_jobs(http, account, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        jobs = http.call("/admin/jobs", token=account)
        if jobs["quarantined"]:
            raise RuntimeError("quarantined jobs")
        if jobs["pending"] == 0 and jobs["running"] == 0:
            return
        time.sleep(0.2)
    raise RuntimeError(f"jobs did not settle in {seconds} seconds")


def reject_if_quarantined(http, account):
    jobs = http.call("/admin/jobs", token=account)
    if jobs["quarantined"]:
        raise RuntimeError("quarantined jobs")
    return jobs


def save_one(http, device, number, project_id, seen):
    started = time.perf_counter_ns()
    body = http.call("/remember", fact_body(number, project_id), device)
    elapsed = round((time.perf_counter_ns() - started) / 1_000_000, 1)
    accept_receipt(body, seen)
    return elapsed


def scenario_result(elapsed_ms, before, after, running_before, running_after, failures):
    if (len(elapsed_ms) != SAMPLE_COUNT or len(before) != SAMPLE_COUNT or len(after) != SAMPLE_COUNT
            or len(running_before) != SAMPLE_COUNT or len(running_after) != SAMPLE_COUNT or failures != 0):
        raise RuntimeError("sample count self-check failed")
    p50 = nearest_rank(elapsed_ms, 0.50)
    p95 = nearest_rank(elapsed_ms, 0.95)
    if p50 not in elapsed_ms or p95 not in elapsed_ms:
        raise RuntimeError("percentile was not a sample")
    return {
        "elapsed_ms": elapsed_ms,
        "queue_depth_before": before,
        "queue_depth_after": after,
        "running_before": running_before,
        "running_after": running_after,
        "p50_ms": p50,
        "p95_ms": p95,
        "failure_count": failures,
    }


def run_save_scenario(name, server_exe, cairn, model_dir):
    work = Path(tempfile.mkdtemp(prefix=f"cairn-save-latency-{name}."))
    container = server = None
    log = None
    try:
        container = run(["docker", "run", "-d", "--rm", "-e", "POSTGRES_PASSWORD=bench", "-e", "POSTGRES_USER=bench", "-e", "POSTGRES_DB=bench", "-p", "127.0.0.1::5432", IMAGE]).stdout.strip()
        port = run(["docker", "port", container, "5432/tcp"]).stdout.split(":")[-1].strip()
        ready = 0
        for _ in range(300):
            probe = subprocess.run(["docker", "exec", container, "psql", "-U", "bench", "-d", "bench", "-tAc", "select 1"], capture_output=True)
            ready = ready + 1 if probe.returncode == 0 else 0
            if ready >= 3:
                break
            time.sleep(0.5)
        else:
            raise RuntimeError("postgres did not become ready")
        pg_version = psql(container, "SHOW server_version")
        env = {k: v for k, v in os.environ.items() if not k.startswith(("CAIRN_", "ORCA_"))}
        env["GIT_CEILING_DIRECTORIES"] = str(work.resolve())
        env.update(HOME=str(work / "home"), XDG_CONFIG_HOME=str(work / "config"), CAIRN_NO_UPDATE_CHECK="1", GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_SYSTEM="/dev/null", GIT_AUTHOR_NAME="bench", GIT_AUTHOR_EMAIL="bench@example.test", GIT_COMMITTER_NAME="bench", GIT_COMMITTER_EMAIL="bench@example.test")
        (work / "home").mkdir()
        server_port = free_port()
        base = f"http://127.0.0.1:{server_port}"
        log = (work / "server.log").open("w")
        server = subprocess.Popen([server_exe, "--database-url", f"postgres://bench:bench@127.0.0.1:{port}/bench", "--bind", f"127.0.0.1:{server_port}", "--embedding-model-dir", str(model_dir)], env=env, stdout=log, stderr=subprocess.STDOUT)
        http = Http(base + "/cairn-memory")
        health = None
        for _ in range(600):
            try:
                health = http.call("/health")
                break
            except (urllib.error.URLError, OSError):
                if server.poll() is not None:
                    raise RuntimeError("server exited: " + (work / "server.log").read_text()[-2000:])
                time.sleep(0.1)
        else:
            raise RuntimeError("server did not become ready")
        if health.get("semantic_search") != "enabled":
            raise RuntimeError("semantic health missing")
        account = http.call("/auth/bootstrap", {"email": "bench@example.test", "password": PASSWORD})["token"]
        device = http.call("/devices/register", {"name": "bench"}, account)["token"]
        subprocess.run([cairn, "setup", base], input=device + "\n", text=True, env=env, check=True, capture_output=True)
        repo = work / "repo"
        repo.mkdir()
        run(["git", "init", "-q", "-b", "main"], cwd=repo, env=env)
        (repo / "src").mkdir()
        (repo / "src/a.ts").write_text("a\n")
        run(["git", "add", "."], cwd=repo, env=env)
        run(["git", "commit", "-qm", "init"], cwd=repo, env=env)
        run([cairn, "init", "Write bench"], cwd=repo, env=env)
        project_id = json.loads((repo / ".cairn/project.json").read_text())["project_id"]
        seen = set()
        seed_ids = []
        print(f"{name}: seeding {SEED_COUNT}", flush=True)
        for number in range(SEED_COUNT):
            save_one(http, device, number, project_id, seen)
            seed_ids.append(next(iter(seen - set(seed_ids))))
        if len(seed_ids) != SEED_COUNT or len(seen) != SEED_COUNT:
            raise RuntimeError("seed count self-check failed")
        print(f"{name}: settling seeds", flush=True)
        settle_jobs(http, account, 20 * 60)
        if name == "backlog":
            requeue_seeds(container, seed_ids)
            depth, _running = queue_counts(container)
            if depth < BACKLOG_MIN:
                raise RuntimeError(f"backlog precondition failed: queue {depth}")
        for number in range(SEED_COUNT, SEED_COUNT + WARMUPS):
            if name == "idle":
                settle_jobs(http, account, 60)
            else:
                depth, _running = queue_counts(container)
                if depth < BACKLOG_MIN:
                    requeue_seeds(container, seed_ids)
            save_one(http, device, number, project_id, seen)
        elapsed_ms, before, after, running_before, running_after = [], [], [], [], []
        failures = 0
        for number in range(SEED_COUNT + WARMUPS, SEED_COUNT + WARMUPS + SAMPLE_COUNT):
            if name == "idle":
                settle_jobs(http, account, 60)
                depth, running = queue_counts(container)
                jobs = reject_if_quarantined(http, account)
                if depth != 0 or running != 0 or jobs["pending"] or jobs["running"]:
                    raise RuntimeError(f"idle precondition failed: queue {depth} running {running}")
            else:
                depth, running = queue_counts(container)
                if depth < BACKLOG_MIN:
                    requeue_seeds(container, seed_ids)
                    depth, running = queue_counts(container)
                reject_if_quarantined(http, account)
                if depth < BACKLOG_MIN:
                    raise RuntimeError(f"backlog precondition failed: queue {depth} running {running}")
            before.append(depth)
            running_before.append(running)
            try:
                elapsed_ms.append(save_one(http, device, number, project_id, seen))
            except Exception:
                failures += 1
                raise
            depth, running = queue_counts(container)
            after.append(depth)
            running_after.append(running)
            reject_if_quarantined(http, account)
        result = scenario_result(elapsed_ms, before, after, running_before, running_after, failures)
        print(f"{name}: samples {len(elapsed_ms)} p50 {result['p50_ms']} p95 {result['p95_ms']}", flush=True)
        return result, pg_version
    except Exception as err:
        tail = ""
        if log is not None:
            log.flush()
        log_path = work / "server.log"
        if log_path.is_file():
            tail = log_path.read_text()[-2000:]
        raise RuntimeError(f"{name} failed: {err}\n{tail}") from err
    finally:
        if log is not None:
            log.close()
        if server:
            server.terminate()
            try:
                server.wait(timeout=10)
            except subprocess.TimeoutExpired:
                server.kill()
        if container:
            subprocess.run(["docker", "rm", "-fv", container], capture_output=True)
        shutil.rmtree(work, ignore_errors=True)


def cpu_name():
    if platform.system() == "Darwin":
        return run(["sysctl", "-n", "machdep.cpu.brand_string"]).stdout.strip()
    return platform.processor() or platform.machine()


def save_latency(args):
    check_percentile()
    check_receipt_rules()
    check_fact_shape()
    model_dir = resolve_model_dir(args.model_dir)
    checksum = hashlib.sha256((model_dir / "model.onnx").read_bytes()).hexdigest()
    if not args.skip_build:
        run(["cargo", "build", "-q", "-p", "cairn-server", "-p", "cairn-client"], cwd=ROOT)
    target = json.loads(run(["cargo", "metadata", "--format-version", "1", "--no-deps"], cwd=ROOT).stdout)["target_directory"]
    server_exe, cairn = f"{target}/debug/cairn-server", f"{target}/debug/cairn"
    scenarios = {}
    pg_version = None
    for name in ("idle", "backlog"):
        result, version = run_save_scenario(name, server_exe, cairn, model_dir)
        if pg_version is None:
            pg_version = version
        elif pg_version != version:
            raise RuntimeError("postgres version differed between scenarios")
        scenarios[name] = result
    document = {
        "git_sha": run(["git", "rev-parse", "HEAD"], cwd=ROOT).stdout.strip(),
        "git_dirty": run(["git", "status", "--porcelain"], cwd=ROOT).stdout.strip() != "",
        "mode": "save-latency",
        "build_profile": "debug",
        "os": platform.system(),
        "arch": platform.machine(),
        "cpu": cpu_name(),
        "pg_version": pg_version,
        "pg_image": IMAGE,
        "model_checksum": checksum,
        "seed_count": SEED_COUNT,
        "warmups": WARMUPS,
        "sample_count": SAMPLE_COUNT,
        "backlog_min_target": BACKLOG_MIN,
        "scenarios": scenarios,
    }
    blob = json.dumps(document)
    if any(banned in blob for banned in ("postgres://", "Bearer ", PASSWORD, str(Path.home()), "Bench project fact", "latency baseline")):
        raise RuntimeError("result includes a credential, path, or payload text")
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(document, indent=2) + "\n")
    written = out.read_text()
    if any(banned in written for banned in ("postgres://", "Bearer ", PASSWORD, str(Path.home()), "Bench project fact", "latency baseline")):
        out.unlink()
        raise RuntimeError("result file includes a credential, path, or payload text")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--skip-build", action="store_true")
    parser.add_argument("--save-latency", action="store_true")
    parser.add_argument("--model-dir")
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    if args.save_latency:
        return save_latency(args)
    started = time.monotonic()
    fixture = json.loads((ROOT / "bench/fixtures/write-sessions.json").read_text())
    if not args.skip_build:
        run(["cargo", "build", "-q", "-p", "cairn-server", "-p", "cairn-client"], cwd=ROOT)
    target = json.loads(run(["cargo", "metadata", "--format-version", "1", "--no-deps"], cwd=ROOT).stdout)["target_directory"]
    server_exe, cairn = f"{target}/debug/cairn-server", f"{target}/debug/cairn"
    work = Path(tempfile.mkdtemp(prefix="cairn-write-bench."))
    container = server = None
    try:
        container = run(["docker", "run", "-d", "--rm", "-e", "POSTGRES_PASSWORD=bench", "-e", "POSTGRES_USER=bench", "-e", "POSTGRES_DB=bench", "-p", "127.0.0.1::5432", IMAGE]).stdout.strip()
        port = run(["docker", "port", container, "5432/tcp"]).stdout.split(":")[-1].strip()
        ready = 0
        for _ in range(300):
            probe = subprocess.run(["docker", "exec", container, "psql", "-U", "bench", "-d", "bench", "-tAc", "select 1"], capture_output=True)
            ready = ready + 1 if probe.returncode == 0 else 0
            if ready >= 3:
                break
            time.sleep(0.5)
        else:
            raise RuntimeError("postgres did not become ready")
        env = {k: v for k, v in os.environ.items() if not k.startswith(("CAIRN_", "ORCA_"))}
        env["GIT_CEILING_DIRECTORIES"] = str(work.resolve())
        env.update(HOME=str(work / "home"), XDG_CONFIG_HOME=str(work / "config"), CAIRN_NO_UPDATE_CHECK="1", GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_SYSTEM="/dev/null", GIT_AUTHOR_NAME="bench", GIT_AUTHOR_EMAIL="bench@example.test", GIT_COMMITTER_NAME="bench", GIT_COMMITTER_EMAIL="bench@example.test")
        (work / "home").mkdir()
        server_port = free_port()
        base = f"http://127.0.0.1:{server_port}"
        with (work / "server.log").open("w") as log:
            server = subprocess.Popen([server_exe, "--database-url", f"postgres://bench:bench@127.0.0.1:{port}/bench", "--bind", f"127.0.0.1:{server_port}"], env=env, stdout=log, stderr=subprocess.STDOUT)
        http = Http(base + "/cairn-memory")
        for _ in range(600):
            try:
                http.call("/health")
                break
            except (urllib.error.URLError, OSError):
                if server.poll() is not None:
                    raise RuntimeError("server exited: " + (work / "server.log").read_text())
                time.sleep(0.1)
        else:
            raise RuntimeError("server did not become ready")
        account = http.call("/auth/bootstrap", {"email": "bench@example.test", "password": PASSWORD})["token"]
        device = http.call("/devices/register", {"name": "bench"}, account)["token"]
        subprocess.run([cairn, "setup", base], input=device + "\n", text=True, env=env, check=True, capture_output=True)
        config = work / "config/cairn/config.json"
        repo = work / "repo"
        repo.mkdir()
        run(["git", "init", "-q", "-b", "main"], cwd=repo, env=env)
        (repo / "src").mkdir()
        (repo / "src/a.ts").write_text("a\n")
        (repo / "src/old.ts").write_text("old\n")
        (repo / "src/sub.ts").write_text("a\n")
        run(["git", "add", "."], cwd=repo, env=env)
        run(["git", "commit", "-qm", "init"], cwd=repo, env=env)
        run([cairn, "init", "Write bench"], cwd=repo, env=env)
        project = json.loads((repo / ".cairn/project.json").read_text())["project_id"]
        plain = work / "plain"
        plain.mkdir()
        run([cairn, "init", "Plain bench"], cwd=plain, env=env)
        plain_project = json.loads((plain / ".cairn/project.json").read_text())["project_id"]

        def settle():
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline:
                jobs = http.call("/admin/jobs", token=account)
                if jobs["quarantined"]:
                    raise RuntimeError(f"quarantined jobs: {jobs['quarantine']}")
                if jobs["pending"] == jobs["running"] == 0:
                    return
                time.sleep(0.2)
            raise RuntimeError("jobs did not settle in 60 seconds")

        def rows(project_id):
            return http.call(f"/memories?project_id={project_id}&limit=100", token=device)

        def session(name, events, cwd, automated=False):
            outputs = []
            for item in events:
                item = dict(item)
                event = item.pop("event")
                if automated and event == "Stop":
                    item["agent_id"] = "bench-agent"
                if name == "work" and item.get("tool_input", {}).get("command") == "rm src/old.ts":
                    (repo / "src/old.ts").unlink()
                payload = dict(item, hook_event_name=event, session_id="write-" + name, cwd=str(cwd))
                event_env = dict(env, CAIRN_SESSION_ORIGIN="automation") if automated else env
                result = subprocess.run([cairn, "hook", event, "--agent", "claude", "--config", str(config)], input=json.dumps(payload), text=True, capture_output=True, env=event_env, timeout=30, check=True)
                reply = json.loads(result.stdout) if result.stdout.strip() else {}
                output = reply.get("reason", "") if event == "Stop" else reply.get("hookSpecificOutput", {}).get("additionalContext", "")
                outputs.append((event, output))
            # Every scripted session ends, also one that is expected to save nothing.
            wait_for_session_end(lambda query: psql(container, query), "write-" + name)
            settle()
            return outputs

        work_out = session("work", fixture["work"], repo)
        work_rows = rows(project)
        handoffs = [m for m in work_rows if m["kind"] == "handoff"]
        handoff = http.call(f"/memories/{handoffs[0]['id']}", token=device) if len(handoffs) == 1 else {}
        notes = [m for m in work_rows if m["kind"] in ("decision", "gotcha")]
        digest = [m for m in work_rows if m["kind"] == "note" and m["title"].startswith("Session ")]
        work_stops = [out for event, out in work_out if event == "Stop"]
        chat_out = session("chat", fixture["chat"], repo)
        chat_handoffs = [m for m in rows(project) if m["kind"] == "handoff" and m["status"] == "active"]
        sub_out = session("subagent", fixture["subagent"], repo, automated=True)
        sub_rows = rows(project)
        sub_handoffs = [m for m in sub_rows if m["kind"] == "handoff" and m["status"] == "active"]
        work_ids = {m["id"] for m in work_rows}
        sub_reports = http.call(f"/projects/{project}/sessions", token=device)
        sub_report = next((r for r in sub_reports if r["session_id"] == "write-subagent"), {})
        held_rows = http.call(f"/memories?project_id={project}&status=held&limit=100", token=device)
        held_notes = [m for m in held_rows if m["id"] not in work_ids and m["kind"] in ("decision", "gotcha")]
        session("no-git", fixture["no-git"], plain)
        plain_rows = rows(plain_project)
        reports = http.call(f"/projects/{plain_project}/sessions", token=device)
        injected_bytes = sum(len(out.encode("utf-8")) for _, out in work_out)
        handoff_fields = handoff.get("fields", {})
        checks = {
            "W1": bool(any(m["kind"] == "decision" for m in notes) and any(m["kind"] == "gotcha" for m in notes) and all(m["scope"] == "project" and m["rank"] == "candidate" for m in notes)),
            "W2": (len(digest) == 0 and "src/a.ts" in handoff_fields.get("files", [])
                   and "Last run: `rm src/old.ts` passed" in handoff.get("summary", "")),
            "W3": (handoff_fields.get("next_steps") == ["next: wire the web report"]
                   and handoff_fields.get("files") == ["src/a.ts"]),
            "W4": len(work_stops) == 2 and "rule" in work_stops[0].lower() and "never edit migrations" in work_stops[0].lower() and not work_stops[1],
            "W5": not any(out for event, out in chat_out if event == "Stop") and len(chat_handoffs) == 1 and chat_handoffs[0]["id"] == handoff.get("id"),
            "W6": (not any(out for event, out in sub_out if event == "Stop")
                   and len(sub_handoffs) == 1 and sub_handoffs[0]["id"] == handoff.get("id")
                   and sub_report.get("notes_written", 0) >= 1 and sub_report.get("digest_written") is False
                   and not any(m["kind"] == "note" and m["title"].startswith("Session ") for m in sub_rows + held_rows)
                   and bool(held_notes) and all(m["scope"] == "project" and m["status"] == "held" and m["rank"] == "candidate" for m in held_notes)
                   and {m["id"] for m in sub_rows if m["id"] in {n["id"] for n in notes} and m["rank"] == "candidate"}
                   == {n["id"] for n in notes}),
            "W7": any(r["session_id"] == "write-no-git" and r["captures"] >= 2 for r in reports) and any(m["kind"] == "handoff" and "(1 outside the project)" in m["summary"] for m in plain_rows),
            "W8": injected_bytes <= 645 + 55,  # measured work-session output plus 55 bytes
        }
        result = {"checks": checks, "counts": {"work_notes": len(notes), "work_digest": len(digest), "injected_bytes": injected_bytes, "subagent_notes_written": sub_report.get("notes_written", 0)}, "runtime_seconds": round(time.monotonic() - started, 2)}
        Path(args.out).write_text(json.dumps(result, indent=2) + "\n")
        for name, passed in checks.items():
            print(f"{name}: {'PASS' if passed else 'FAIL'}")
        print(f"hook bytes: {injected_bytes}; runtime: {result['runtime_seconds']}s")
        return 0 if all(checks.values()) else 1
    finally:
        if server:
            server.terminate()
            try:
                server.wait(timeout=10)
            except subprocess.TimeoutExpired:
                server.kill()  # still clean up the container and temp dir below
        if container:
            subprocess.run(["docker", "rm", "-fv", container], capture_output=True)
        shutil.rmtree(work)


if __name__ == "__main__":
    raise SystemExit(main())
