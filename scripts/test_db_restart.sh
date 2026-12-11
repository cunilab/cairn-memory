#!/bin/sh
# D12-OFF-1 and D12-OFF-2. A restart in the middle of a request cannot be timed,
# so this proves the invariant after the database restarts and the same request
# is sent again: one memory identity, and one committed forget. It does not prove
# what the in-flight HTTP call returned while Postgres was down.
set -eu

if [ "${CAIRN_TEST_REQUIRE_DB:-}" != "1" ] || [ -z "${CAIRN_TEST_DATABASE_URL:-}" ]; then
  printf '%s\n' "CAIRN_TEST_REQUIRE_DB=1 and CAIRN_TEST_DATABASE_URL are required" >&2
  exit 1
fi

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
container=${CAIRN_JRNY_RESTART_CONTAINER:-cairn-jrnyA-restart}
port=${CAIRN_JRNY_RESTART_PORT:-55454}
pg_port=${CAIRN_JRNY_RESTART_PG_PORT:-55453}
bin="$root/target/debug/cairn-server"
work=$(mktemp -d)
server_pid=
db_url="postgres://cairn:cairn@127.0.0.1:${pg_port}/postgres"

sql() {
  docker exec "$container" psql -U cairn -d postgres -v ON_ERROR_STOP=1 -Atc "$1"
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
  docker rm -fv "$container" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

if [ ! -x "$bin" ]; then
  cargo build -q -p cairn-server --manifest-path "$root/Cargo.toml"
fi

docker rm -fv "$container" >/dev/null 2>&1 || true
docker run -d --name "$container" \
  -e POSTGRES_USER=cairn -e POSTGRES_PASSWORD=cairn \
  -p "127.0.0.1:${pg_port}:5432" \
  pgvector/pgvector:pg17 >/dev/null

# The image starts Postgres twice during init. One success in that gap is not ready.
i=0
ready=0
while [ "$i" -lt 400 ]; do
  if docker exec "$container" pg_isready -U cairn -d postgres >/dev/null 2>&1; then
    ready=$((ready + 1))
    if [ "$ready" -ge 5 ]; then
      break
    fi
  else
    ready=0
  fi
  i=$((i + 1))
  sleep 0.2
done
if ! docker exec "$container" pg_isready -U cairn -d postgres >/dev/null 2>&1; then
  printf '%s\n' "container $container did not become ready" >&2
  docker logs "$container" >&2 || true
  exit 1
fi

start_server() {
  stop_server
  "$bin" --database-url "$db_url" --schema cairn --bind "127.0.0.1:${port}" >"$work/server.log" 2>&1 &
  server_pid=$!
  i=0
  while [ "$i" -lt 40 ]; do
    if curl -fsS "http://127.0.0.1:${port}/cairn-memory/health" >/dev/null 2>&1; then
      return 0
    fi
    if ! kill -0 "$server_pid" 2>/dev/null; then
      return 1
    fi
    i=$((i + 1))
    sleep 0.25
  done
  return 1
}

# The published port can answer before Postgres accepts an SSL startup.
ensure_server() {
  attempt=0
  while [ "$attempt" -lt 5 ]; do
    if start_server; then
      return 0
    fi
    attempt=$((attempt + 1))
    sleep 1
  done
  printf '%s\n' "cairn-server did not become ready" >&2
  cat "$work/server.log" >&2
  exit 1
}

wait_db() {
  i=0
  while [ "$i" -lt 200 ]; do
    if docker exec "$container" pg_isready -U cairn >/dev/null 2>&1; then
      return 0
    fi
    i=$((i + 1))
    sleep 0.2
  done
  printf '%s\n' "postgres did not accept connections after restart" >&2
  exit 1
}

restart_db() {
  docker restart "$container" >/dev/null
  wait_db
  if ! curl -fsS "http://127.0.0.1:${port}/cairn-memory/health" >/dev/null 2>&1; then
    printf '%s\n' "OBSERVED server_restarted_after_postgres=yes"
    ensure_server
  else
    printf '%s\n' "OBSERVED server_restarted_after_postgres=no"
  fi
}

ensure_server

CAIRN_RESTART_URL="http://127.0.0.1:${port}" CAIRN_RESTART_WORK="$work" python3 - <<'PY'
import json, os, urllib.error, urllib.request
base = os.environ["CAIRN_RESTART_URL"]
work = os.environ["CAIRN_RESTART_WORK"]
password = "correct horse battery staple"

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
        return error.code, json.loads(raw) if raw else None

def must(status, reply, ok=(200,)):
    if status not in ok:
        raise SystemExit(f"{status} {reply}")
    return reply

admin = must(*call("POST", "auth/bootstrap", {"email": "restart@example.test", "password": password}))
token = must(*call("POST", "devices/register", {"name": "restart"}, admin["token"]))["token"]
fact = {
    "kind": "fact", "scope": "personal",
    "title": "Restart identity fact",
    "summary": "The restart replay must keep a single identity.",
    "reason": "The journey checks one identity across a database restart.",
    "fields": {"source": "the restart drill"},
}
status, reply = call("POST", "remember", fact, token)
with open(os.path.join(work, "identity.json"), "w", encoding="utf-8") as handle:
    json.dump({"status": status, "id": None if reply is None else reply.get("id"), "body": fact, "token": token}, handle)
print(f"OBSERVED d12_off_1_first_status={status}")
PY

restart_db

CAIRN_RESTART_URL="http://127.0.0.1:${port}" CAIRN_RESTART_WORK="$work" CAIRN_RESTART_CONTAINER="$container" python3 - <<'PY'
import json, os, subprocess, urllib.error, urllib.request
base = os.environ["CAIRN_RESTART_URL"]
work = os.environ["CAIRN_RESTART_WORK"]
container = os.environ["CAIRN_RESTART_CONTAINER"]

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
        return error.code, json.loads(raw) if raw else None

def sql(statement):
    return subprocess.check_output(
        ["docker", "exec", container, "psql", "-U", "cairn", "-d", "postgres", "-v", "ON_ERROR_STOP=1", "-Atc", statement],
        text=True,
    ).strip()

with open(os.path.join(work, "identity.json"), encoding="utf-8") as handle:
    state = json.load(handle)
status, reply = call("POST", "remember", state["body"], state["token"])
if status != 200 or not reply or not reply.get("id"):
    raise SystemExit(f"replay {status} {reply}")
counts = sql("SELECT count(*), count(DISTINCT identity_hash) FROM cairn.memories WHERE title = 'Restart identity fact'")
if counts != "1|1":
    raise SystemExit(f"d12_off_1 identities {counts}")
print("d12_off_1 PASS")

forgotten = {
    "kind": "fact", "scope": "personal",
    "title": "Restart forget fact",
    "summary": "The restart replay must keep one forget transition.",
    "reason": "The journey checks one forget across a database restart.",
    "fields": {"source": "the restart drill"},
}
saved_status, saved = call("POST", "remember", forgotten, state["token"])
if saved_status != 200:
    raise SystemExit(f"forget seed {saved_status} {saved}")
forget_status, forget_reply = call("POST", "forget", {"id": saved["id"]}, state["token"])
with open(os.path.join(work, "forget.json"), "w", encoding="utf-8") as handle:
    json.dump({"id": saved["id"], "status": forget_status, "token": state["token"]}, handle)
print(f"OBSERVED d12_off_2_first_status={forget_status}")
PY

restart_db

CAIRN_RESTART_URL="http://127.0.0.1:${port}" CAIRN_RESTART_WORK="$work" CAIRN_RESTART_CONTAINER="$container" python3 - <<'PY'
import json, os, subprocess, urllib.error, urllib.request
base = os.environ["CAIRN_RESTART_URL"]
work = os.environ["CAIRN_RESTART_WORK"]
container = os.environ["CAIRN_RESTART_CONTAINER"]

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
        return error.code, json.loads(raw) if raw else None

def sql(statement):
    return subprocess.check_output(
        ["docker", "exec", container, "psql", "-U", "cairn", "-d", "postgres", "-v", "ON_ERROR_STOP=1", "-Atc", statement],
        text=True,
    ).strip()

with open(os.path.join(work, "forget.json"), encoding="utf-8") as handle:
    state = json.load(handle)
status, reply = call("GET", "memories/" + state["id"], token=state["token"])
if status == 200:
    again, again_reply = call("POST", "forget", {"id": state["id"]}, state["token"])
    if again not in (200, 204):
        raise SystemExit(f"forget retry {again} {again_reply}")
    print(f"OBSERVED d12_off_2_replay=retried status {again}")
else:
    print(f"OBSERVED d12_off_2_replay=hidden status {status}")
visible = sql(f"SELECT status FROM cairn.memories WHERE memory_id = '{state['id']}'")
audits = sql(
    "SELECT count(*) FROM cairn.audit_events WHERE action = 'memory_forgotten' AND subject_id = '"
    + state["id"] + "'"
)
if visible != "forgotten" or audits != "1":
    raise SystemExit(f"d12_off_2 status {visible} audits {audits} get {status} {reply}")
print("d12_off_2 PASS")
PY
