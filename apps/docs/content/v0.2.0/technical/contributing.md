---
id: CM-DEV-001
title: "Development"
status: draft
description: "Develop Cairn with disposable stores, run the checks, and update the documentation."
---

# Development

Local development environment setup, workspace checks, test execution, and documentation rules.

The Cairn repository contains four Rust crates (`cairn-core`, `cairn-store`, `cairn-server`, `cairn-client`), the Next.js web console (`apps/web`), and the documentation site (`apps/docs`).

## Checks

Run the verification suite before opening a pull request. `rust-toolchain.toml` pins the Rust version (1.100.1) that rustup installs for this repository; CI and the release build use the same file, and a bump is a deliberate change to it.

```sh
# Rust formatting, compilation, and unit tests
cargo fmt --all -- --check
cargo check --workspace
cargo test --workspace

# Database migrations and integrity checks
python3 scripts/validate_phase0.py
python3 scripts/check_migrations.py
python3 scripts/test_check_migrations.py

# Acceptance smokes and web console checks
./scripts/smoke_mcp.sh
./scripts/smoke_web.sh
cd apps/web && npm run lint
```

- **Database tests**: Require a running PostgreSQL 17 + pgvector instance (`CAIRN_TEST_DATABASE_URL`).
- **Recall deadlines under load**: A hook waits up to 1 s for prompt or command recall and 2 s for other capture requests, within the [whole-hook deadline](agents.mdx#time-limits). The server stops a recall after 750 ms, and the new-rules update after 400 ms. Expired requests leave the wait queue for the embedding model. Inference already under way can finish. The client test harness sets `CAIRN_TEST_RECALL_TIMEOUT_MS=30000` for the in-process test server and for hooks configured against it. Only a debug build reads this variable. Tests that use a fake or stalled server use the product deadlines.
- **Agent smoke readiness**: The CLI and MCP smokes give storage and the configured model up to 60 seconds to initialize. The probe stops early if the server exits. Each health request has at most one second.
- **Local stack**: Use `./scripts/dev_up.sh` to start Compose services and `./scripts/dev_down.sh` (or `--wipe` to reset data) to stop them.
- **Benchmarks**: Execute `scripts/bench.py` and `scripts/bench_write.py` to evaluate retrieval accuracy ([Benchmarks](../../../../../bench/README.md)). CI also runs the coding gate, which searches for facts of a real code base. The floors are in [bench/README.md](../../../../../bench/README.md).

## Migrations

Preserve user state across all database revisions:

- **Additive only**: New columns must be nullable or provide defaults; write idempotent backfills for existing rows.
- **Destructive check**: `scripts/check_migrations.py` scans SQL files for `DROP`, `TRUNCATE`, and column deletions. Any destructive statement requires explicit entry in `migrations/destructive-allowlist.txt` with user approval.
- Applied migrations are strictly immutable. The one exception is the files of 0.2.0 in `migrations/v2/`, which run only with `CAIRN_V2=1`: they may change [until the release](data-model.mdx#migrations).

## Documentation

Every version has its own complete folder in `apps/docs/content/`, such as `v0.1.24/`, with its own pages, menu, pictures and sample files. Read the version before you write:

1. Decide which version the change is for. A correction goes into the version that is wrong. Unreleased work goes into the next version.
2. Read that version's folder.
3. Change only that folder. A page never links to, imports from or falls back to another version. Copies are fine.

To start a version, run `python3 scripts/new_docs_version.py 0.1.25`. It copies the newest folder in full. A version whose code isn't built has `"draft": true` in its `version.json`, which marks every page.

The layout, search and version list in `apps/docs/app/` and `apps/docs/lib/` are shared. Check an old version too when you change them.

Every documentation page must follow Phase 0 rules:

- Valid YAML header containing an `id` that is unique in its version, `title`, and `status`.
- The top-level `# <Heading>` must match `title` exactly.
- All internal relative markdown links must resolve to existing files in the same version.
- Verified by `python3 scripts/validate_phase0.py`.
- Documentation site build and export tests:
  ```sh
  cd apps/docs && npm ci && npm run typecheck && npm run build && npm run check:export
  ```

See [Cairn Rust idioms](rust-idioms.md) and [Release process](release-process.md).
