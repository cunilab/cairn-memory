#!/bin/sh
# Writes the programs of PostgreSQL 17 into a folder, as small scripts that run them in the database image.
# For tests on a computer that has others: pg_dump refuses a server that is newer than itself.
#   CAIRN_PG_TOOLS="$(./scripts/pg_tools.sh /some/folder)"
set -eu
folder="${1:?a folder}"
image="${CAIRN_DB_IMAGE:-pgvector/pgvector:1.0.0-pg17}"
mkdir -p "$folder"
for tool in pg_dump pg_restore psql pg_isready; do
  cat >"$folder/$tool" <<SH
#!/bin/sh
exec docker run --rm -i --network host --user "\$(id -u):\$(id -g)" -v "${TMPDIR:-/tmp}:${TMPDIR:-/tmp}" \\
  -e PGHOST -e PGPORT -e PGUSER -e PGPASSWORD -e PGDATABASE -e PGSSLMODE -e PGCONNECT_TIMEOUT \\
  --entrypoint $tool $image "\$@"
SH
  chmod +x "$folder/$tool"
done
printf '%s\n' "$folder"
