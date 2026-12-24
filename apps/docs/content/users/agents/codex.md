---
id: CM-DOC-USERS-AGENTS-CODEX
title: "Codex"
status: accepted
description: "Register Cairn with the native Codex CLI and trust its installed hooks."
---

# Codex

Register Cairn with OpenAI Codex CLI, approve MCP servers, and configure global instructions.

## Setup and verification

Prerequisite: Ensure the `codex` CLI is on your `PATH`.

```sh
cairn setup https://cairn.example.com --agent codex
cairn doctor
codex mcp list
```

Supply the device token on stdin. On an existing device, run `cairn setup --agent codex`.

## Configuration details

- **MCP server**: Adds `mcp_servers.cairn` with `default_tools_approval_mode = "approve"` (including for `codex exec`).
- **Trust hooks**: Trust the installed Cairn hooks when prompted in Codex.
- **After updating from 0.1.20 or older**: Codex stops each new session at "Hooks need review" until you open Codex once and trust the changed Cairn hook, whose `PostToolUse` matcher includes `request_user_input`.
- **Instructions**: Writes the 337-byte pointer line to `${CODEX_HOME:-~/.codex}/AGENTS.md`. The hook delivers the full session instruction. A non-empty `AGENTS.override.md` takes precedence if present.
- **Recall**: Name recall can add one "Cairn project" card, once per project and at most 3 per session, outside the 8-card budget. A personal memory saved in the project applies only there, except a rule or a preference.

See [Codex hook details](../../technical/hooks/codex.md).
