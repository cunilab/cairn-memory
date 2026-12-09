#!/bin/bash
# Day-by-day journey runner. Without --full, runs the new journey tests, the
# restore drill and the Hermes/OpenCode harnesses. --full also runs the Rust
# workspace and the web unit tests the catalogs already map.
set -euo pipefail

if [ "${CAIRN_TEST_REQUIRE_DB:-}" != "1" ] || [ -z "${CAIRN_TEST_DATABASE_URL:-}" ]; then
  printf '%s\n' "CAIRN_TEST_REQUIRE_DB=1 and CAIRN_TEST_DATABASE_URL are required" >&2
  exit 1
fi

full=0
if [ "${1:-}" = "--full" ]; then
  full=1
elif [ -n "${1:-}" ]; then
  printf '%s\n' "usage: scripts/test_journeys.sh [--full]" >&2
  exit 2
fi

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
cd "$root"
cases="$root/scripts/journeys_cases.tsv"
log=$(mktemp)
drill=$(mktemp)
restart=$(mktemp)
status=0

cleanup() {
  rm -f "$log" "$drill" "$restart"
}
trap cleanup EXIT

set +e
cargo test --locked -p cairn-server -p cairn-client --test journeys -- --test-threads=8 >"$log" 2>&1
cargo_status=$?
set -e
if [ "$cargo_status" -ne 0 ]; then
  status=1
fi

set +e
cargo test --locked -p cairn-store --test migrate migration_0035_retries_after_repairing_the_null_cause -- --exact >>"$log" 2>&1
migrate_status=$?
bash "$root/scripts/test_restore_drill.sh" >"$drill" 2>>"$log"
drill_status=$?
bash "$root/scripts/test_db_restart.sh" >"$restart" 2>>"$log"
restart_status=$?
set -e
if [ "$migrate_status" -ne 0 ] || [ "$drill_status" -ne 0 ] || [ "$restart_status" -ne 0 ]; then
  status=1
fi

set +e
python3 -I "$root/crates/client/tests/hermes_chat_plugin.py" >>"$log" 2>&1
python_status=$?
node --test "$root/crates/client/tests/opencode_plugin.test.mjs" >>"$log" 2>&1
node_status=$?
set -e
if [ "$python_status" -ne 0 ] || [ "$node_status" -ne 0 ]; then
  status=1
fi

if [ "$full" -eq 1 ]; then
  set +e
  cargo test --locked --workspace -- --test-threads=8 >>"$log" 2>&1
  full_status=$?
  npm --prefix "$root/apps/web" test >>"$log" 2>&1
  web_status=$?
  set -e
  if [ "$full_status" -ne 0 ] || [ "$web_status" -ne 0 ]; then
    status=1
  fi
fi

CASES="$cases" LOG="$log" DRILL="$drill" RESTART="$restart" FULL="$full" python3 - <<'PY'
import os, re, sys

cases = []
with open(os.environ["CASES"], encoding="utf-8") as handle:
    for line in handle:
        line = line.strip()
        if not line or line.startswith("#") or line.startswith("case_id"):
            continue
        case_id, ref = line.split("\t")[:2]
        cases.append((case_id, ref))

log = open(os.environ["LOG"], encoding="utf-8", errors="replace").read()
drill = open(os.environ["DRILL"], encoding="utf-8", errors="replace").read()
restart = open(os.environ["RESTART"], encoding="utf-8", errors="replace").read()
full = os.environ["FULL"] == "1"

results = {}
for match in re.finditer(r"^test (\S+) \.\.\. (ok|FAILED|ignored.*)$", log, re.M):
    name, outcome = match.group(1), match.group(2)
    if outcome == "ok":
        results[name] = "pass"
    elif outcome.startswith("ignored"):
        results[name] = "ignored-BUG" if "BUG" in outcome else "ignored-BUG"
    else:
        results[name] = "fail"
for source in (drill, restart):
    for match in re.finditer(r"^(d\d+_\S+) (PASS|FAIL)$", source, re.M):
        results[match.group(1)] = "pass" if match.group(2) == "PASS" else "fail"

counts = {"pass": 0, "fail": 0, "ignored-BUG": 0, "mapped-existing": 0, "manual": 0, "todo": 0}
for case_id, ref in cases:
    if ref.startswith("TODO-"):
        outcome = "todo"
    elif ref.startswith("manual:"):
        outcome = "manual"
    elif ref.startswith(("server::", "client::", "store::", "script::")) or ref.startswith("scripts/test_db_restart.sh::"):
        name = ref.split("::", 1)[1]
        outcome = results.get(name)
        if outcome is None:
            qualified = [value for key, value in results.items() if key.endswith("::" + name)]
            outcome = qualified[0] if len(qualified) == 1 else "fail"
    elif full:
        name = ref.rsplit("::", 1)[-1]
        outcome = results.get(name, "mapped-existing")
    else:
        outcome = "mapped-existing"
    counts[outcome] = counts.get(outcome, 0) + 1
    print(f"{case_id}\t{ref}\t{outcome}")

print(
    "SUMMARY\t"
    + "\t".join(f"{key}={counts[key]}" for key in ("pass", "fail", "ignored-BUG", "mapped-existing", "manual", "todo"))
)
if sum(counts.values()) != len(cases):
    print(f"summary count {sum(counts.values())} != {len(cases)} cases", file=sys.stderr)
    sys.exit(1)
PY

if [ "$status" -ne 0 ]; then
  printf '%s\n' "journey runner failed; log follows" >&2
  cat "$log" >&2
fi
exit "$status"
