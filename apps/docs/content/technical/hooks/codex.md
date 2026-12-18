---
id: CM-DOC-TECHNICAL-HOOKS-CODEX
title: "Codex hooks"
status: accepted
description: "Codex event mapping, hook results and command failure detection."
---

# Codex hooks

Lifecycle event integration, advisory context responses, and error detection in OpenAI Codex CLI.

- **`SessionStart` & `UserPromptSubmit`**: SessionStart records the baseline. The first UserPromptSubmit returns the brief before prompt and name recall in additionalContext. A `SessionStart` whose source is `compact` returns the restored brief in `additionalContext`. OpenAI's hooks reference lists `compact` among the SessionStart sources (`startup`, `resume`, `clear`, `compact`, `fork`) and shows a matcher of `^compact$`. See [Hooks](https://developers.openai.com/codex/hooks).
- **`PreCompact` and `PostCompact`**: `PreCompact` stays unregistered. `PostCompact` is a documented turn hook, and this setup does not subscribe to it. The compact `SessionStart` is the injection Codex documents through `additionalContext`.
- **`PreToolUse`**: Bash execution checks return advisory warnings in `additionalContext` or deny a direct worker `cairn save` with `permissionDecision`.
- **`PostToolUse`**: Captures tool results; adds name recall from a non-Cairn tool result; attaches advisory gotchas when Codex reports command failure.
- **`Stop`**: Checkpoints session work; can return `decision: "block"` to present the Stop save reminder.
- **Unified exec**: When unified exec returns unformatted output without an explicit exit status, Cairn remains silent to avoid false error recall.

See [Supported hook events](index.md#events) and [Codex setup](../../users/agents/codex.md).
