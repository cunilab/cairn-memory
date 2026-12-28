---
id: CM-DOC-TECHNICAL-HOOKS-OPENCODE
title: "OpenCode V2 hooks"
status: accepted
description: "OpenCode plugin events and deferred delivery in model context."
---

# OpenCode V2 hooks

OpenCode 2.4.1 includes structured answers in the `question` tool's result metadata. The plugin sends those values to Cairn during `execute.after` and adds the recalled context before the next model call. [Question tool](https://github.com/anomalyco/opencode/blob/v2.4.1/packages/core/src/tool/plugin/question.ts) · [Plugin callback](https://github.com/anomalyco/opencode/blob/v2.4.1/packages/plugin/src/promise/tool.ts).

OpenCode V2 server plugin hooks, execution interception, and deferred context delivery.

The native OpenCode V2 plugin integrates with server lifecycle hooks:

- **`execute.before`**: Forwards shell calls, including in ignored folders. Throws to stop the tool only when Cairn returns a structured denial. Queues advisory command warnings for the next context hook.
- **`execute.after`**: Captures execution outcomes; adds name recall from a non-Cairn tool result; queues related gotchas and error remedies when commands fail.
- **Prompt hook**: Analyzes user prompts and queues a named preference or personal rule, or another prompt match, plus name recall when the prompt names another of your projects. The prompt callback queues the first brief for the context callback. A context callback before the first prompt initializes the session. The prompt callback forwards ignored-folder prompts so Cairn can record the first-prompt claim without capturing the prompt.
- **`session.hook("context")`**: Injects queued warnings, prompt cards, and error context into the subsequent model context.
- **`Stop`**: Checkpoints active work. OpenCode 2.4.1 exposes `experimental.idle` before the turn ends. If Cairn has a reminder, the plugin submits a synthetic message once to continue that execution. On hosts without this hook, a completion event stages the reminder for the next prompt in that same session. [OpenCode plugin source](https://github.com/anomalyco/opencode/blob/v2.4.1/packages/plugin/src/promise/session.ts), [OpenCode synthetic message API](https://opencode.ai/docs/build/api#session-synthetic).
- **No session end**: OpenCode 2.4.1 has no session-end or exit hook for plugins, so Cairn sends no `SessionEnd`. An OpenCode session closes at the server's idle sweep, 30 minutes after its last capture.
- **Compaction**: The compaction hook checkpoints with `Stop`, then sends `SessionStart` with source `compact` and puts the [restored brief](../../glossary.md#restored-brief) in the compaction context. It starts with "Restored after compaction." When the session has observations, the handoff summary and up to five file paths follow.

See [Host delivery matrix](index.md#command-recall-by-host) and [OpenCode setup](../../users/agents/opencode.md).
