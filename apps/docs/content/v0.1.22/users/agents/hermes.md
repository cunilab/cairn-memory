---
id: CM-DOC-USERS-AGENTS-HERMES
title: "Hermes Agent"
status: accepted
description: "Set up a Hermes profile to use Cairn as its memory provider."
---

# Hermes Agent

Hermes connects to Cairn through a native [memory provider](../../glossary.md#provider) and separate [plugin hooks](../../glossary.md#hook).

```mermaid
flowchart TD
  accTitle: How Hermes connects to Cairn
  accDescr: The memory provider connects to the Cairn server for prompt recall and native tools. The plugin sends tool events and requests failed-command recall.
  Provider[Provider] -->|Recall & tools| Server[Cairn server]
  Plugin[Hooks] -->|Tool events| Server
```

```mermaid
flowchart TD
  accTitle: Hermes coding and gateway chat
  accDescr: A turn with no chat context is a coding checkout. It uses the session instruction, or the project override for a member. A gateway chat carries chat context and uses the chat instruction. Personal saves in that chat stay on the thread. A named project save is shared with members.
  T[Hermes turn] --> C{Chat context?}
  C -->|no| CODE[Coding checkout]
  C -->|yes| GATE[Gateway chat]
  CODE --> SESS[Session instruction]
  CODE --> PROJ[Project and personal memory]
  GATE --> CHAT[Chat instruction]
  GATE --> TAG[Chat-tagged personal memory]
  GATE --> SHARE[Named project save]
  SHARE --> MEM[Project members]
```

The provider prefetches at turn start and supplies native tools. After context compression, the next prefetch returns the restored brief once for the session that did the work. A gateway chat gets none. Hermes cannot extend a finished turn, so after a turn that edited files, Cairn's one save reminder arrives with your next prompt, also when you resume that session later. The plugin captures tool activity and returns failed-command warnings. A coding checkout uses project and personal memory. A personal memory saved inside the project applies only there, except a rule or a preference. Name recall can add one "Cairn project" card, at most 3 per session, outside the 8-card budget. A [gateway profile](hermes-gateway.md) can also keep chat-tagged personal memories.

Hermes's system prompt carries the session instruction, or the current checkout's project override if you are a member. The default is 351 bytes. The summary stays short, and the instruction tells the agent to put extra context in `detail`. An older Cairn client can get an update reminder in this system prompt. The gateway delivers it with the opening chat brief. Start a new conversation after editing the instruction. Resuming a conversation can reuse its previous system prompt.

## Check the Hermes version

Cairn requires **Hermes v2026.4.23 or newer**:
- v2026.4.16 lacks `transform_tool_result`, preventing failed-command recall.
- Releases prior to v2026.4.16 cannot load external memory providers.
- `cairn setup` and `cairn doctor` verify `__release_date__` in `hermes_cli/__init__.py`.

The system prompt behavior was tested on Hermes v0.23.5.

## Connect a profile

Target the default profile (or specify `HERMES_HOME=/path/to/profile`):

```sh
cairn setup https://cairn.example.com --agent hermes
cairn doctor
```

Start Hermes again after setup. Newer Hermes runs CLI and TUI chats in the profile's shared gateway process (`hermes gateway run`, started on demand). If that process was running during setup, start it again too: until then it keeps Cairn's tools but skips tool capture and failed-command recall. The Hermes checks in `cairn doctor` and `hermes memory status` use the profile's files. They cannot tell whether the running gateway process has loaded Cairn.

Verify provider and plugin discovery after restarting Hermes:

```sh
hermes memory status
hermes plugins list
```

- **Memory provider**: Updates `config.yaml` to set `memory.provider: cairn-memory`.
- **Plugin enabled**: Enables `plugins/cairn-memory/` in `plugins.enabled`.
- **Instruction**: Adds the 337-byte pointer line to `SOUL.md`. The hook delivers the full session instruction. Update the Cairn plugin and restart Hermes so the tools pick up field shapes. `alternatives` and `steps` are lists of texts. Send only the kind’s keys, and put anything else in `detail`.
- **Native tools**: The provider supplies memory and skill tools directly without separate MCP configuration ([Hermes provider tools](../reference/mcp.md#hermes-provider-tools)).
- **Removal**: Run `cairn setup --agent hermes --remove` to restore the previous memory provider.

## Tool availability

Ensure Hermes's built-in `memory` toolset remains enabled to expose Cairn tools to the model. For multi-user messaging platforms, configure a [dedicated gateway profile](hermes-gateway.md).
