---
id: CM-DOC-TECHNICAL-HOOKS-GROK
title: "Grok Build hooks"
status: accepted
description: "Grok Build delivers the brief and prompt suggestions with tool results."
---

# Grok Build hooks

Grok's `ask_user_question` hook exposes formatted model text. The checked source combines question wording, labels, previews and notes without escaping them. Its optional ID-based format can omit notes on selected options. Cairn uses typed-prompt recall on Grok. [Question result formatter at 2bdd1d6](https://github.com/xai-org/grok-build/blob/2bdd1d6a6369de0e8c68132ea4539e9abd9e14a8/crates/codegen/xai-grok-tools/src/implementations/grok_build/ask_user_question/format.rs).

Event processing and deferred context delivery mechanisms for Grok Build CLI.

- **`SessionStart`**: Captures initial workspace state. Because Grok discards advisory output on startup, the brief is deferred and delivered with the first `PostToolUse` tool result. Grok sends no compact `SessionStart`. A subagent's own session does not fire `SessionStart`.
- **Child session**: An event that carries `subagentType` marks that session automated, the same way an Orca worker session is marked. Later captures in the session keep `context.origin` `automation` even when they omit the field. Distilled notes are held, and the handoff does not replace the developer's. The parent session omits `subagentType`, so it stays unmarked.
- **After compaction**: `PreCompact` checkpoints, prints nothing, and arms the restored brief. That flag survives the compact process's `SessionEnd`. The next tool result in that session delivers the restored brief once, in the same process or after a resume. The tool result after that one does not.
- **`UserPromptSubmit`**: Captures and analyzes the prompt. Prompt recall waits for the next `PostToolUse`. A project named in the prompt is kept and checked on the next tool result, after the brief has stored the project list.
- **`PreToolUse`**: Denies a direct worker save or attaches advisory command warnings to the tool batch. Grok delivers this context together with the tool result, not before the command runs.
- **`PostToolUse`**: Captures tool execution; adds name recall from the kept prompt and from a non-Cairn tool result; returns related gotchas and remedies when commands exit with non-zero status. A command warning for the same gotcha does not hide that card. The failure card is once per error.
- **Checkpoints**: Supports `Stop`, `PreCompact`, and `SessionEnd` for state distillation.

See [Host delivery matrix](index.md#command-recall-by-host) and [Grok Build setup](../../users/agents/grok.md).
