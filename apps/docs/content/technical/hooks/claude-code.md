---
id: CM-GUIDE-002
title: "Capture Claude Code activity into Cairn"
status: accepted
description: "Use the Claude Code hook response envelope or wire Cairn for one project."
---

# Capture Claude Code activity into Cairn

The managed `PostToolUse` hook for `AskUserQuestion` recalls from selected labels, free-form responses and user notes. It reads the structured tool result and adds context alongside it. Run `cairn setup claude` or `cairn update` and restart to refresh older settings. `cairn doctor` reports a missing matcher. [Hook reference](https://code.claude.com/docs/en/hooks#posttooluse) · [Question output fields](https://code.claude.com/docs/en/agent-sdk/typescript#askuserquestion).

Configure Claude Code hook events, response envelopes, and per-project hook settings.

Download the sample [claude-code-hooks.json](../../../public/examples/claude-code-hooks.json) to configure project-level hooks.

## Hook event mapping

| Claude event | Cairn hook action | Injected context |
| --- | --- | --- |
| `SessionStart` | Records the baseline | SessionStart records the baseline. The first UserPromptSubmit returns the brief before prompt and name recall in additionalContext. A `SessionStart` whose source is `compact` returns the restored brief in `additionalContext`. |
| `UserPromptSubmit` | Prompt capture and lookup | Matching preferences and personal rules by name, other prompt matches, one skill card, plus name recall when the prompt names another of your projects |
| `PreToolUse` | Save guard, native memory guard and command warnings | Denies direct worker saves and guarded native memory writes. Links MCP saves or denies them if the link cannot be written. |
| `PostToolUse` | File edit and command capture | File topic notes on first edit of a file path, and name recall from a non-Cairn tool result |
| `PostToolUseFailure` | Terminal error interception | Related gotchas and remedies for failed commands |
| `Stop` | Checkpoint session state | Prompts the Stop reminder to save reusable notes. A dead end is one line, `Dead end: what - why`. |
| `PreCompact` | Checkpoint when the session worked | Prints nothing. The compact `SessionStart` returns the restored brief. |
| `SessionEnd` | Finalize session | Enqueues background distillation |

## Windows

Setup writes each handler in Claude Code's [exec form](https://code.claude.com/docs/en/hooks#exec-form-and-shell-form): `command` is `cairn.exe` and `args` holds the rest. Claude Code starts the program with no shell, so Git Bash is not needed and no path needs quoting.

Exec form needs Claude Code 2.1.139 or newer. When `claude --version` reports an older one, setup keeps the shell form, which needs Git Bash, and says so. When the version cannot be read, setup writes the exec form.

A host that reads these settings but drops `args`, as Grok Build does, starts `cairn` with no arguments. Cairn then exits 0 and prints nothing, so no prompt or tool call is blocked.

## Manual setup

1. Generate a device token in the console under **Settings → Devices**.
2. Run `cairn setup <server-url>` with the token on stdin.
3. In your project checkout, initialize membership with `cairn init`.
4. Copy the `hooks` section of `claude-code-hooks.json` into `.claude/settings.local.json`.
5. Test the hook manually:
   ```bash
   printf '%s' '{"session_id":"test","cwd":"'"$PWD"'","prompt":"test"}' \
     | cairn hook UserPromptSubmit --agent claude
   ```
6. Restart Claude Code and verify in `/hooks`.

See [Agent hooks contract](index.md#events) and [Claude Code integration](../../users/agents/claude-code.md).
