---
id: CM-DOC-TECHNICAL-HOOKS-CODEX
title: "Codex hooks"
status: accepted
description: "Codex event mapping, hook results and command failure detection."
---

# Codex hooks

Codex CLI 0.179.0 sends successful `request_user_input` results through the function-tool hook. Cairn reads the selected labels and free text from the structured answer lists and returns context in `PostToolUse`. [Question handler](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/core/src/tools/handlers/request_user_input.rs) · [Hook dispatch](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/core/src/tools/registry.rs).

The asynchronous question tool returns an acknowledgement at tool completion. That hook result carries no answer. [Async handler](https://github.com/openai/codex/blob/rust-v0.179.0/codex-rs/core/src/tools/handlers/request_user_input_async.rs).

Lifecycle event integration, advisory context responses, and error detection in OpenAI Codex CLI.

- **`SessionStart` & `UserPromptSubmit`**: SessionStart records the baseline. The first UserPromptSubmit returns the brief before prompt and name recall in additionalContext. A `SessionStart` whose source is `compact` returns the restored brief in `additionalContext`. OpenAI's hooks reference lists `compact` among the SessionStart sources (`startup`, `resume`, `clear`, `compact`, `fork`) and shows a matcher of `^compact$`. See [Hooks](https://developers.openai.com/codex/hooks).
- **`PreCompact` and `PostCompact`**: `PreCompact` stays unregistered. `PostCompact` is a documented turn hook, and this setup does not subscribe to it. The compact `SessionStart` is the injection Codex documents through `additionalContext`.
- **`PreToolUse`**: Bash execution checks return advisory warnings in `additionalContext` or deny a direct worker `cairn save` with `permissionDecision`.
- **`PostToolUse`**: Captures tool results; adds name recall from a non-Cairn tool result; attaches advisory gotchas when Codex reports command failure.
- **`Stop`**: Checkpoints session work; can return `decision: "block"` to present the Stop save reminder.
- **Windows**: Codex runs a hook with `powershell -NoProfile -Command`, or `cmd.exe /C` when it has no PowerShell, and takes a handler's `commandWindows` over its `command`. Setup on Windows writes both. `commandWindows` leaves the path of `cairn.exe` unquoted and double-quotes the config path, which both shells run. A `cairn.exe` path with a space or another shell character, or a config path with `$`, a backtick or `%`, makes it `& '<path>' …`, which only PowerShell runs. [Hook runner](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/hooks/src/engine/command_runner.rs).
- **Unified exec**: When unified exec returns unformatted output without an explicit exit status, Cairn remains silent to avoid false error recall.

See [Supported hook events](index.md#events) and [Codex setup](../../users/agents/codex.md).
