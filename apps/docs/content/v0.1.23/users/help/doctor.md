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
| **Config, server, device** | Local config file readability, server reachability, and valid device token | Choose **Rotate token** for this device under **Settings → Devices** and re-run `cairn setup <url>` with it. Add a new device only if this one was revoked. |
| **Worker state** | A private probe can be written and removed in `hook-state/worker` beside the selected config | Check the path and filesystem error in the `worker-state` line. |
| **Outbox** | Reports retained captures, held sessions, anything that prevents automatic cutover, shown rule cards that wait for confirmation for a reason you can act on, and unsent work or unconfirmed rule cards in another state folder this profile has used. Session references and error categories keep event bodies private. | Run `cairn outbox drain` to retry; for another state folder, set the variable the line names. If the device token only sends from a state folder Cairn cannot find, add a new device and run `cairn setup <server-url>` with its token; **Rotate token** keeps the device and does not help there. Work of a [replaced device token](../../technical/hooks/index.md#outbox) moves by itself, and the line says why when it cannot. A capture that an older server may already have received, including one an older release queued, is sent to it again for one day after its first send. After that, and for a session end, the session stays held until the server is upgraded; see the hooks [Known limits](../../technical/hooks/index.md#known-limits). Follow any launcher or path shown and keep the original files if Cairn needs evidence to recover a held session. Other verified sessions can continue. |
| **Automation** | The launcher mark inherited by this `cairn doctor` process | Run doctor in the dedicated worker launcher's environment. Set `CAIRN_SESSION_ORIGIN=automation` there if it is unset or invalid. Leave it unset in ordinary sessions. |
| **Semantic search** | Local MiniLM model directory and ONNX runtime health | Inspect model volume and server logs. Lexical and entity recall remain functional while semantic search is offline. Rules keep all-caps acronyms of 3 to 12 characters as terms. |
| **Project** | Presence and syntax of `.cairn/project.json` | Run `cairn init` in the checkout root to register or attach the repository. `cairn init --about` sets the one-line description. A name that starts with `E2E ` is a test project. |
| **Agent integrations** | The managed pointer line and hook configuration files, for agents whose command is on `PATH` or that already use Cairn | Re-run `cairn setup --agent <name>` to repair a missing or outdated pointer line. The hook delivers the full session instruction. |
| **Hooks on Windows** | Cairn's own hook entries, for forms known to fail there: a `\\?\` program path, a Codex hook without `commandWindows`, a Claude Code hook in the shell form although Claude Code is 2.1.139 or newer (or its version cannot be read), and a Grok Build or Antigravity command quoted for another shell. Doctor reads the files and does not run a hook. | Run the `cairn setup --agent <name>` command the line names, then restart the agent. |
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
