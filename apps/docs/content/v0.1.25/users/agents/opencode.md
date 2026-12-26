---
id: CM-DOC-USERS-AGENTS-OPENCODE
title: "OpenCode"
status: accepted
description: "Install the OpenCode plugin and MCP integration."
---

# OpenCode

Install the OpenCode V2 server plugin and MCP tools for session capture and memory retrieval.

## Setup and verification

Prerequisite: OpenCode 2 (the `@opencode/cli` npm package), with `opencode` on your `PATH`. OpenCode 1.x (`opencode-ai`) is not supported.

```sh
cairn setup https://cairn.example.com --agent opencode
cairn doctor
opencode mcp list
```

Supply the device token on stdin. On a previously configured device, run `cairn setup --agent opencode`.

## Integration details

- **Plugin**: Registers Cairn's OpenCode server plugin to capture events and checkpoint work on `Stop`.
- **Instructions**: Writes the 337-byte pointer line to `AGENTS.md`. The hook delivers the full session instruction. The Stop reminder asks for a `Dead end: what - why` line. OpenCode puts the restored brief in the compaction context.
- **Turn continuation**: OpenCode with the pre-idle plugin hook can continue the same turn once to deliver the Stop reminder. Older OpenCode hosts queue the reminder for the next prompt in that session.
- **MCP server**: Registers standard Cairn memory and skill tools. Restart OpenCode to activate.
- **Recall**: Name recall can add one "Cairn project" card, once per project and at most 3 per session, outside the 8-card budget. A personal memory saved in the project applies only there, except a rule or a preference.

See [OpenCode V2 hooks](../../technical/hooks/opencode.md).
