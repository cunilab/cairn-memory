---
id: CM-DOC-TECHNICAL-HOOKS-ANTIGRAVITY
title: "Antigravity CLI hooks"
status: accepted
description: "PreInvocation input, deferred context and the available lifecycle events."
---

# Antigravity CLI hooks

Antigravity CLI offers `ask_question`. CLI v1.5.22 and later document a text result in `PostToolUse` and allow that text to be replaced. The hook reference does not describe the question tool's result format. Cairn uses typed-prompt recall through `PreInvocation` on Antigravity. [CLI question interaction](https://codelabs.developers.google.com/build-deploy-embed-agy-agents-cli) · [Hook result contract](https://antigravity.google/docs/hooks/#posttooluse).

Lifecycle hook integration and deferred context injection for Google's Antigravity CLI.

- **`SessionStart`**: SessionStart records the baseline. The first PreInvocation returns the brief in injectSteps.
- **`PreInvocation`**: Extracts the latest user prompt, deduplicates model invocations within a turn, and injects prompt recall and name recall via `injectSteps`.
- **`PreToolUse`**: For `run_command`, returns `allow` with a warning on matching commands or `deny` on a direct worker save.
- **`PostToolUse`**: Captures tool results; adds name recall from a non-Cairn tool result; queues failed-command cards for system injection in the subsequent `PreInvocation`.
- **`Stop`**: Checkpoints session work.
- **MCP saves**: Cairn has no verified host-owned call ID shared by the hook and MCP request. An explicit `CAIRN_SESSION_ORIGIN=automation` mark controls whether Cairn requests a hold. The shell hook can block direct worker saves independently.
- **Compaction**: Antigravity can compact a conversation automatically or with `/compact`. The CLI hook contract has no compaction or context reset event. `SessionStart` means a new conversation. The invocation and step counts on `PreInvocation`, the tool payloads, and the execution state on `Stop` do not identify a compaction. Cairn cannot reliably trigger a restored brief from these events. [Supported hook events and fields](https://antigravity.google/docs/hooks/?tab=cli#supported-events), [Antigravity compact command](https://antigravity.google/docs/commands/compact/).

The owner skipped the live probe for Antigravity CLI 1.5.32. On that build, Cairn has no verified link from an MCP save to a hook session and no verified compaction signal.

See [Host delivery matrix](index.md#command-recall-by-host) and [Antigravity CLI setup](../../users/agents/antigravity.md).
