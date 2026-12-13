# Cairn 0.1.20 no-debt batch b4

## Starting state

Branch `0.1.20` resumed on the Mac with 37 GiB free. The inherited worktree had six modified files and the untracked `0037_save_provenance.sql`. R03 was already committed. Colima resumed with `colima start`, and the disposable `cairn-rs-test` database on port 55493 was used with PostgreSQL-required tests. The benchmark and restart scripts used their own disposable containers from the local pgvector image.

```text
7bac4b9 fix: hide brief-only sessions in the console
ae06e9f test: check observed files in the write benchmark
28859dc docs: record final recall quality and matched latency
```

## Items

### K11 · Save provenance · `8db79b3`

- Before, the shared-token route regression failed because the saved row had no `save_agent` column. The previous re-check read the latest device agent and inferred project chat history from other sessions.
- The authenticated request supplies the recognized agent and client kind. The stored chat kind describes the validated request context the save used. New explicit saves record all available provenance in the same transaction. An exact duplicate keeps the original row and metadata. The versioned re-check can prove a historical non-chat save from personal scope without a chat marker, or from a timestamp before chat support. Older project candidates without proof stay candidates. The startup log counts unknown origins. The migration adds nullable columns only.
- The route passes for Claude MCP, Hermes project group chat and Codex CLI sharing a device, plus a web save without a device. Store tests cover an old row that predates chat on a device now reporting Hermes, a known coding save from a shared device, a known group save and an ambiguous project save. Concurrent re-checks return one result and one no-op with the old pass already marked done. A subsequent invocation stays a no-op. A separate probe started two real servers on the same seeded schema and then restarted. Only one server logged the re-check, with checked 1, promoted 1, kept 0, unknown origin 1. The former device-based assertions now test the new proof rule.
- Docs cover architecture decisions, processing, memory scopes and the release notes.

### K03 and R02 · Explicit worker saves · `a9ad57f`, `ad77e77`

- Before, the worker-session route regression got `active` from an explicit save after recording, ending and resuming an automated session. The test exited 101.
- A persisted automation mark holds explicit and distilled saves. A marker survives resume and cannot be cleared by a later capture. A worker duplicate leaves a held note held. A normal exact save or the owner accepting it in the console activates the same ID. Deferred correction and contradiction targets are stored separately. A reason-only proposal has a separate identity until acceptance, so the live version stays in place. Acceptance checks access and verifies the correction target is still current before any links become live. The single and batch replies explain the hold. Hook success detection recognizes a held batch receipt.
- PostgreSQL route checks passed for normal saves, an automation claim on an unmarked save, worker retries, resume, batch items, normal duplicate promotion, device rejection and owner web acceptance, reason-only corrections, and rejection on both release paths when the target was replaced. The Playwright check opened a held save in the web console and accepted it. A v0.1.19 MCP client returned the held receipt from a 0.1.20 server when its initialize metadata named the marked session.
- Docs cover the console, architecture, processing, trust, scopes, glossary, MCP, HTTP API and release notes.

### R03 · Brief-only sessions · `7bac4b9`, `82a47a0`

- Before, a compatibility probe on v0.1.19 showed a brief-only session row with no project association, absent even when the project list was asked for it. The inherited R03 web smoke also exited 1 with an outdated assertion for the old session count label.
- The new server keeps the brief row and records its project when available. The session list has an activity flag, and the web console defaults to sessions with activity. The opt-in filter includes brief-only rows, labels them **No activity**, and labels the total it shows. Overview’s capture statistics count observations. A brief-only session can satisfy its internal onboarding flag.
- The store and console-data tests passed. The corrected web smoke passed. Playwright separately checked the default, inclusive count, row label and session inspector label. Existing session and generated types were verified with the same gate as the other changes.
- Docs cover the console, architecture, HTTP API and release notes.

### K06b and K05b · Coding recall · `b125547`

