---
id: CM-DOC-TECHNICAL-HOOKS-ANTIGRAVITY
title: "Antigravity CLI hooks"
status: accepted
description: "PreInvocation input, deferred context and the available lifecycle events."
---

# Antigravity CLI hooks

Lifecycle hook integration and deferred context injection for Google's Antigravity CLI.

- **`SessionStart`**: SessionStart records the baseline. The first PreInvocation returns the brief in injectSteps.
- **`PreInvocation`**: Extracts the latest user prompt, deduplicates model invocations within a turn, and injects prompt recall and name recall via `injectSteps`.
- **`PreToolUse`**: For `run_command`, returns `allow` with a warning on matching commands or `deny` on a direct worker save.
- **`PostToolUse`**: Captures tool results; adds name recall from a non-Cairn tool result; queues failed-command cards for system injection in the subsequent `PreInvocation`.
- **`Stop`**: Checkpoints session work.
- **Compaction**: Antigravity can compact a conversation automatically or with `/compact`. The CLI hook contract has no compaction or context reset event. `SessionStart` means a new conversation. The invocation and step counts on `PreInvocation`, the tool payloads, and the execution state on `Stop` do not identify a compaction. Cairn cannot reliably trigger a restored brief from these events. [Supported hook events and fields](https://antigravity.google/docs/hooks/?tab=cli#supported-events), [Antigravity compact command](https://antigravity.google/docs/commands/compact/).

See [Host delivery matrix](index.md#command-recall-by-host) and [Antigravity CLI setup](../../users/agents/antigravity.md).
