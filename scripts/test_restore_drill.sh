#!/bin/sh
# Backup/restore drill for D9-ADMIN-4 and D10-ADMIN-1..3.
# pg_dump and pg_restore run inside the test container: the host has no client
# tools, and CI's Postgres is a service container this cargo test must not
# require. One dump is restored into an empty sibling and reused for all four
# assertions. The source database is never the restore target.
set -eu

if [ "${CAIRN_TEST_REQUIRE_DB:-}" != "1" ] || [ -z "${CAIRN_TEST_DATABASE_URL:-}" ]; then
  printf '%s\n' "CAIRN_TEST_REQUIRE_DB=1 and CAIRN_TEST_DATABASE_URL are required" >&2
  exit 1
fi

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
container=${CAIRN_JRNY_CONTAINER:-cairn-jrny-test}
port=${CAIRN_JRNY_PORT:-55448}
bin="$root/target/debug/cairn-server"
work=$(mktemp -d)
server_pid=
userinfo=${CAIRN_TEST_DATABASE_URL#*://}
userinfo=${userinfo%%@*}
hostport=${CAIRN_TEST_DATABASE_URL#*@}
hostport=${hostport%%/*}
src_url="postgres://${userinfo}@${hostport}/cairn_jrny_src"
dst_url="postgres://${userinfo}@${hostport}/cairn_jrny_dst"

sql() {
  docker exec "$container" psql -U cairn -d "$1" -v ON_ERROR_STOP=1 -Atc "$2"
}

drop_db() {
  docker exec "$container" psql -U cairn -d postgres -v ON_ERROR_STOP=1 -c \
    "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '$1' AND pid <> pg_backend_pid();" \
    >/dev/null
  docker exec "$container" psql -U cairn -d postgres -v ON_ERROR_STOP=1 -c \
    "DROP DATABASE IF EXISTS $1;" >/dev/null
}

stop_server() {
  if [ -n "$server_pid" ]; then
    kill "$server_pid" 2>/dev/null || true
    wait "$server_pid" 2>/dev/null || true
    server_pid=
  fi
}

cleanup() {
  stop_server
  docker exec "$container" rm -f /tmp/cairn-jrny.dump >/dev/null 2>&1 || true
  drop_db cairn_jrny_src || true
  drop_db cairn_jrny_dst || true
  rm -rf "$work"
}
trap cleanup EXIT

if ! docker exec "$container" pg_isready -U cairn >/dev/null 2>&1; then
  printf '%s\n' "container $container is not accepting connections" >&2
  exit 1
fi

if [ ! -x "$bin" ]; then
  cargo build -q -p cairn-server --manifest-path "$root/Cargo.toml"
fi

drop_db cairn_jrny_src
drop_db cairn_jrny_dst
docker exec "$container" psql -U cairn -d postgres -v ON_ERROR_STOP=1 -c \
  "CREATE DATABASE cairn_jrny_src;" >/dev/null

start_server() {
  stop_server
  "$bin" --database-url "$1" --schema cairn --bind "127.0.0.1:${port}" >"$work/server.log" 2>&1 &
  server_pid=$!
  # A loaded machine can take longer than 10s to accept the first health check.
  # This waits for the process, and stops early if it has already exited.
  i=0
  while [ "$i" -lt 300 ]; do
    if curl -fsS "http://127.0.0.1:${port}/cairn-memory/health" >/dev/null 2>&1; then
      return 0
    fi
    if ! kill -0 "$server_pid" 2>/dev/null; then
      break
    fi
    i=$((i + 1))
    sleep 0.2
  done
  printf '%s\n' "cairn-server did not become ready" >&2
  cat "$work/server.log" >&2
  exit 1
}

snapshot() {
  {
    sql "$1" "SELECT extversion FROM pg_extension WHERE extname = 'vector';"
    sql "$1" "SELECT version FROM cairn.schema_version ORDER BY version;"
    sql "$1" "SELECT count(*) FROM cairn.projects;"
    sql "$1" "SELECT count(*) FROM cairn.memories;"
  } >"$2"
}

start_server "$src_url"
CAIRN_DRILL_URL="http://127.0.0.1:${port}" CAIRN_DRILL_MODE=seed CAIRN_DRILL_EXPECT="$work/expect.json" \
  python3 - "$work/expect.json" <<'PY'
import json, os, sys, urllib.error, urllib.request

base = os.environ["CAIRN_DRILL_URL"]
password = "correct horse battery staple"
expect_path = os.environ["CAIRN_DRILL_EXPECT"]

def call(method, path, body=None, token=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(base + "/cairn-memory/" + path, data=data, method=method)
    request.add_header("content-type", "application/json")
    if token:
        request.add_header("authorization", "Bearer " + token)
    try:
        with urllib.request.urlopen(request) as response:
            raw = response.read()
            return response.status, json.loads(raw) if raw else None
    except urllib.error.HTTPError as error:
        raw = error.read()
        parsed = json.loads(raw) if raw else None
        return error.code, parsed

def must(status, reply, ok=(200,)):
    if status not in ok:
        raise SystemExit(f"{status} {reply}")
    return reply

def save(token, body):
    reply = must(*call("POST", "remember", body, token))
    return reply["id"]

def rule(title, summary, scope, project=None):
    body = {
        "kind": "rule",
        "scope": scope,
        "title": title,
        "summary": summary,
        "reason": "The restore drill needs a reason that is long enough.",
    }
    if project:
        body["context"] = {"project_id": project, "repository": "local:e2e-journey", "branch": "main"}
    return body

admin = must(*call("POST", "auth/bootstrap", {"email": "admin@example.test", "password": password}))
admin_web = admin["token"]
must(*call("POST", "auth/register", {"email": "member@example.test", "password": password}, admin_web))
member_web = must(*call("POST", "auth/login", {"email": "member@example.test", "password": password}))["token"]

def device(web, name):
    reply = must(*call("POST", "devices/register", {"name": name}, web))
    return reply["token"], reply["device"]["device_id"]

admin_token, _ = device(admin_web, "admin-main")
member_token, _ = device(member_web, "member-main")
laptop_old, laptop_id = device(admin_web, "laptop")
phone_token, phone_id = device(admin_web, "phone")

project = must(*call("POST", "projects/init", {"repository": "local:e2e-journey", "name": "E2E Journey"}, admin_token))["project_id"]
must(*call("POST", "projects/init", {"project_id": project, "repository": "local:e2e-journey"}, member_token))

admin_private = save(admin_token, rule("Private admin canary", "The private admin canary stays on that account.", "personal"))
member_private = save(member_token, rule("Private member canary", "The private member canary stays on that account.", "personal"))
shared = save(admin_token, rule("Shared journey canary", "The shared journey canary is visible to members.", "project", project))
global_id = save(admin_token, rule("Observatory Thursday tour", "The observatory runs a public tour every Thursday.", "global"))

active_body = rule("Active journey lesson", "The active journey lesson is saved again on purpose.", "project", project)
active = save(admin_token, active_body)
again = must(*call("POST", "remember", active_body, admin_token))
if again["id"] != active or again["deduplicated"] is not True:
    raise SystemExit(f"pre-dump dedupe {again}")

old_body = rule("Old journey claim", "The old journey claim is replaced before the dump.", "project", project)
old = save(admin_token, old_body)
successor_body = rule("New journey claim", "The new journey claim replaces the old one.", "project", project)
successor_body["supersedes"] = old
successor = save(admin_token, successor_body)

forgotten_body = rule("Forgotten journey sentinel", "The forgotten journey sentinel must not come back.", "project", project)
forgotten = save(admin_token, forgotten_body)
must(*call("POST", "forget", {"id": forgotten}, admin_token), ok=(200,))

chain_a = save(admin_token, rule("Chain quartz predecessor", "The predecessor text stays in the dump.", "project", project))
chain_b_body = rule("Chain quartz middle", "The middle text is forgotten only after the dump.", "project", project)
chain_b_body["supersedes"] = chain_a
chain_b = save(admin_token, chain_b_body)
chain_c_body = rule("Chain quartz successor", "The successor text stays in the dump.", "project", project)
chain_c_body["supersedes"] = chain_b
chain_c = save(admin_token, chain_c_body)

rotated = must(*call("POST", "devices/rotate", {"device_id": laptop_id}, admin_web))
laptop_now = rotated["token"]
must(*call("POST", "devices/revoke", {"device_id": phone_id}, admin_web))

def search(token, query):
    status, reply = call("POST", "search", {"query": query, "context": {"project_id": project}}, token)
    if status != 200:
        return status, []
    return status, sorted(row["id"] for row in reply["results"])

queries = [
    "Private admin canary",
    "Private member canary",
    "Shared journey canary",
    "Observatory Thursday tour",
]
expect = {
    "project": project,
    "admin_token": admin_token,
    "member_token": member_token,
    "laptop_old": laptop_old,
    "laptop_now": laptop_now,
    "phone_token": phone_token,
    "admin_private": admin_private,
    "member_private": member_private,
    "shared": shared,
    "global_id": global_id,
    "active": active,
    "active_body": active_body,
    "old": old,
    "successor": successor,
    "forgotten": forgotten,
    "forgotten_body": forgotten_body,
    "chain_a": chain_a,
    "chain_b": chain_b,
    "chain_c": chain_c,
    "admin_search": {query: search(admin_token, query) for query in queries},
    "member_search": {query: search(member_token, query) for query in queries},
}
checks = [
    ("admin", "Private admin canary", admin_private, True),
    ("admin", "Private member canary", member_private, False),
    ("admin", "Shared journey canary", shared, True),
    ("admin", "Observatory Thursday tour", global_id, True),
    ("member", "Private member canary", member_private, True),
    ("member", "Private admin canary", admin_private, False),
    ("member", "Shared journey canary", shared, True),
    ("member", "Observatory Thursday tour", global_id, True),
]
for who, query, memory_id, present in checks:
    status, ids = expect[f"{who}_search"][query]
    if status != 200 or (memory_id in ids) != present:
        raise SystemExit(f"pre-dump {who} {query}: {status} {ids}")
with open(expect_path, "w", encoding="utf-8") as handle:
    json.dump(expect, handle)
print("seeded")
PY

snapshot cairn_jrny_src "$work/src.snap"
stop_server

docker exec "$container" sh -c 'umask 077; pg_dump --format=custom --file=/tmp/cairn-jrny.dump --dbname=cairn_jrny_src -U cairn'

# D16-CUR-7. The dump is the pre-forget chain. Forget B only on the source.
start_server "$src_url"
CAIRN_DRILL_URL="http://127.0.0.1:${port}" CAIRN_DRILL_EXPECT="$work/expect.json" python3 - <<'PY'
import json, os, urllib.error, urllib.request

base = os.environ["CAIRN_DRILL_URL"]
expect = json.load(open(os.environ["CAIRN_DRILL_EXPECT"], encoding="utf-8"))

def call(method, path, body=None, token=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(base + "/cairn-memory/" + path, data=data, method=method)
    request.add_header("content-type", "application/json")
    if token:
        request.add_header("authorization", "Bearer " + token)
    try:
        with urllib.request.urlopen(request) as response:
            raw = response.read()
            return response.status, json.loads(raw) if raw else None
    except urllib.error.HTTPError as error:
        raw = error.read()
        parsed = json.loads(raw) if raw else None
        return error.code, parsed

status, forgot = call("POST", "forget", {"id": expect["chain_b"]}, expect["admin_token"])
if status != 200:
    raise SystemExit(f"forget middle {status} {forgot}")
status, got = call("POST", "get", {"ids": [expect["chain_a"], expect["chain_b"], expect["chain_c"]]}, expect["admin_token"])
text = json.dumps(got)
problems = []
if status != 200 or expect["chain_b"] not in got.get("missing", []) or "Chain quartz middle" in text:
    problems.append(f"source get {status} {got}")
if problems:
    print("d16_cur_7_source_denies_forgotten_middle FAIL")
    raise SystemExit("\n".join(problems))
print("d16_cur_7_source_denies_forgotten_middle PASS")
PY
stop_server
docker exec "$container" pg_restore --list /tmp/cairn-jrny.dump >"$work/restore.list"
if [ ! -s "$work/restore.list" ]; then
  printf '%s\n' "pg_restore --list produced an empty archive listing" >&2
  exit 1
fi
docker exec "$container" psql -U cairn -d postgres -v ON_ERROR_STOP=1 -c \
  "CREATE DATABASE cairn_jrny_dst;" >/dev/null
docker exec "$container" pg_restore --exit-on-error --single-transaction --no-owner --no-privileges \
  --dbname=cairn_jrny_dst -U cairn /tmp/cairn-jrny.dump
snapshot cairn_jrny_dst "$work/dst.snap"

start_server "$dst_url"
CAIRN_DRILL_URL="http://127.0.0.1:${port}" CAIRN_DRILL_MODE=check CAIRN_DRILL_EXPECT="$work/expect.json" \
  CAIRN_DRILL_SRC="$work/src.snap" CAIRN_DRILL_DST="$work/dst.snap" \
  python3 - <<'PY'
import json, os, sys, urllib.error, urllib.request

base = os.environ["CAIRN_DRILL_URL"]
expect = json.load(open(os.environ["CAIRN_DRILL_EXPECT"], encoding="utf-8"))
failures = []

def call(method, path, body=None, token=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(base + "/cairn-memory/" + path, data=data, method=method)
    request.add_header("content-type", "application/json")
    if token:
        request.add_header("authorization", "Bearer " + token)
    try:
        with urllib.request.urlopen(request) as response:
            raw = response.read()
            return response.status, json.loads(raw) if raw else None
    except urllib.error.HTTPError as error:
        raw = error.read()
        parsed = None
        if raw:
            try:
                parsed = json.loads(raw)
            except json.JSONDecodeError:
                parsed = raw.decode()
        return error.code, parsed

def search(token, query):
    status, reply = call("POST", "search", {"query": query, "context": {"project_id": expect["project"]}}, token)
    if status != 200:
        return status, []
    return status, sorted(row["id"] for row in reply["results"])

def report(name, problems):
    if problems:
        print(f"{name} FAIL")
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        failures.append(name)
    else:
        print(f"{name} PASS")

import sys

problems = []
src = open(os.environ["CAIRN_DRILL_SRC"], encoding="utf-8").read()
dst = open(os.environ["CAIRN_DRILL_DST"], encoding="utf-8").read()
if src != dst:
    problems.append(f"schema snapshot differs:\n{src}\n---\n{dst}")
status, got = call("GET", "memories/" + expect["shared"], token=expect["admin_token"])
if status != 200 or got.get("title") != "Shared journey canary":
    problems.append(f"GET shared {status} {got}")
status, found = search(expect["admin_token"], "Shared journey canary")
if status != 200 or expect["shared"] not in found:
    problems.append(f"search shared {status} {found}")
report("d9_admin_4_restore_matches_schema_counts_and_search", problems)

problems = []
for who, token_key in (("admin", "admin_token"), ("member", "member_token")):
    saved = expect[f"{who}_search"]
    for query, before in saved.items():
        status, ids = search(expect[token_key], query)
        if [status, ids] != before:
            problems.append(f"{who} search {query!r}: before {before}, after {[status, ids]}")
for token_key, hidden, label in (
    ("member_token", "admin_private", "Private admin canary"),
    ("admin_token", "member_private", "Private member canary"),
):
    status, got = call("POST", "get", {"ids": [expect[hidden]]}, expect[token_key])
    text = json.dumps(got)
    if status != 200 or expect[hidden] not in text or label in text:
        problems.append(f"denied get {label}: {status} {got}")
report("d10_admin_1_restored_visibility_matches_pre_dump", problems)

problems = []
for token_key, label in (("laptop_old", "rotated"), ("phone_token", "revoked")):
    status, got = call("POST", "search", {"query": "Shared journey canary"}, expect[token_key])
    if status != 401:
        problems.append(f"{label} bearer status {status} {got}")
status, found = search(expect["laptop_now"], "Shared journey canary")
if status != 200 or expect["shared"] not in found:
    problems.append(f"current bearer {status} {found}")
report("d10_admin_2_revoked_bearers_fail_after_restore", problems)

problems = []
status, got = call("POST", "get", {"ids": [expect["forgotten"], expect["successor"], expect["old"]]}, expect["admin_token"])
text = json.dumps(got)
if status != 200 or expect["forgotten"] not in got.get("missing", []) or "Forgotten journey sentinel" in text:
    problems.append(f"forgotten get {status} {got}")
if not any(row.get("id") == expect["successor"] for row in got.get("memories", [])):
    problems.append(f"successor missing {got}")
status, replay = call("POST", "remember", expect["forgotten_body"], expect["admin_token"])
if status != 409 or (replay or {}).get("error") != "forgotten":
    problems.append(f"forgotten replay {status} {replay}")
status, again = call("POST", "remember", expect["active_body"], expect["admin_token"])
if status != 200 or again.get("id") != expect["active"]:
    problems.append(f"active replay {status} {again}")
status, graph = call("GET", "graph", token=expect["admin_token"])
edges = graph.get("edges", []) if isinstance(graph, dict) else []
linked = any(
    edge.get("source_id") == expect["successor"] and edge.get("target_id") == expect["old"] and edge.get("relation") == "supersedes"
    for edge in edges
)
if status != 200 or not linked:
    problems.append(f"graph {status} {graph}")
report("d10_admin_3_forget_and_correction_survive_restore", problems)

problems = []
status, got = call("POST", "get", {"ids": [expect["chain_a"], expect["chain_b"], expect["chain_c"]]}, expect["admin_token"])
seen = {row.get("id"): row.get("title") for row in got.get("memories", [])} if isinstance(got, dict) else {}
if status != 200 or seen.get(expect["chain_b"]) != "Chain quartz middle":
    problems.append(f"restored middle {status} {got}")
if seen.get(expect["chain_a"]) != "Chain quartz predecessor" or seen.get(expect["chain_c"]) != "Chain quartz successor":
    problems.append(f"restored ends {seen}")
status, graph = call("GET", "graph", token=expect["admin_token"])
edges = graph.get("edges", []) if isinstance(graph, dict) else []
linked = [
    (edge.get("source_id"), edge.get("target_id"))
    for edge in edges
    if edge.get("relation") == "supersedes"
]
if (expect["chain_b"], expect["chain_a"]) not in linked or (expect["chain_c"], expect["chain_b"]) not in linked:
    problems.append(f"restored lineage {status} {linked}")
report("d16_cur_7_restored_chain_matches_pre_forget", problems)

if failures:
    raise SystemExit(1)
PY