- Before, the clean `7bac4b9` binaries failed the strengthened coding gate on explicit `c04` and `sw1`. The established `c04` note had zero shared lexemes, full-note cosine 0.4117 and title cosine 0.3911. It missed explicit search's 0.43 cosine gate. The neighboring `sw1` query reached 0.4641 against the note but only 0.3154 against its title and 0.3167 against its summary.
- Explicit search checks a single best eligible zero-lexeme candidate when ordinary ranked results carry no word or entity evidence. It uses the hook's 0.41 full-note and 0.38 independent title thresholds. The first title-only version lost `q15` from the retrieval v2 results at 0.6512 hit@5. That question scores 0.4596 against the full note, 0.3660 against its title and 0.4234 against its summary. The final path also accepts independent summary evidence when the note already clears the ordinary 0.43 cosine gate. A confirmed existing hit retains its score. A dedicated pinned-model route test for `q15` passed.
- The retrieval docs ranked the file, symbols and the folder. The confirmed product decision was to read declaration names and keep the symbol-only fixture. Before, a Read event without a supplied symbol left `context.symbols` empty. The hook test exited 101. The fixture's symbol note still has no path. The hook now scans at most 64 KiB and sends at most 32 declaration names as existing symbol evidence. It skips binary, unsupported, huge, missing and unreadable files. Scope, ranking, ledger and the 300-byte card cap still apply. The busy-file store test checks the exact-file winner, the best symbol, the unauthorized note and the ledger. A v0.1.20 Read hook recalled a symbol-only note from a v0.1.19 server.
- Docs cover the hook contract, retrieval, architecture, layers, benches and release notes.

| Case | Before | After |
| --- | --- | --- |
| `c04` explicit | Empty | `para-reserve` |
| `c04` hook | `para-reserve` | `para-reserve` |
| `c10` hook | `file-quartz`, `gotcha-bare`, 259 bytes | `file-quartz`, `symbol-claim`, 256 bytes |
| `c10` explicit | Both gold notes in top five | Both gold notes in top five |
| `sw1` explicit | `para-reserve` | Empty |
| `sw2`–`sw5` explicit, `sw1`–`sw5` hook | Empty | Empty |
| `c07` | Other-project note absent | Same |
| `c08` | Hook empty, explicit date selector found `time-jan` | Same |
| `c09` | Hook empty, explicit found `time-version` | Same |

## Matched Read timing

The baseline binaries came from `7bac4b9`. Both builds used the same dev profile without debug symbols, the pinned model, the same seeded project, two warmups and 15 retained samples per path. Each Read ran after a neutral prompt in a fresh session. The quiet path contained one declaration and had no matching memories. No build or validation job ran during the paired sample blocks. Host snapshots reported 59% and 53% idle CPU as the blocks started.

| Read | Before p50 / p95 | After p50 / p95 |
| --- | ---: | ---: |
| `c10`, matched | 64.15 / 68.32 ms | 81.04 / 85.61 ms |
| Quiet source file | 68.21 / 71.94 ms | 82.93 / 90.23 ms |

Evidence files are in `/tmp/cairn-b4-evidence` on this Mac.

## Final benchmark comparison

The prior values come from the b3 report and the clean `7bac4b9` coding rerun. The rules-worker report recorded v1 hit@5 0.920 and v2 hit@5 0.674. The final retrieval runs also match every per-question result and the four headline ranking metrics in the archived v1 and v2 JSON. The compaction summary from the transient directory was unavailable on this Mac.

| Suite | Before | Final |
| --- | --- | --- |
| Retrieval v1 | 0.9200 hit@5, 0.9000 recall@5, 0.9200 MRR@10, 5/5 weak empty, 0.843 durable links | Same |
| Retrieval v2, 2,000 distractors | 0.6744 hit@5 and recall@5, 0.6628 MRR@10, 14/14 weak empty, 0.843 durable links | Same |
| Coding explicit, hit/MRR/recall-all @5 | 0.9000 / 0.9000 / 0.9000, 11/14 weak empty, 0 unauthorized | 0.9500 / 0.9500 / 0.9500, 12/14 weak empty, 0 unauthorized |
| Coding hook, hit/MRR/recall-all @5 | 0.8500 / 0.8250 / 0.8000, 12/14 weak empty, 0 unauthorized | 0.8500 / 0.8250 / 0.8500, 12/14 weak empty, 0 unauthorized |
| Write | 8/8 checks, 618 hook bytes | Same |
| Rule delivery | 6/6 on all three surfaces in four cases, plus both overflow matches | Same |

The strengthened coding gate passed for all required cases on both surfaces. The 0.1.19 subgroup floors, weak-empty floors and zero unauthorized counts also passed.

## Validation notes

