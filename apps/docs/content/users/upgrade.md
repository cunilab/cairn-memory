---
id: CM-DOC-USERS-UPGRADE
title: "Upgrade Cairn"
status: accepted
description: "Back up data, upgrade matching services and clients, then verify the installation."
---

# Upgrade Cairn

Safely upgrade the Cairn server, console, and client devices across release versions without data loss.

1. **Review release notes**: Read the [release notes](releases/index.md) for all intermediate versions, including [0.1.16](releases/0.1.16.md). Upgrading from the legacy 0.1.5 store requires a fresh database ([0.1.6 breaking changes](releases/0.1.6.md#breaking-changes)).
2. **Back up database**: Run a [PostgreSQL backup](../technical/backups.md) before updating. Migrations run automatically on server startup; there is no downgrade path.
3. **Upgrade the server, then the web console**: Upgrade the server first so it can run migrations. Then upgrade `cairn-web` to the same release. Restart containers and verify health endpoints.
4. **Update client devices** after the server and the web console: Preview updates with `cairn update --check`, then run `cairn update` on each machine.
   - The updater verifies binary checksums and refreshes detected agent configurations.
   - When updating from 0.1.9, run `cairn setup <agent>` once.
   - Non-default Hermes profiles must be refreshed with their specific `HERMES_HOME`.
   - A 0.1.12 client needs a 0.1.12 server. Against an older server, agent saves, searches with the new filters, and titles over 80 or summaries over 240 characters are refused. The 0.1.13 client works with a 0.1.12 server; it changes only Hermes client guidance.
   - The 0.1.15 client works with a 0.1.14 server. Upgrade the web console and server together, since the console uses the new totals.
   - The 0.1.14 client works with a 0.1.13 server. Restart Hermes after the plugin updates and use `/new` to build a prompt with the configured Cairn instruction.
   - Upgrade the server before the 0.1.16 CLI and hooks. A 0.1.16 client offers the `status` kind, which an older server rejects. `cairn update`, or `cairn setup <agent>`, refreshes the managed instruction block to the one pointer line. For Hermes, update the Cairn plugin and restart Hermes.
5. **Verify with doctor**: Run `cairn doctor` on each machine. Confirm that project memories appear in the console and resolve in agent search queries.

See [How the client updater works](../technical/release-process.md#how-clients-update).
