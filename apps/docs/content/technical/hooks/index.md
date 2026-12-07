---
id: CM-REF-002
title: "Agent hooks"
status: draft
description: "Shared capture events, injection budgets, redaction and retry behavior."
---

# Agent hooks

[Hooks](../../glossary.md#hook) send selected session events to Cairn and can deliver relevant memories back to the agent.

`cairn hook <Event>` consumes JSON payloads from agent host events via stdin, redacts sensitive tokens, and delivers contextual memories or queues observations for distillation.

## Events

| Event | Execution action | Context injected |
| --- | --- | --- |
| `SessionStart` | Initializes session and repository context | Startup records the workspace baseline. The first user prompt requests the brief before prompt recall. Grok delivers the brief with its first tool result. Compaction refreshes context separately. |
| `UserPromptSubmit` | Captures user prompt text | Relevant preferences, project rules, and a matched skill card, plus name recall when the prompt names another of your projects |
| `PreToolUse` | Command warning lookup before execution | Up to 2 gotchas or procedures for matching commands |
| `PostToolUse` | Captures file edits and shell commands | File topic notes (up to 4 cards); name recall from a non-Cairn tool result; recognizes Cairn saves |
| `PostToolUseFailure` | Intercepts failed tool results (Claude Code) | Related gotchas and procedures from error output |
| `Stop` | Checkpoints session work | Evaluates Stop reminder to save reusable notes |
| `PreCompact` | Checkpoints active session before context compaction | None |
| `SessionEnd` | Concludes session and enqueues background distillation | None |

- **Automation**: Automated sessions (`CAIRN_SESSION_ORIGIN=automation`) capture and distill without prompting the Stop reminder or overwriting personal handoffs.
- **Assistant text**: Captured only when explicitly opted in via `CAIRN_CAPTURE_ASSISTANT=1`. Without it, `Stop` sends only the `Next:` and `Open:` lines of the final message (redacted, at most 10 lines and 1 KiB) for the handoff.

## Reminders (agent nudges)

- **Session instruction**: The hook appends the web-editable session instruction, the one full copy (the default is 276 bytes). It tells the agent to use Cairn as its memory and to put extra context in `detail`. The managed block in CLAUDE.md, AGENTS.md and SOUL.md, and the MCP initialize text, are one 337-byte pointer, refreshed on update. When the hook's Cairn client is older than the server, the server adds one line to the session instruction asking the agent to have the user run cairn update. Hermes and MCP-only sessions do not get this line.
- **Stop reminder**: Runs once per eligible session after file edits or corrections, asking to save up to 3 reusable notes and, if work is unfinished, to end with a `Next:` line. Suppressed if notes were already saved. Hermes coding sessions get it with the next prompt's recall instead of at Stop.
- **Nudge overrides**: Project instructions override global instructions, which override default prompts. Set Stop text to `off` to disable. Set `nudge: false` in config or `CAIRN_NO_NUDGE=1` to disable all nudges.

## Injection budget

- **Session brief**: Up to 1,800 bytes (900 B L0 Identity + 900 B L1 Essential) for modern clients (`extended_brief: true`); capped at 1,200 bytes for legacy clients. L0 Identity is pins. After the handoff, L1 Essential is one-line `{id, title}` entries: current status, then rules, then preferences, then re-learned memories. Proven entries come first, then the newest. Overflow is `N more rules and preferences (memory_search kind=rule or kind=preference)`. Text is cut at a word boundary with `...`.
- **Session ledger**: Up to 8 L2 cards shared across file topics, command warnings, error recall, and prompts per session ID; session brief cards deduplicate without spending the L2 budget.
- Automatic L2 recall checks applies_when before ranking and reserving a card. Paths match exact repository-relative files or a directory prefix ending in /. Commands match literal leading tokens. Agents match integration IDs. Every supplied dimension must match the current event. Manual retrieval and the session brief remain available.
- **Name recall**: A prompt or a non-Cairn tool result that names another of your projects injects one card starting with `Cairn project`, once per project, at most 3 per session, never in a chat. This cap is outside the 8-card budget.
- **File topics**: Evaluates up to 16 file topics; injects up to 4 topic cards of 300 bytes each. Topics exclude `status`. Command recall, topics and prompt recall skip personal applies-here memories of other projects.

## Redaction

The hook and server execute 19 ordered regex patterns replacing secrets with `[REDACTED]` prior to persistence:

1. PEM private key blocks (`-----BEGIN ... PRIVATE KEY-----`)
2. Bearer, Basic, and Token Authorization headers
3. A bare or quoted `Bearer <token>` whose token has a digit or 20+ characters
4. Userinfo in connection URLs (`scheme://user:pass@host`)
5. Password and token CLI arguments (`--password`, `--token`, `--api-key`)
6. Configuration key-value assignments (`DB_PASSWORD=...`, `"token": "..."`)
7. Database client flags (`mysql -p...`)
8. cURL credentials (`curl -u user:pass`)
9. GitHub tokens (`ghp_`, `gho_`, `github_pat_`)
10. AWS access key IDs (`AKIA...`, `ASIA...`)
11. Slack tokens (`xoxb-`, `xoxp-`)
12. Anthropic and OpenAI keys (`sk-ant-`, `sk-proj-`)
13. Stripe API keys (`sk_live_`, `sk_test_`)
14. npm package tokens (`npm_`)
15. GitLab tokens (`glpat-`)
16. Google API keys (`AIza...`)
17. JSON Web Tokens (`eyJ...`)
18. Cairn device tokens (`cdt_...`)
19. Legacy Hermes owner IDs

## Outbox

A local disk [outbox](../../glossary.md#outbox) (`outbox.json` in config dir, or `CAIRN_OUTBOX`) queues transient capture failures:

- **Binding**: Bound strictly to the server URL and device token hash.
- **Capacity**: Buffers up to 256 events (oldest dropped when full). Retries up to 10 times with backoff.
- **Replay**: Successfully delivered hook events automatically flush and replay queued records.

## Setup

See [Agent setup guide](../../users/agents/index.md#setup) for configuration and token registration.

## Command recall by host

| Host | Warning lookup (PreToolUse) | Failed-command recall (PostToolUse) |
| --- | --- | --- |
| **Claude Code** | Bash `PreToolUse` returns `additionalContext`. | `PostToolUseFailure` attaches error context to output. |
| **Codex** | Bash `PreToolUse` returns `additionalContext`. | `PostToolUse` attaches context if nonzero exit is reported. |
| **Grok Build** | Bash `PreToolUse` runs before execution; delivered with batch. | `PostToolUse` accepts `additionalContext` for nonzero exits. |
| **Antigravity CLI** | `run_command` `PreToolUse` returns `allow` with warning reason. | `PostToolUse` queues cards for next `PreInvocation.injectSteps`. |
| **OpenCode V2** | `execute.before` queues warning; delivered via next `context` hook. | `execute.after` queues error cards for next context hook. |
| **Hermes Agent** | Policy event has no advisory channel; evaluated in `post_tool_call`. | `transform_tool_result` attaches recall to terminal output. |

## Prompt recall by host

| Host | Prompt injection mechanism |
| --- | --- |
| **Claude Code & Codex** | `UserPromptSubmit` returns `hookSpecificOutput.additionalContext`. |
| **Grok Build** | `UserPromptSubmit` captures prompt; defers card injection to next `PostToolUse`. |
| **Antigravity CLI** | `PreInvocation` injects cards via `injectSteps` (deduplicates within execution). |
| **OpenCode V2** | Prompt hook queues matched cards for delivery in the next `session.hook("context")`. |
| **Hermes Agent** | Memory provider's `on_turn_start` evaluates prompt; `prefetch` appends cards. |
