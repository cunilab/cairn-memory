---
id: CM-DOC-USERS-UPGRADE
title: "Upgrade Cairn"
status: accepted
description: "Back up data, upgrade matching services and clients, then verify the installation."
---

# Upgrade Cairn

Safely upgrade the Cairn server, console, and client devices across release versions without data loss.

1. **Review release notes**: Read the [release notes](releases/index.md) for all intermediate versions, including [0.1.21](releases/0.1.21.md). Upgrading from the legacy 0.1.5 store requires a fresh database ([0.1.6 breaking changes](releases/0.1.6.md#breaking-changes)).
2. **Back up database**: Run a [PostgreSQL backup](../technical/backups.md) before updating. Migrations run automatically on server startup; there is no downgrade path.
3. **Upgrade the server, then the web console**: Upgrade the server first so it can run migrations. Then upgrade `cairn-web` to the same release. Restart containers and verify health endpoints.
4. **Update client devices** after the server and the web console: Preview updates with `cairn update --check`, then run `cairn update` on each machine.
   - The updater verifies binary checksums and refreshes detected agent configurations.
   - A host configuration that cannot be read, such as a settings file that is not strict JSON, is named in a warning and left as it is. The other hosts are still refreshed, and the [outbox cutover](../technical/hooks/index.md#outbox) waits until the file can be read.
   - When updating from 0.1.9, run `cairn setup <agent>` once.
   - Non-default Hermes profiles must be refreshed with their specific `HERMES_HOME`.
   - A 0.1.12 client needs a 0.1.12 server. Against an older server, agent saves, searches with the new filters, and titles over 80 or summaries over 240 characters are refused. The 0.1.13 client works with a 0.1.12 server; it changes only Hermes client guidance.
   - The 0.1.15 client works with a 0.1.14 server. Upgrade the web console and server together, since the console uses the new totals.
   - The 0.1.14 client works with a 0.1.13 server. Restart Hermes after the plugin updates and use `/new` to build a prompt with the configured Cairn instruction.
   - Upgrade the server before the 0.1.16 CLI and hooks. A 0.1.16 client offers the `status` kind, which an older server rejects. `cairn update`, or `cairn setup <agent>`, refreshes the managed instruction block to the one pointer line. For Hermes, update the Cairn plugin and restart Hermes.
   - Stop all 0.1.16 server processes before the 0.1.17 server migrates. From a 0.1.16 database it runs migrations 0034, 0035, and 0036. Migration 0035 refuses a stale row with no `stale_cause`: `0035 refused: a memory is stale without stale_cause. Set stale_cause to missing or feedback on those rows, then migrate again. Cairn will not invent a cause.` Set `stale_cause` to `missing` or `feedback` on those rows and start the server again. Migration 0036 allows status `held` and does not rewrite rows. A 0.1.16 server cannot read a `held` row: `memory_get` returns 400 with unknown status `held`. There is no downgrade to 0.1.16 after these migrations; restore the backup. Then upgrade the web console, then the clients. A 0.1.17 client can save on a 0.1.16 server when the body omits `applies_when`. A body that includes `applies_when` is rejected, because the 0.1.16 save model denies unknown fields. The `memory_save` schema requires `reason` on each batch item. The brief still arrives on the first prompt. A `compact` flag on that brief is ignored by the 0.1.16 server. `cairn update`, or `cairn setup <agent>`, refreshes the managed block. For Hermes, update the plugin and restart Hermes.
   - 0.1.18 runs no new migration. A 0.1.17 server and a 0.1.18 client accept each other's requests, and so do a 0.1.18 server and a 0.1.17 client. The hook state file from either version still loads in the other. Back up, then upgrade the server, then the web console, then the clients. The Grok restore, the Grok project card, the first-prompt correction rule, and the worker mark are in the 0.1.18 client. The failed-command card after a warning is in the 0.1.18 server. See [0.1.18](releases/0.1.18.md).
   - 0.1.19 runs no new migration. A 0.1.18 client and a 0.1.19 server accept each other's topic requests. The file topic order and the own-file mute exception are in the server. Back up, then upgrade the server, then the web console, then the clients. See [0.1.19](releases/0.1.19.md).
   - 0.1.20 runs no new migration. On its first start the server re-checks the agent notes that hints alone had hidden, once, and un-hides the ones whose title and summary pass (chat saves, Library entries, notes from a Hermes device, and project notes with no device or from a device that had a group chat, stay as they are); the log line is `re-checked hidden agent notes: checked N, promoted P, kept K`. A 0.1.19 client works with a 0.1.20 server, and a 0.1.20 client with a 0.1.19 server. Back up, then upgrade the server, then the web console, then the clients: the new Overview line reads three counts that only a 0.1.20 server sends. See [0.1.20](releases/0.1.20.md).
   - 0.1.21 runs migrations 0039 and 0040. Both only add: a nullable column on `sessions` and an index on active rules. No row changes. A 0.1.20 client works with a 0.1.21 server, and a 0.1.21 client with a 0.1.20 server (it skips new-rule updates there). See [0.1.21](releases/0.1.21.md).
   - After `cairn update` to 0.1.21, open Codex once and trust the changed Cairn hook; until then Codex stops every new session at "Hooks need review". See [Codex setup](agents/codex.md).
5. **Verify with doctor**: Run `cairn doctor` on each machine. Confirm that project memories appear in the console and resolve in agent search queries.

```mermaid
flowchart TD
  accTitle: How a client learns to update
  accDescr: A terminal command can notice a newer release once a day. cairn update checks the SHA-256 before it replaces the binary. An older Cairn agent integration can get one update line in its startup context. The device page shows Update needed for an older client or the retired hook. F5 queues run_update when the client is older than the fix target.
  CLI[CLI on a terminal] --> NOTE[Once a day, if a release is newer]
  UPD[cairn update] --> SUM{SHA-256 matches?}
  SUM -->|yes| BIN[Replace the binary]
  SUM -->|no| STOP[Install nothing]
  HOOK[Older Cairn integration] --> LINE[One line in startup context]
  WEB[Older client or retired hook] --> FLAG[Update needed]
  OLD[Client older than the target] --> F5[F5 queues run_update]
```

The daily notice is one stderr line, at most once a day, and only when stderr is a terminal. Set `CAIRN_NO_UPDATE_CHECK=1` to skip it. A checksum mismatch installs nothing. The console shows **Update needed** when the device's client is older than the server, or when it still runs the retired Python hook. F5 is the device fix whose action is `run_update`, queued when that client version is older than the fix target. The startup reminder is delivered with the session instruction, the MCP initialize brief, or the Hermes gateway's first prefetch. Cairn leaves out the line when it would exceed that surface's byte budget.

See [How the client updater works](../technical/release-process.md#how-clients-update).