The early full run hit a failing Grok command-hook test while other checks were active. The later database-required workspace gate passed all 117 hook integration tests with eight harness threads and the existing timeouts. The initial Clippy run found one existing test caller that needed the added provenance argument. The final all-target, all-feature run passed. Final docs export checked 63 articles and 1,905 search records. The web suite passed 67 unit tests. Journeys reported 76 passes, 178 cases mapped to existing tests and one manual case.

Node 24.14.0 was the installed runtime on this Mac. Browser testing used the local Playwright and Chromium 1255 pair. Commits are local and unsigned. Git signature display stalled in this terminal, so the batch used per-command signing overrides and left the Git configuration intact.

## Final gates

Exit code 0 for each entry below. The workspace ran 1,040 tests across 58 suites with PostgreSQL required, with zero failures and skips. Generated TypeScript matched byte for byte after regeneration from an empty generated directory.

```text
cargo fmt --all -- --check                                  0
cargo check --workspace --locked                           0
cargo clippy --workspace --all-targets --all-features
    --locked -- -D warnings                                0
cargo test --workspace --locked                             0
ts-rs regeneration and git diff                             0
CI guards for retired review queue, job controls and rate
    limiter, retired routes, pure core, and migrations      0 each
migration guard and guard unit tests                        0
Hermes Python integration, isolated                         0
OpenCode plugin callbacks                                   0
embedding-model downloader tests and pinned model check      0 each
smoke readiness tests                                       0
web npm ci, typecheck, lint, build, and tests              0 each
docs npm ci, typecheck, build, and export check             0 each
Phase 0, isolated Phase 0, update assets, web version      0 each
MCP smoke and exact web smoke                              0 each
Playwright session filter and held-note acceptance           0
journeys, including restore and database restart            0
retrieval v2, retrieval v1, coding, write, rules            0 each
v0.1.19 compatibility probes in both directions             0
overlapping server startup and restart provenance probe      0
matched Read before and after                               0 each
```

Initial failures included the deliberately failing regressions, an omitted provenance argument in one test caller, an outdated web smoke count assertion, and a Grok command-warning test in the first overlapping run. The browser harness needed the installed Chromium revision. Final reruns passed.

## Final state and unchecked surfaces

The branch is clean at `dafef6a`. The migration diff from v0.1.19 adds only 0037 and 0038. The assigned PostgreSQL container and its disposable volume were removed. The journeys restart and bench containers were removed by their scripts. Both temporary source worktrees were removed. Logs, scripts, JSON results and temporary compilation artifacts remain in the evidence directory. The final disk reading was 20 GiB free.

The Docker image builds, separate macOS/Windows CI matrix and manual journey were skipped under the batch rules. Saves without a recorded session attribution use ordinary save rules. Historical project candidates whose chat context is unknown stay hidden. The measured Read medians rose by 16.89 ms with a match and 14.72 ms without a match.

## Commit summaries

