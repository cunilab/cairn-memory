---
id: CM-DOC-TECHNICAL-HOOKS-HERMES
title: "Hermes Agent and gateway hooks"
status: accepted
description: "Provider callbacks, terminal tool capture, and gateway session routing."
---

# Hermes Agent and gateway hooks

On Hermes builds that send inline tool results through `transform_tool_result`, Cairn reads the user's responses to `clarify` and attaches recall to that result. The gateway uses the same per-chat boundary as typed messages. Older Hermes builds without that transform can recall on typed messages. [Result format](https://github.com/NousResearch/hermes-agent/blob/37ed0a66f956e69c7d05689d7cdaa23feedd1cee/tools/clarify_tool.py) · [Inline result transform](https://github.com/NousResearch/hermes-agent/blob/37ed0a66f956e69c7d05689d7cdaa23feedd1cee/agent/inline_tool_executors.py).

The gateway save uses the hook's chat session so the next rule update can skip rules that session saved.

Provider callbacks, terminal tool capture, and gateway session routing.

In Hermes Agent, Cairn operates both as the external memory provider and as a standalone plugin (`kind: standalone` in `plugin.yaml`).

## Provider callbacks

| Provider callback | Cairn implementation |
| --- | --- |
| `initialize` | Registers working directory and agent context. The working directory is the `cwd` Hermes passes, else the session's directory that Hermes binds for the turn (a gateway process runs CLI turns from its own install folder), else the process's. Bypasses subagent, cron, and flush agents. |
| `system_prompt_block` | Loads the effective Cairn instruction when Hermes builds its cached system prompt with the `memory` toolset enabled. The lookup has a two-second budget. |
| `on_turn_start` | Reads the turn's session directory again, then evaluates `SessionStart` once per session and `UserPromptSubmit`. |
| `prefetch` | The first user prompt requests the brief. The next prefetch delivers it, including after a skipped turn. |
| `sync_turn` | Executes `Stop` checkpoint after completed turns. Hermes cannot continue a finished turn, so a coding session's Stop reminder is held and delivered once, phrased as "Last turn you changed N file(s)...", with the next prompt's recall, also after `hermes chat --resume` of the same session; gateway chats get none. |
| `on_pre_compress` | Runs `PreCompact` checkpoint before context compression. Its return value stays empty, so nothing is added to the summary prompt. |
| `on_session_end` | Finalizes session and queues distillation at session boundaries. |
| `on_session_switch` | Tracks session switches (`/new`, `/reset`, `/resume`, `/branch`, and compression). A compression switch does not send a second `SessionStart`. The next `prefetch` returns the restored brief once, for the session that did the work. A gateway chat gets none. Hermes documents `prefetch` as the recall text for the upcoming turn. |
| `get_tool_schemas`, `handle_tool_call` | Provides native memory and skill tools (`memory_search`, `memory_save`, etc.). |

Plugin hooks manage tool capture:
- The coding provider's `pre_tool_call` blocks direct terminal saves from recorded or marked workers when Hermes supplies the calling session ID and directory. Cairn requires at least Hermes v2026.4.23 for the blocking response and checks for session-aware plugin context. Gateway chat keeps its own tool hooks.
- `post_tool_call` captures file edits and Cairn tool calls. A non-Cairn tool result can add name recall.
- `transform_tool_result` captures terminal commands and attaches command gotchas and error recall to the result the model sees. Hermes fires it before `post_tool_call` for a single tool call and after it for a parallel batch, so the terminal capture lives in this one hook. A host without it captures terminal commands in `post_tool_call`, with no recall.

See [Native tool schemas](../../users/reference/mcp.md#hermes-provider-tools).

The pointer sentence in SOUL.md is 337 bytes. The marked block adds the cairn:begin and cairn:end comments around it. MCP initialize instructions include the same 337-byte sentence and any checkout brief. CLI sessions use the current checkout's project instruction for members and the global session instruction otherwise. The system prompt receives that full instruction. Gateway profiles read the global chat instruction and cache it per profile for 60 seconds. A failed lookup omits the block and is cached for five seconds in gateway mode. Hermes reuses the saved prompt on resume and picks up changes only when it builds a new prompt, for example after `/new` or live compression. Independently initialized background providers skip the block. Hermes review and plugin forks can inherit it when they reuse the foreground prompt.

## Gateway routing

For chat platform gateways, Cairn isolates personal memory by chat thread:

- **Salted hashes**: Sends salted hashes of platform chat and thread routes rather than raw user IDs.
- **Version requirements**: Verifies that the server reports ≥ 0.1.10 before activating chat memory.
- **Session lifecycles**: Chat sessions persist across Hermes conversation turns, finalizing after 30 minutes of idle time or upon `/new`, `/reset`, or gateway shutdown (`on_session_finalize`).
- **Chat instruction**: The cached system prompt carries the global Hermes chat instruction (up to 600 bytes).
- **Project sharing**: Searches and saves with an explicit project ID or exact project name share memory with project members rather than tagging to the chat.

See [Hermes chat recall](../../users/agents/hermes-gateway.md#hermes-chat-recall).
