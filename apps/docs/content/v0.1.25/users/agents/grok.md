---
id: CM-DOC-USERS-AGENTS-GROK
title: "Grok Build"
status: accepted
description: "Install Grok Build hooks and MCP and verify discovery."
---

# Grok Build

Install Grok Build hooks and MCP server configuration for terminal and prompt recall.

## Setup and verification

```sh
cairn setup https://cairn.example.com --agent grok
cairn doctor
grok inspect
```

Supply the device token on stdin. On a previously configured device, run `cairn setup --agent grok`.

## Configuration details

- **MCP tools**: Registers the Cairn MCP server and adds `MCPTool(cairn__*)` permissions in Grok's `config.toml`.
- **Hooks**: Installs hook definitions to `hooks/cairn.json` inside the Grok configuration directory.
- **On Windows**: Grok Build runs the hooks with PowerShell, and setup writes them for it. With `GROK_SHELL=bash` set, setup writes them for Git Bash; run `cairn setup --agent grok` again after changing that variable.
- **Instructions**: Writes the 337-byte pointer line to `AGENTS.md`. The hook delivers the full session instruction.
- **Delivery**: The first tool result of a session carries the opening session brief. A prompt that names another of your projects adds one "Cairn project" card on the next tool result. Name recall is at most 3 cards per session, outside the 8-card budget. Restart Grok to activate.

See [Grok Build hook details](../../technical/hooks/grok.md).
