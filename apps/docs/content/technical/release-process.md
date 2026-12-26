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
2. **Release notes**: Add `apps/docs/content/users/releases/<version>.md` and update the [release notes index](../users/releases/index.md).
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

The GitHub Pages workflow automatically builds the tagged documentation site at `https://cunilab.github.io/cairn-memory/` upon push of a stable release tag.

It builds the documentation of every release since 0.1.11, each from its own tag, so a new release needs no extra step:

- `/v0-1-23/` holds the docs of that release, unchanged except for the version list on top.
- Addresses without a version, such as `/docs/users/`, open the newest release that has the page.
- `/older/` links to the files of the releases before 0.1.11, which had no documentation site.

### Draft for a planned release

A folder `apps/docs/draft-<version>/`, such as `draft-0.2.0`, holds pages for a release that isn't built yet. They come from the commit that is published, are marked as a draft on every page, stay out of search engines, and never open from an address without a version. To see them while you write:

```sh
cd apps/docs && CAIRN_DOCS_CONTENT=draft-0.2.0 npm run dev
```

The draft leaves the site by itself once its version is tagged. In the pull request for that release, move the pages that are now true into `content/` and delete the folder.

### Publish again

To publish again without a release, run the **Publish documentation** workflow by hand on `main` with the newest release tag. The pages still come from the tags. Only the version list, the build script and a draft come from `main`.

To build the same site locally, fetch the tags and run `python3 scripts/build_docs_versions.py OUTPUT`.

## Decisions and why

- Single-source versioning ensures alignment between Rust crates, the web console, and container tags.
- Each release keeps its own documentation, because installed servers and clients stay on old versions. Builds come from tags, so the repository holds no copies of released pages. The cost is that a page of a released version cannot be corrected later.
- Client updaters verify release checksums against staged temporary files before replacing active binaries.

## How clients update

Installed `cairn` CLI clients check the latest GitHub Release via `cairn update --check` and apply updates via `cairn update`. The client downloads the platform binary, validates its SHA-256 hash, stages it in a temporary file, and replaces the executable.
