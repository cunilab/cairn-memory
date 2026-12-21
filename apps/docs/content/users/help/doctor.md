---
id: CM-DOC-USERS-HELP-DOCTOR
title: "Doctor"
status: accepted
description: "Read configuration, connection, device and integration checks and apply device fixes."
---

# Doctor

Run system diagnostics to verify credentials, database connectivity, and agent configurations.

```sh
cairn doctor
```

Outputs line-by-line checks prefixed with `ok`, `warn`, or `fail`. Exits with code `1` if any check fails.

## Health checks

| Subsystem | Verified items | Resolution if failing |
| --- | --- | --- |
| **Config, server, device** | Local config file readability, server reachability, and valid device token | Re-run `cairn setup <url>` with a fresh token from **Settings → Devices**. |
| **Worker state** | A private probe can be written and removed in `hook-state/worker` beside the selected config | Check the path and filesystem error in the `worker-state` line. |
| **Outbox** | The local outbox files beside the selected config can be read, no lock is held by another process, every lock file can be opened for writing, and no folded spill file is stuck. Only the file's basename and the error category are shown, never its content. Doctor creates and deletes nothing | A blocked outbox sends nothing, and live captures wait in new spill files instead of being sent. For an unreadable or stuck file, fix or remove the named file (the `outbox.json…` files sit beside the config), then run any prompt to replay. A **busy** lock is held by another Cairn process: there is nothing to remove, and it clears when that process exits. A lock that is **not writable** has wrong permissions: fix them so the hook can take the lock. |
| **Automation** | The launcher mark inherited by this `cairn doctor` process | Run doctor in the dedicated worker launcher's environment. Set `CAIRN_SESSION_ORIGIN=automation` there if it is unset or invalid. Leave it unset in ordinary sessions. |
| **Semantic search** | Local MiniLM model directory and ONNX runtime health | Inspect model volume and server logs. Lexical and entity recall remain functional while semantic search is offline. Rules keep all-caps acronyms of 3 to 12 characters as terms. |
| **Project** | Presence and syntax of `.cairn/project.json` | Run `cairn init` in the checkout root to register or attach the repository. `cairn init --about` sets the one-line description. A name that starts with `E2E ` is a test project. |
| **Agent integrations** | The managed pointer line and hook configuration files | Re-run `cairn setup <agent>` to repair a missing or outdated pointer line. The hook delivers the full session instruction. |
| **Instruction length** | The configured instruction file against the length that agent documents it will read | Shorten the file, or move the Cairn block above the cut. Codex's default is 32 KiB of `AGENTS.md` combined, unless `project_doc_max_bytes` is set. Claude Code skips a `CLAUDE.md` over 4 MiB. Antigravity truncates one rule file over 24,000 bytes. Grok, OpenCode and Hermes are not measured: Grok and OpenCode document no cap, and Hermes scales its cap with the model. |
| **Claude native memory** | Integrity of `MEMORY.md` pointer file | Run `cairn import claude-memory` in the project root to restore the Cairn pointer. |
| **Hermes** | Host version (≥ v2026.4.23) and memory provider setting | Upgrade Hermes Agent and verify `memory.provider: cairn-memory` in `config.yaml`. |

## Automated fixes

Before running its checks, doctor tries pending device fixes from the server. It can update Cairn, refresh Cairn-managed agent integrations, or create a missing `.cairn/project.json` in the matching checkout. Doctor also restores a missing save hook in managed Claude Code settings and repairs an older matcher. Restart Claude Code after a repair so subsequent saves can link to their sessions. To list pending fixes or apply one yourself, run:

```sh
# List pending fixes
cairn fixes
# Apply a specific fix
cairn fixes apply <id>
```

See [CLI reference](../reference/cli.md).
