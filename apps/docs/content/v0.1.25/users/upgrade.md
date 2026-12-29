---
id: CM-DOC-USERS-UPGRADE
title: "Upgrade Cairn"
status: accepted
description: "Back up data, upgrade matching services and clients, then verify the installation."
---

# Upgrade Cairn

Safely upgrade the Cairn server, console, and client devices across release versions without data loss.

1. **Review release notes**: Read the [release notes](releases/index.md) for all intermediate versions, including [0.1.23](releases/0.1.23.md). Upgrading from the legacy 0.1.5 store requires a fresh database ([0.1.6 breaking changes](releases/0.1.6.md#breaking-changes)).
2. **Back up database**: Run a [PostgreSQL backup](../technical/backups.md) before updating. Migrations run automatically on server startup and are not reversed.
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

## Upgrading to 0.1.25

Back up PostgreSQL. Upgrade the server, then the matching web console, then each device. Wait for the server health check before starting the new console.

Migration 0046 adds two tables and four indexes. One index is built on the audit log. Migration 0048 adds two functions and a code-name search index. Neither migration rewrites existing rows. The upgrading server waits for both migrations before serving requests. At the database level, reads can continue while PostgreSQL builds the code-name index, and writes to memories wait. The build took about 7 seconds in a test with 10,000 memories of about 2 KB each.

A 0.1.24 client keeps working with the new server. Its skill votes and notes are recorded, and a save to an existing skill becomes a suggestion with an unknown base version. Update devices for the new tool descriptions and to leave notes and suggestions on instructions. In the new console, skill edits, rollbacks and decisions on suggestions require the skill's creator or a server admin. Account closure uses the existing account status, and older clients are refused too.

### Going back to 0.1.24

Stop the 0.1.25 server and console, then start the 0.1.24 server on the same database and use its matching console. The old server skips the new tables, and their rows are available when you return to 0.1.25. While 0.1.24 runs, agent edits publish skills directly. Skill votes still work, but the server does not add notes to the new review tables or let you decide on their suggestions. A suggestion becomes outdated if its underlying text changes during rollback.

Closed accounts still cannot sign in or use their devices. The 0.1.24 server can return an older version of a forgotten memory when an agent asks for it by ID. The 0.1.25 server hides it again when you return.

The 0.1.24 console has no prompt for an F14 fix. Its nightly pass resolves a pending F14 fix. A fix whose prompt was already copied stays waiting until it expires after 14 days. See [the release notes](releases/0.1.25.md) for the other behavior changes.

## Upgrading to 0.1.24

Back up, then upgrade the server, the web console and each device. 0.1.24 runs migration 0045, which adds a column and an index and clears the mutes. Building the index blocks saves for a moment on a large store. A client before 0.1.24 works with the new server and keeps getting prompt notes of up to 300 bytes. See [0.1.24](releases/0.1.24.md).

## Upgrading to 0.1.23

0.1.23 runs no migration, and the requests between client and server did not change. Devices can update while the server and the web console are still on 0.1.22. Coming from 0.1.21 or older, follow [Upgrading to 0.1.22](#upgrading-to-0122) first.

On Windows, `cairn update` rewrites the hooks of Claude Code, Codex, Grok Build and Antigravity. Start new agent sessions afterwards, and trust the changed Cairn hooks once in Codex with `/hooks`. `cairn doctor` names a hook that is still in a form known to fail. On macOS and Linux the hooks stay as they are.

## Upgrading to 0.1.22

Upgrade the server first, then the web console, then each device. 0.1.22 runs migrations 0041 to 0044, which only add to the database. Clients 0.1.19 to 0.1.21 keep working with the 0.1.22 server. New-rule updates that count a rule only after the hook has printed it need both the client and the server on 0.1.22.

0.1.22 writes the same agent configuration as 0.1.21, so no hook needs to be trusted again and no agent needs a restart for it. Coming from 0.1.20 or older, open Codex once and trust the changed Cairn hook.

**Waiting work.** The upgrade deletes nothing that waits on a device. After `cairn update`, the new client takes over what the older release queued and sends it:

- Queued captures are sent in their order and stored once: the server recognises a copy it already holds.
- A capture stays on the device when it was queued a day or more ago and the server holds other captures of its session but no copy of this one. The session's later captures wait behind it. Cairn 0.1.19 and 0.1.20 record no time, so their queued captures count as that old.
- A session end that cannot be matched to its run is held, with the session's later captures behind it, until the server has closed the idle session, 30 minutes after its last capture.
- `cairn doctor` shows what stays behind and why. The exact rules are under [Outbox](../technical/hooks/index.md#outbox).

On a device upgraded before the server, captures still reach the older server. Three kinds wait for the server upgrade: those from a chat, those Cairn 0.1.19 or 0.1.20 had queued, and those 0.1.21 queued a day or more ago. A waiting capture keeps its session's later captures behind it.

**Going back to an older server.** An older server starts on the upgraded database. Devices still on 0.1.19 to 0.1.21 go on as before. A device that has already sent to the 0.1.22 server keeps its new captures and session ends until the server is 0.1.22 again, and then sends them. Its startup brief keeps working meanwhile, and so does recall on prompts and shell commands, after one short gap: the device only learns that the server is older when its background sender, which a hook starts, asks it. A recall that leaves the device before that answer is refused, and that prompt or command gets no memories. The same short gap can come again after the device could not reach the older server. There is nothing to clear on the device.

**Going back to an older client.** Do not run an older release on a device that has sent to a 0.1.22 server, whether by putting it back, from a second install or with a copy of its config file. The server refuses that release's new captures (HTTP 401), and the older release does not keep a refused capture. What it queued while the server did not answer stays, and after the device is updated again it follows the rules under **Waiting work**.

You may not notice it: the older hook still succeeds, and its `cairn doctor` still reports the token as accepted. The only sign is one line on the hook's error output, which an agent may not show: `cairn hook: HTTP 401 (unauthorized); check <config file> and refresh the device credential with …`, or on 0.1.19 and 0.1.20 `HTTP 401: ordered writer required`. The token is not the problem, so update the device instead of setting it up again.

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
