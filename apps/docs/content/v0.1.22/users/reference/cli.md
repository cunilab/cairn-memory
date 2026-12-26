---
id: CM-DOC-USERS-REFERENCE-CLI
title: "CLI"
status: accepted
description: "Reference for CLI commands, configuration, exit behavior and device setup."
---

# CLI

Command-line interface reference for setup, diagnostics, memory operations, and agent hooks.

Look up memory and integration terms in the [glossary](../../glossary.md).

## Configuration

Cairn stores client configuration and device tokens locally with restricted permissions:

- **File resolution**: Checked in order:
  1. `CAIRN_CONFIG` (if set and non-empty)
  2. `$XDG_CONFIG_HOME/cairn/config.json`
  3. `~/.config/cairn/config.json`
  4. `%APPDATA%\cairn\config.json` (Windows)
- **Permissions**: Created with mode `0600` via an atomic temporary file rename.
- **Ignored environment variables**: `CAIRN_URL` and `CAIRN_DEVICE_TOKEN` are explicitly ignored to avoid credential leaks; a warning is logged to stderr without printing the value.
- **Server URL**: Must use `https://` (or `http://` strictly for loopback addresses). Redirects are not followed; proxies are bypassed on loopback. Every API request targets `<url>/cairn-memory/...`.

## CLI commands

```sh
# Setup & Maintenance
cairn setup
cairn setup --agent <name>|--all [--yes]
cairn setup [--url <url>] [--token <token>] [--agent <name>|--all]
cairn setup <url> [--agent claude|codex|opencode|grok|antigravity|hermes] [--remove|--keep-native-memory|--gateway]
cairn setup <agent> [--remove|--gateway]
cairn init [name] [--yes] [--about <text>]
cairn doctor
cairn fixes [apply [id]]
cairn update [--check]
cairn import claude-memory [--yes]
cairn outbox drain

# Memory & Skill Operations
cairn search <query> [--kind k] [--limit n]
cairn get <id>... [--detail]
cairn save [<json>|-]
cairn feedback <id> helpful|wrong
cairn forget <id>

# Low-level Transport & Version
cairn mcp
cairn hook <Event> ...
cairn --version

# Help
cairn --help
cairn help <command>
cairn <command> --help
cairn <command> <option> --help
```

Each command has a help page with examples, and so does each of its options. `-h` works like `--help`. Asking for help reads no config and changes nothing.

## Setup

| Command | What it does |
| --- | --- |
| `cairn setup` | Asks for the server URL and device token if they are not saved (the token is hidden on macOS and Linux), then shows the agent checklist. Leaving the checklist saves nothing. |
| `cairn setup --agent --all` | Shows the agent checklist, then applies it. |
| `cairn setup --agent <name>` | Sets up one agent with the saved server and token. |
| `cairn setup --url <url>` | Saves the server URL only. A saved token stays, and without one it stays empty. Both cases print a warning. |
| `cairn setup --token <token>` | Saves the device token only. It needs a saved URL, or `--url`. |
| `cairn setup <url>` | Saves the URL and reads the token from a prompt (hidden on macOS and Linux), or from standard input. |

`--url` and `--token` can be combined with `--agent`: setup saves first, then sets up the agent. Without a saved token it saves the URL and stops before setting up any agent; `--remove` needs no token. Flags work in any order. `--remove`, `--gateway` (Hermes) and `--keep-native-memory` (Claude Code) apply to one agent. `cairn setup <url> --agent claude` turns the Claude Code memory guard back on unless you pass `--keep-native-memory`; the other forms keep your earlier choice.

A token given with `--token` stays in your shell history and shows in the process list while the command runs. To keep it out, use `cairn setup <url>` and type it at the prompt. Ctrl-C there cancels, and nothing is saved.

### Agent checklist

The checklist has one row for each supported agent: set up, found, or not found. An agent is found when its command is on `PATH`: `claude`, `codex`, `opencode`, `grok`, `agy` (Antigravity CLI) or `hermes`. On Windows the lookup follows `PATHEXT`.

- Agents already set up start ticked. While no agent on this device uses Cairn, the agents found start ticked too. While one does, the others start unticked, so Enter does not set up again an agent you removed. If you remove Cairn from every agent, the found ones start ticked again.
- An agent that is not found and not set up cannot be ticked.
- Space ticks, Enter applies, Esc or Ctrl-C changes no agent.
- Unticking an agent that uses Cairn removes Cairn from it. Setup lists the files first and asks you to confirm.
- Each agent gets its own result. A failure does not stop the others, and setup exits `1` if any failed.
- `--yes` skips the list: it sets up every agent found and removes none. Without a terminal, use `--yes` or `--agent <name>`.

### Diagnostics and execution details

- **`doctor`**: Runs health checks on configuration, network, semantic search, project attachment, and agent integrations. It checks an agent when its command is on `PATH` or Cairn is already set up in it. Doctor checks that the selected config’s worker-state directory is writable, reports retained outbox work and the reason a session or the legacy cutover is held, and reports the automation mark inherited from the launcher. For Codex, Claude Code and Antigravity it also measures the instruction file against the length that agent documents it will read. Doctor restores a missing save hook in managed Claude Code settings or repairs an older matcher and asks you to restart Claude Code. Prints `ok|warn|fail` lines and exits `1` on any failure. Before the checks, doctor tries pending [device fixes](../help/doctor.md#automated-fixes). It can update Cairn, refresh Cairn-managed agent integrations, or create a missing `.cairn/project.json` in the matching checkout.
- **`outbox drain`**. Runs an outbox pass for the selected configuration. To include a legacy queue at a custom location, set `CAIRN_OUTBOX` for that pass. The current spool location stays fixed.
- **`hook`**: Low-level capture and injection runner executed by host agents ([Agent hooks](../../technical/hooks/index.md)).
- **`init --about`**: Sets the one-line project description (`about`), at most 240 bytes. Cairn redacts it. Any member can set it, and the last write wins. A name that starts with `E2E ` is a test project.
- **`save`**: Takes one JSON record. A `session_id` or `hold` written in the record is dropped before the request, as for the MCP tool: only a host names the session, and only Cairn sets `hold`, from local evidence (the `CAIRN_SESSION_ORIGIN=automation` mark; the CLI has no session ID to consult). Supported pre-tool hooks deny direct shell saves in known workers and point to `memory_save` or a normal session.
- **`get --detail`**: Reads extra context in `detail`. The summary stays short.
- **`fixes`**: Lists and applies automated remediations recommended by the server. F13 is "Review a lesson agents keep re-learning", a copy-prompt card for a memory saved 3 or more times.

[Input and response shapes](mcp.md#tools) · [Doctor](../help/doctor.md) · [Upgrade](../upgrade.md) · [Claude Code import](../agents/claude-code.md#import-claude-code-memory)
