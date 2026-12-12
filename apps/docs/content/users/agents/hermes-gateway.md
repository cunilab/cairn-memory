---
id: CM-DOC-USERS-AGENTS-HERMES-GATEWAY
title: "Hermes chat gateway"
status: accepted
description: "Connect a dedicated Hermes gateway profile and control which chats and projects share memory."
---

# Hermes chat gateway

A [gateway](../../glossary.md#gateway) gives Hermes a dedicated messaging profile with [chat-scoped memory](../../glossary.md#chat-tag).

## Hermes gateway

Use a dedicated Hermes profile with `plugins.isolation: in_process`. The Cairn 0.1.14 system prompt behavior was tested on Hermes v0.23.5 with a Cairn 0.1.13 server. See the [upgrade guide](../upgrade.md) for version compatibility.

```sh
HERMES_HOME=/path/to/gateway/profile cairn setup hermes --gateway
```

- **Tools exposed**: Exposes native `memory_search`, `memory_save`, and the four [global skill tools](../reference/mcp.md#tools) (excluding terminal/code-editing tools).
- **Restart**: Start the gateway process again after setup, then send `/new`. A gateway that was running during setup shows no Cairn tools until it starts again; a tool call it still makes returns an error saying so.
- **Status checks**: The Hermes checks in `cairn doctor` and `hermes memory status` use the profile's files. They cannot tell whether the running gateway process has loaded Cairn.
- **Chat salt**: Preserves the profile's chat salt to retain access to existing chat memories.
- **Removal**: Run `HERMES_HOME=/path/to/gateway/profile cairn setup hermes --remove`.

## Hermes chat recall

- **Chat boundary**: Memories saved without an explicit project are stored as personal records tagged with the chat thread ID. Only that specific chat and the gateway account's web session can read them. A personal memory saved in the chat stays in that chat, whatever its kind. Search and pins still show your own memories from every project. A held note stays out of search.
- **Project sharing**: Explicit searches and saves can target a project by exact name or ID if the gateway account is a member. Project saves are shared across all project members without chat tags.
- **Candidates**: All memories saved from group chats default to candidate status (`new`).
- **Chat instruction**: Hermes includes the global chat instruction in the system prompt for every turn. The managed block in `SOUL.md` is the 337-byte pointer line. The hook delivers the full session instruction. After an edit, allow up to 60 seconds for the lookup cache to expire, then send `/new`. Existing conversations can keep the prior instruction until Hermes rebuilds their prompts. Background reviews and plugin forks that reuse the prompt can see the same instruction.
- **Chat saves**: Chat saves accept `detail` (up to 8,000 characters). The summary stays short. The chat tool has a typed fields schema listing every field; the server checks which fields belong to each kind. `alternatives` and `steps` are lists of texts. Note and status have no fields. Put anything else in `detail`. Update the Cairn plugin and restart the gateway so chats get that schema. See [Hermes gateway tools](../reference/mcp.md#hermes-gateway-tools).
- **Session management**: Each thread maintains an independent session and 8-card recall ledger. Name recall does not run in chats. Sessions finalize after 30 minutes of idle time or upon `/new` or `/reset`.

See [Native chat tool arguments](../reference/mcp.md#hermes-gateway-tools) and [Gateway protocol](../../technical/hooks/hermes.md#gateway-routing).
