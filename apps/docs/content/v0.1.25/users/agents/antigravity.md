---
id: CM-DOC-USERS-AGENTS-ANTIGRAVITY
title: "Antigravity CLI"
status: accepted
description: "Connect Antigravity CLI to Cairn and verify its managed integration."
---

# Antigravity CLI

Connect Google's Antigravity CLI to Cairn using managed hooks and MCP tools.

## Setup and verification

```sh
cairn setup https://cairn.example.com --agent antigravity
cairn doctor
agy mcp list
```

Supply the device token on stdin. On a previously configured device, run `cairn setup --agent antigravity`.

## Integration details

- **Hooks registered**: Registers `SessionStart`, `PreInvocation`, `PreToolUse`, `PostToolUse`, and `Stop` hooks.
- **On Windows**: Antigravity runs the hooks with `cmd.exe`, and setup writes them for it. Setup refuses a `cairn` or config path that holds `%NAME%`, because `cmd.exe` would expand it.
- **MCP permissions**: Automatically grants `mcp(cairn/*)` in `~/.gemini/antigravity-cli/settings.json`. Explicit host ask/deny rules take precedence.
- **Compaction**: Antigravity can compact the conversation. Its hook API gives Cairn no signal to restore the session brief. [Antigravity hook events](https://antigravity.google/docs/hooks/?tab=cli#supported-events).
- **Restart**: Restart the CLI after setup to load updated MCP schemas.

See [Antigravity CLI hook details](../../technical/hooks/antigravity.md).
