---
id: CM-REL-001
title: "Cairn Memory Release Process"
status: draft
description: "Cut a release from main, publish binaries and images, and update installed clients."
---

# Cairn Memory Release Process

Trunk-based development, automated CI gates, GitHub multi-platform release assets, and client updates.

## Trunk-based flow

- **Trunk stability**: `main` is always releasable. Direct pushes are disabled.
- **Branches**: Short-lived branches (`feat/`, `fix/`, `docs/`, `chore/`) merge via pull request after passing all checks.
- **Required CI gates**:
  1. Rust formatting and clippy (`cairn-core` has zero async or network dependencies)
  2. Workspace tests against PostgreSQL 17 + pgvector
  3. Native builds on macOS and Windows runners
  4. Web console typecheck, lint, and build
  5. Documentation validation (`validate_phase0.py`)
  6. Acceptance smokes (`scripts/smoke_mcp.sh` and `scripts/smoke_web.sh`)
  7. Multi-arch Docker container builds
  8. Benchmark evaluation (`bench.py` v1 and v2 gates)

## Release evidence

Record failed checks separately from missing optional local checks. For a missing check, record why it could not run. For a check left to CI, record the job name. An optional local Rust test can display its database skip with `-- --show-output`. The Rust tests job requires PostgreSQL and fails if its database setting is missing.

For host checks, record the host version, whether the model was scripted or real, and any checks scheduled after deployment. See [0.1.21 verification evidence](../users/releases/0.1.21.md#local-verification-limits) for the compatibility matrix, replay coverage, and Orca follow-up.

## Cut a release

Version numbers follow semantic versioning (`vMAJOR.MINOR.PATCH`) defined in the root `Cargo.toml`.

1. **Version bump**: Update `[workspace.package].version` in `Cargo.toml`, sync `apps/web/package.json` and `package-lock.json`, and run `cargo check`.
2. **Documentation**: If `apps/docs/content/v<version>/` isn't there yet, run `python3 scripts/new_docs_version.py <version>`. In that folder, add `users/releases/<version>.md` and update the [release notes index](../users/releases/index.md).
3. **Merge and tag**: Merge the PR into `main` and tag the release commit:
   ```sh
   git switch main && git pull --ff-only
   git tag v0.2.0
   git push origin v0.2.0
   ```
4. **Automated release workflow**:
   - Builds native CLI and server binaries for macOS (`aarch64`), Linux (`x86_64`, `aarch64`), and Windows (`x86_64`).
   - Publishes GitHub Release assets and `SHA256SUMS`.
   - Builds and publishes multi-arch container images to GitHub Container Registry (`ghcr.io/cunilab/cairn-memory-server` and `cairn-memory-web`).

## Publish the documentation

Pushing a stable release tag or merging a documentation change to `main` triggers the GitHub Pages workflow for `https://cunilab.github.io/cairn-memory/`. Each build includes every version in `apps/docs/content/`.

- `/v0-1-23/` holds the docs of that release. A list on top of each page switches between versions.
- Addresses without a version, such as `/docs/users/`, open the newest release that has the page.
- The newest stable release tag decides what is the latest. A newer folder is marked as not released yet, or as a draft.
- `/older/` links to the files of the releases before 0.1.11, which had no documentation site.

When a release tag points to a commit whose docs are already online, GitHub Pages keeps the existing deployment. The tag's workflow run then fails at **Verify the live Pages export**. Merge a small docs change to `main` after the tag to publish the new version as latest.

## Decisions and why

- Single-source versioning ensures alignment between Rust crates, the web console, and container tags.
- Every version of the documentation is a complete copy in its own folder, because installed servers and clients stay on old versions. A change to one version can't break another, and a released version can be corrected. The cost is more files, and a correction that fits several versions is made in each.
- Client updaters verify release checksums against staged temporary files before replacing active binaries.

## How clients update

Installed `cairn` CLI clients check the latest GitHub Release via `cairn update --check` and apply updates via `cairn update`. The client downloads the platform binary, validates its SHA-256 hash, stages it in a temporary file, and replaces the executable.
