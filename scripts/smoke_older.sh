#!/bin/sh
# The smoke test of 0.1 with the `cairn` of an older release, against the server of this checkout with CAIRN_V2=1.
# So a computer that wasn't updated yet keeps working during all of 0.2. The test is the one of 0.1.25: it expects
# what 0.1.24 expects, but that an agent only suggests a change of a skill.
#   CAIRN_OLDER=v0.1.24 CAIRN_OLDER_BIN=/path/to/its/cairn CAIRN_TEST_DATABASE_URL=… ./scripts/smoke_older.sh
set -eu
repo="$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)"
older="${CAIRN_OLDER:-v0.1.24}"
: "${CAIRN_OLDER_BIN:?the cairn program of $older}"
"$CAIRN_OLDER_BIN" --version | grep -q "${older#v}" || { echo "not $older: $CAIRN_OLDER_BIN" >&2; exit 1; }

(cd "$repo" && cargo build -q --locked -p cairn-server)
target="$(cd "$repo" && cargo metadata --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
work="$(mktemp -d "${TMPDIR:-/tmp}/cairn-older.XXXXXX")"
trap 'rm -rf "$work"' EXIT INT TERM
mkdir -p "$work/scripts" "$work/target/debug" "$work/path"
cp "$repo/scripts/smoke_mcp.sh" "$repo/scripts/smoke_agent_lib.sh" "$repo/scripts/smoke_wait.py" "$work/scripts/"
cp "$CAIRN_OLDER_BIN" "$work/target/debug/cairn"
cp "$target/debug/cairn-server" "$work/target/debug/cairn-server"
# The script builds its programs itself. Here they are there already.
cat >"$work/path/cargo" <<SH
#!/bin/sh
[ "\$1" = metadata ] && printf '{"target_directory":"%s"}\n' "$work/target"
exit 0
SH
chmod +x "$work/path/cargo" "$work/scripts/smoke_mcp.sh"
# It makes its first account as 0.1 did, without the start link.
CAIRN_V2=1 CAIRN_FIRST_ACCOUNT=anybody PATH="$work/path:$PATH" sh "$work/scripts/smoke_mcp.sh"
echo "$older works with this server"