```text
dafef6a docs: reference the coding recall fixes

 apps/docs/content/users/releases/0.1.20.md | 2 +-
 1 file changed, 1 insertion(+), 1 deletion(-)
b125547 fix: recover coding paraphrases and file symbols

 .github/workflows/ci.yml                   |  4 +-
 apps/docs/content/technical/hooks/index.md |  2 +-
 apps/docs/content/technical/index.mdx      |  3 +-
 apps/docs/content/technical/retrieval.md   |  4 +-
 apps/docs/content/users/memory/layers.md   |  2 +
 apps/docs/content/users/releases/0.1.20.md | 15 +++--
 bench/README.md                            |  2 +-
 crates/client/src/hook/event.rs            |  2 +-
 crates/client/src/hook/mod.rs              | 24 ++++++--
 crates/client/src/hook/read_symbols.rs     | 98 ++++++++++++++++++++++++++++++
 crates/client/tests/hook.rs                | 83 +++++++++++++++++++++++++
 crates/server/src/routes/retrieve.rs       | 26 +++++---
 crates/server/tests/semantic.rs            | 47 ++++++++++++++
 crates/store/src/retrieve.rs               | 69 ++++++++++++++++++++-
 crates/store/tests/retrieve.rs             | 82 +++++++++++++++++++++++++
 scripts/bench.py                           | 20 +++---
 scripts/bench_coding.py                    |  1 +
 17 files changed, 450 insertions(+), 34 deletions(-)
ad77e77 fix: recognize held batch receipts in hooks

 crates/client/src/hook/event.rs | 6 +++++-
 crates/client/tests/hook.rs     | 6 ++++++
 2 files changed, 11 insertions(+), 1 deletion(-)
82a47a0 test: verify brief-only session counts in web smoke

 apps/docs/content/technical/http-api.md | 1 +
 scripts/smoke_web.sh                    | 2 +-
 2 files changed, 2 insertions(+), 1 deletion(-)
a9ad57f fix: hold explicit saves from automated sessions

 README.md                                  |   2 +-
 apps/docs/content/glossary.md              |   2 +-
 apps/docs/content/technical/http-api.md    |   3 +-
 apps/docs/content/technical/index.mdx      |   2 +-
 apps/docs/content/technical/processing.md  |   4 +-
 apps/docs/content/users/memory/scopes.md   |   2 +-
 apps/docs/content/users/memory/trust.md    |   3 +-
 apps/docs/content/users/reference/mcp.md   |   4 +-
 apps/docs/content/users/releases/0.1.20.md |  12 +-
 apps/docs/content/users/web-console.md     |   2 +-
 apps/web/components/memory-sheet.tsx       |  29 ++-
 crates/core/src/memory/trust.rs            |   6 +-
 crates/server/src/routes/memory.rs         |  19 +-
 crates/server/src/routes/mod.rs            |   4 +
 crates/server/tests/held_saves.rs          | 171 +++++++++++++++
 crates/store/src/capture.rs                |  14 +-
 crates/store/src/lib.rs                    |   4 +
 crates/store/src/memory.rs                 | 330 +++++++++++++++++++++++++----
 crates/store/tests/migrate.rs              |   2 +
 migrations/0038_held_corrections.sql       |   5 +
 20 files changed, 552 insertions(+), 68 deletions(-)
8db79b3 fix: preserve provenance for hidden agent saves

 apps/docs/content/technical/index.mdx      |  2 +
 apps/docs/content/technical/processing.md  |  2 +-
 apps/docs/content/users/memory/scopes.md   |  2 +
 apps/docs/content/users/releases/0.1.20.md | 10 ++--
 crates/server/src/auth.rs                  | 19 ++++----
 crates/server/src/routes/memory.rs         | 30 ++++++------
 crates/server/src/worker.rs                |  4 +-
 crates/server/tests/console_data.rs        | 72 +++++++++++++++++++++++++++++
 crates/server/tests/semantic.rs            |  1 +
 crates/store/src/backfill.rs               | 41 +++++++++--------
 crates/store/src/capture.rs                |  2 +-
 crates/store/src/lib.rs                    |  4 ++
 crates/store/src/memory.rs                 | 52 +++++++++++++++++----
 crates/store/tests/memory.rs               | 74 ++++++++++++++++++++----------
 crates/store/tests/migrate.rs              |  2 +
 migrations/0037_save_provenance.sql        |  5 ++
 16 files changed, 237 insertions(+), 85 deletions(-)
7bac4b9 fix: hide brief-only sessions in the console

 apps/docs/content/technical/index.mdx              |  1 +
 apps/docs/content/users/releases/0.1.20.md         |  4 ++
 apps/docs/content/users/web-console.md             |  4 +-
 .../app/projects/_components/project-detail.tsx    |  9 +--
 .../app/projects/_components/project-sessions.tsx  | 35 +++++-----
 apps/web/app/projects/_lib/session-summary.test.ts | 11 ++-
 apps/web/app/projects/_lib/session-summary.ts      |  8 ++-
 apps/web/app/session/inspector.tsx                 |  1 +
 apps/web/lib/generated/SessionReport.ts            |  2 +-
 crates/server/src/routes/project.rs                |  8 ++-
 crates/server/src/routes/retrieve.rs               | 11 ++-
 crates/server/tests/console_data.rs                | 81 ++++++++++++++++++++++
 crates/store/src/capture.rs                        |  6 +-
 crates/store/src/project.rs                        | 27 ++++++--
 crates/store/tests/capture.rs                      |  2 +-
 scripts/smoke_web.sh                               | 23 +++---
 16 files changed, 185 insertions(+), 48 deletions(-)

```
