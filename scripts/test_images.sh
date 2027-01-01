#!/bin/sh
# Small images for the install tests, from programs that were built here. Much faster than docker/*.Dockerfile, which
# a release uses and which CI builds too.
#   ./scripts/test_images.sh <tag> [<cairn-server>]     makes cairn-test-server:<tag> and cairn-test-web:<tag>
# The app must be built: cd apps/web && npm ci && npm run build
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
tag="${1:?a tag}"
server="${2:-$root/target/debug/cairn-server}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/server" "$work/web"
cp "$server" "$work/server/cairn-server"
# This image has the programs of PostgreSQL 17 that a backup needs.
cat >"$work/server/Dockerfile" <<'D'
FROM pgvector/pgvector:1.0.0-pg17
COPY cairn-server /usr/local/bin/cairn-server
ENTRYPOINT []
CMD ["cairn-server", "--bind", "0.0.0.0:3111"]
D
docker build -q -t "cairn-test-server:$tag" "$work/server"
cp -R "$root/apps/web/.next/standalone" "$work/web/app"
cp -R "$root/apps/web/.next/static" "$work/web/app/.next/static"
cat >"$work/web/Dockerfile" <<'D'
FROM node:26-alpine
ENV NEXT_TELEMETRY_DISABLED=1 NODE_ENV=production HOSTNAME=0.0.0.0 PORT=3000
WORKDIR /app
COPY app ./
USER node
CMD ["node", "server.js"]
D
docker build -q -t "cairn-test-web:$tag" "$work/web"
