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
| `SessionStart` | Initializes session and repository context | The first user prompt requests the brief before prompt recall. Grok delivers the brief with its first tool result. A compact `SessionStart` returns the brief again, once, starting with "Restored after compaction." Grok sends no compact `SessionStart`. `PreCompact` arms the restored brief, the flag survives that process's `SessionEnd`, and the next tool result in that session delivers it once. |
| `UserPromptSubmit` | Captures user prompt text | Named matches for preferences and personal rules, other prompt matches, one skill card, plus name recall when the prompt names another of your projects |
| `PreToolUse` | Command warning lookup before execution. For Claude Code's `mcp__cairn__memory_save`, records the tool-use and session IDs locally, even in a `.cairnignore` folder. | Up to 2 gotchas or procedures for matching commands |
| `PostToolUse` | Captures file edits and shell commands | File topic note (at most 2 memories in one note of at most 300 bytes; a count line when 3 or more match); name recall from a non-Cairn tool result; recognizes Cairn saves |
| `PostToolUseFailure` | Intercepts failed tool results (Claude Code) | Related gotchas and procedures from error output |
| `Stop` | Checkpoints session work | Evaluates Stop reminder to save reusable notes |
| `PreCompact` | Checkpoints active session before context compaction | None. The hook prints nothing. On Grok this event arms the restored brief. The flag survives the compact process's `SessionEnd`, and the next tool result in that session delivers it once. |
| `SessionEnd` | Concludes session and enqueues background distillation | None |

- **Automation**: Automated sessions capture and distill without prompting the Stop reminder or overwriting personal handoffs. A session is automated when `CAIRN_SESSION_ORIGIN=automation`, when its first prompt starts with `You are working inside Orca, a multi-agent IDE. You are a dispatched worker.`, or when a Grok event carries `subagentType`. That sentence is Orca's worker prompt: if Orca changes it, the session is treated like any other. A Grok child session carries `subagentType` on its own events, starting with `UserPromptSubmit`. Claude subagent fields do not mark the session, because those events use the parent session id. The mark survives a session end for the same session id. Sweep removes it after seven days.
- **Claude Code saves**. The managed `PreToolUse` hook records the tool-use ID and session ID under the selected Cairn configuration's `hook-state` directory, and whether the session was automated at that moment (its mark, its stored state or the environment). The local index holds up to 1,024 entries. Entries expire after 10 minutes and are pruned when the hook records another call and by the session-start sweep, under the index's own lock. A live entry recorded again by a different session is ambiguous and links to nothing until it expires; the same session recording it again stays valid, and keeps the automated bit. When the index is full, the oldest entry is dropped and the file keeps an overflow time for that server (the entry's expiry). While it lasts, a tool-use ID the index does not hold is recorded as ambiguous, because the dropped entry may have been another session's. The automated bit stays with the entry: a save delivered or retried after its session ended (the mark is then a tombstone) is still held. Before it sends a Claude Code save, the MCP client reads the selected configuration again and uses its credential, because the hook that bound the call ran under it. It looks the call up using the server URL and that credential for each attempt, including a retry after a 401. It never moves a binding from one credential to another, so a call whose hook ran under the old credential is refused while an automated session is active, on every repeat and in a restarted process. Run `cairn doctor` to repair an older managed matcher.
- **Requested hold**. The server holds a save only when its session row says automation, and that row comes from hook captures that can be missing or late. So the client also sends `hold: true` on an explicit save (each item of a batch) when local evidence says the session is automated: `CAIRN_SESSION_ORIGIN=automation` in the process; the session's automated mark in `hook-state` (every host: Claude Code, Codex, OpenCode and Hermes write one when they see the session is automated, keyed by server URL, host and session, so a token rotation or an MCP restart does not hide it); the session's own stored state (Codex, OpenCode and Hermes), when no mark answers; or, for Claude Code, the automated bit recorded with the save call. It first asks `/health` for the server version and sends the flag only to 0.1.20 or later. A reply with no version, or one that cannot be parsed, is treated like an older server: the flag is not sent and the save goes through. A failed request is a retryable local error and sends nothing. A 0.1.19 server has no held worker saves at all, so a worker's save there is active, as in 0.1.19. Every save path goes through one function, which drops a `hold` the model wrote. `cairn save` has no session ID, so it asks only under the environment mark, and it drops a `session_id` written in the record, as MCP and Hermes do.
- **Damaged local state**. A missing index file is empty. A file that cannot be read or parsed is an error, never empty: no hook or sweep rewrites it, and a Claude Code save whose session cannot be checked returns a retryable tool error (`Cairn could not read its local save records (<file>), so it cannot tell which session made this save. Remove the damaged file in the hook-state folder next to your Cairn config file, then retry the save.`) and sends nothing. Removing the named file clears the error; its entries are short-lived. A session's own state file that cannot be read or parsed is not rewritten either: the hook moves it to `<name>.json.damaged`, starts that session empty and keeps working. An explicit Codex, OpenCode or Hermes save from that session is then refused with the same error, naming the copy, unless the session's mark or the environment already says it is automated. Removing the copy clears the error; the sweep removes it after seven days.
- **Unlinked Claude saves**. When a save carries a tool-use ID and the index has no usable entry (none, expired, ambiguous, or recorded under a rotated credential), the MCP client checks the automated marks. A mark is a keyed hash of the server URL, the host and the session, and the time of the session's last hook event. It is not keyed by the credential: the file sits beside the selected config file, so a token rotation or a restarted MCP process still finds it. Bindings stay credential-specific. It lives in `hook-state/claude-automated.json` (up to 4,096 entries), is refreshed on that session's hook events, and expires 24 hours after the last event. **Marks are per device and server, not per account.** An automated session of another account on the same device and server can make an unlinked Claude Code save refuse, as the rule says: while a worker is active on the device. Each hook run orders its mark update by when the run started, in milliseconds: an older event never lowers the newest time, and `SessionEnd` replaces the mark with a tombstone (same expiry) so a hook that started earlier cannot recreate it. `SessionEnd` leaves that end barrier even when the session has no mark yet, so a first hook that is still running cannot create a live mark after the end; it never displaces a live mark. A later event, such as a resumed session, marks it again, even in the same second as the end. When the list is full, finished sessions go first, then the oldest live mark; a dropped live mark leaves an overflow time for that server (its expiry). Until then the client treats an automated session as active, and an explicit save from any session of that server with no live mark (any host, linked or not, from any folder) is refused with a retryable error (`Cairn tracks more automated sessions than it can keep on this device, so it cannot tell whether this save comes from one. Retry the save later, or run cairn doctor.`). Overflow needs more than 4,096 automated sessions in 24 hours on one device. It never makes an ordinary session automated, and it does not touch another server. While any live mark exists, an unlinked save is refused with a retryable tool error and nothing is saved. Without a mark the save goes through under ordinary rules. A `.cairnignore` folder still records the tool-use ID and the mark (they hold no checkout content) and nothing else. The Orca preamble is checked as a prefix in memory only. The mark also records whether the session's automated start was in such a folder (the ignored-start bit); the bit stays through refreshes until `SessionEnd` or expiry, and the save hook copies it to the tool-use ID's entry, so the save is refused whatever the current folder. Hooks in a normal folder read the same mark when they decide a capture's origin, so a worker that moved out of an ignored folder is captured as automation. An automated session's save from an ignored folder is refused (`This folder is ignored by Cairn (.cairnignore), so an automated session cannot save here. Save it from a normal session, or remove the ignore.`), because the server never saw the session and cannot hold it. Codex, OpenCode and Hermes sessions are marked the same way, and only Claude Code's unlinked-save check reads the Claude entries: their explicit save, with the session ID their hook or MCP metadata names, is refused before any request, from any folder, when they started automated in an ignored folder. A session that never ends leaves its mark for up to 24 hours. Both index files are small JSON objects with `entries` and `overflow` (a server's expiry time); a bare list written by an earlier build is still read, and an entry without a millisecond time keeps its second. The session-start sweep never deletes the two index locks. [Claude Code hook payload](https://code.claude.com/docs/en/hooks#pretooluse).
- **Assistant text**: Captured only when explicitly opted in via `CAIRN_CAPTURE_ASSISTANT=1`. Without it, `Stop` sends only the `Next:`, `Open:` and `Dead end:` lines of the final message (redacted, at most 10 lines and 1 KiB) for the handoff. A dead end is one line, `Dead end: what - why`.
- **Session files**. Checkpoints and handoffs attribute paths from this session’s file-edit tool events. A file can already be dirty when a session edits it. Shell-only edits and other unattributed checkout changes stay outside the handoff’s file list. The list holds up to 20 paths.
- **Last request**: When a handoff has a later request and no explicit next step, Cairn stores it as `Last request:`. A request over 100 characters ends with an ellipsis at a nearby word boundary, or at a character boundary for unbroken text.
- **Git deadline**: A hook's Git deadline covers both the process and its output. If Git exits while a child still holds its output open, the hook stops reading at the same deadline and skips further Git calls for that event.

```mermaid
flowchart TD
  accTitle: Hook event dispatch
  accDescr: A compact SessionStart returns the restored brief. Grok sends no compact SessionStart. PreCompact arms the restored brief, the flag survives that process's SessionEnd, and the next tool result carries it once. The first prompt, Antigravity PreInvocation, or Grok's first tool result claims the brief. Later prompts recall. Claude Code's PreToolUse records the session for a memory save. Stop asks once. Hermes and older OpenCode hosts hold that ask for the next prompt. Current OpenCode can continue at its pre-idle hook. SubagentStop does not ask. PreCompact checkpoints when the session worked and prints nothing.
  E[Event] --> SS[SessionStart]
  E --> CLAIM[Claim the brief]
  E --> LP[Later prompt]
  E --> PRE[PreToolUse]
  E --> POST[PostToolUse]
  E --> FAIL[PostToolUseFailure]
  E --> STOP[Stop]
  E --> COMP[PreCompact]
  SS --> SRC{source is compact?}
  SRC -->|no| INIT[Initialize session]
  SRC -->|yes| REST[Restored brief once]
  CLAIM --> BRIEF[Brief once]
  BRIEF --> RECALL[Prompt and name recall]
  LP --> RECALL
  PRE --> WARN[Command warning]
  PRE -->|Claude Code memory save| BIND[Record tool-use and session IDs]
  POST --> TOPIC[Topic note]
  FAIL --> ERR[Failed-command recall]
  STOP --> NUDGE[Save reminder once]
  COMP --> CHECK[Checkpoint if the session worked]
  COMP -->|Grok| ARM
```

## Reminders (agent nudges)

- **Session instruction**: The hook appends the web-editable session instruction, the one full copy (the default is 351 bytes), to the brief on the first prompt of a session. It tells the agent to use Cairn as its memory and to put extra context in `detail`. SessionEnd clears the brief-delivery state. On the first prompt after `claude -p --resume`, Cairn sends the instruction again to re-establish the memory directions for the resumed run. Brief cards already shown in that session are not repeated (the session ledger). The pointer sentence is 337 bytes. MCP initialize instructions include that sentence and any checkout brief. The marked block in CLAUDE.md, AGENTS.md, and SOUL.md wraps it in cairn:begin and cairn:end comments. Update refreshes that block. When the Cairn client is older than the server, the server adds one update line to the session's startup context. Coding hooks and the Hermes coding provider get it with the session instruction. MCP gets it in the brief returned at initialize, and the Hermes gateway gets it in the first chat prefetch. The line fits within the existing instruction or brief budget.
- **Stop reminder**: Runs once per eligible session after file edits or corrections, asking to save up to 3 reusable notes and, if work is unfinished, to end with a `Next:` line. A [dead end](../../glossary.md#dead-end) is one line, `Dead end: what - why`. Suppressed if notes were already saved. Hermes coding sessions get it with the next prompt's recall. OpenCode can continue from its pre-idle plugin hook, or deliver the reminder with the next prompt on older hosts. The hook skips the first prompt of a new session. The conversation continues across resume and compaction, so the next prompt can contain a correction. The scanner strips one leading list marker and keeps the first matching line. It recognizes strong English and Indonesian openings such as “No,” “I said,” “Stop doing,” “Jangan,” “Bukan begitu,” “Salah,” and “Sudah saya bilang.” Directives such as “never” also count. “Do not” needs a strong opening or a reference to earlier work in the same prompt. The scanner skips ordinary replies, fenced code, closed `<pasted>` blocks, boilerplate, pasted Cairn briefs and their overflow lines, and titles the brief already showed.

```mermaid
flowchart TD
  accTitle: What counts as a correction
  accDescr: A new session's first prompt is skipped. Resume and compaction continue the conversation. The scan skips pasted and fenced blocks, known titles and boilerplate, and removes one list marker. It keeps the first matching correction. A Do not line needs another correction sign or a reference to earlier work in that prompt.
  P[Prompt] --> FIRST{Initial task?}
  FIRST -->|yes| END[No correction]
  FIRST -->|no| SCAN[Scan eligible lines]
  SCAN --> MATCH{Strong opening or directive?}
  MATCH -->|Do not| SIGN{Correction sign in this prompt?}
  SIGN -->|yes| KEEP[Keep first correction]
  SIGN -->|no| NEXT[Next line]
  MATCH -->|other recognized opening| KEEP
  MATCH -->|no| NEXT
```

- **Recent titles** help the hook recognize pasted rules. The hook keeps up to 128 delivered titles in its session state so a later prompt that repeats one does not count it as a correction.
- **Nudge overrides**: Project instructions override global instructions, which override default prompts. Set Stop text to `off` to disable. Set `nudge: false` in config or `CAIRN_NO_NUDGE=1` to disable all nudges.

## Injection budget

- **Session brief**: Up to 5,896 bytes with `rules_space: true` (900 B L0 Identity, 900 B L1 Essential and up to 4,096 B for eligible unpinned rules after L1). L0 Identity is pins. L1 Essential starts with the handoff, then lists the current status, preferences and re-learned memories. Hooks show the one-line titles, with proven entries first in each group, then the most recently updated. Cairn keeps that order for entries updated within the same second. Requests without `rules_space` keep rules in L1 and use the 1,800-byte extended or 1,200-byte legacy ceiling. Combined overflow is `N more rules and preferences (memory_search kind=rule or kind=preference)`. Text is cut at a word boundary with `...`.
- **Long prompts**. The hook scans the full redacted prompt for the first and last three scorable sentences when the prompt exceeds 1,024 UTF-8 bytes. It clips the selected sentences to fit the existing request. Older servers can read the same request.
- **Session ledger**: Up to 8 L2 cards shared across file topics, command warnings, error recall, and prompts per session ID; session brief cards deduplicate without spending the L2 budget. A command warning does not block the failure card for the same memory. A memory already shown for a failure in that session stays hidden, so the failure card is once per error.
- Automatic L2 recall checks applies_when before ranking and reserving a card. Paths match exact repository-relative files or a directory prefix ending in /. Commands match literal leading tokens. Agents match integration IDs. Every supplied dimension must match the current event. Manual retrieval and the session brief remain available.
- **Name recall**: A prompt or a non-Cairn tool result that names another of your projects injects one card starting with `Cairn project` that ends with a hint to search it (`memory_search` with `projects: ["<project id>"]`, the id from the brief's `projects` list, JSON-escaped). The hint is reserved first and is whole or absent: the about text is cut first to keep the card within 300 bytes (it is left out when it cannot hold its truncation marker and a few words), then the name in the heading, and a hint that cannot fit is left out. A server before 0.1.20 sends no id, so its card has no hint, once per project, at most 3 per session, never in a chat. When several of your project names appear in one text, the longest name wins, so "E2E Claude Q10 Other" is not taken for "E2E Claude"; equal lengths keep the brief's order, and one card is shown for each prompt. This cap is outside the 8-card budget.
- **File topics**: Evaluates up to 16 file topics and injects at most 4 notes per session. Each note names at most 2 memories and is at most 300 bytes, including the closing line `(end of Cairn notes)`. A line break in the memory text becomes a space. That closing line inside the text is shown in square brackets. Each memory shows its id after its title, so an agent can fetch or vote on it. When 3 or more memories match, the note states the number shown and the total on one line and ends with the same closing line. Command warnings, failed-command recall and prompt recall use the same close. Topics exclude `status`. Command recall, topics and prompt recall skip personal applies-here memories of other projects. A `Read` in the checkout can add up to 32 declaration names from a Rust, Python, JavaScript, TypeScript, or Go file. The hook reads the canonical file it checked inside the checkout. It skips links outside the checkout, missing, unreadable, non-regular, binary, and unsupported files, and files over 64 KiB. It sends the names as symbol context, with no file text or captured read event.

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
| **Grok Build** | Bash `PreToolUse` runs before execution; delivered with batch. | `PostToolUse` accepts `additionalContext` for nonzero exits. A command warning does not hide that card. |
| **Antigravity CLI** | `run_command` `PreToolUse` returns `allow` with warning reason. | `PostToolUse` queues cards for next `PreInvocation.injectSteps`. |
| **OpenCode V2** | `execute.before` queues warning; delivered via next `context` hook. | `execute.after` queues error cards for next context hook. |
| **Hermes Agent** | Policy event has no advisory channel; evaluated in `post_tool_call`. | `transform_tool_result` attaches recall to terminal output. |

Command warnings and failed-command cards match complete leading arguments. The same executable and subcommand can be followed by more flags or arguments. Quoted arguments stay intact. The lookup reads through simple `sudo`, `env NAME=value` and `caffeinate -i` wrappers. A command warning does not block the failed-command card for the same memory. A memory already shown for a failure in that session stays hidden, so the failure card is once per error.

## Prompt recall by host

| Host | Prompt injection mechanism |
| --- | --- |
| **Claude Code & Codex** | `UserPromptSubmit` returns `hookSpecificOutput.additionalContext`. |
| **Grok Build** | `UserPromptSubmit` captures prompt; defers card injection to next `PostToolUse`. |
| **Antigravity CLI** | `PreInvocation` injects cards via `injectSteps` (deduplicates within execution). |
| **OpenCode V2** | Prompt hook queues matched cards for delivery in the next `session.hook("context")`. |
| **Hermes Agent** | Memory provider's `on_turn_start` evaluates prompt; `prefetch` appends cards. |

## Compaction by host

After compaction, a host that signals compaction receives the [restored brief](../../glossary.md#restored-brief) once. It brings back eligible pins, essentials and rules the session already saw. It starts with "Restored after compaction." When the session has observations, the handoff summary and up to five file paths follow. That card adds at most 600 bytes outside the brief budget.

| Host | After compaction |
| --- | --- |
| **Claude Code** | A `SessionStart` whose source is `compact` returns the restored brief in `additionalContext`. `PreCompact` checkpoints when the session worked and prints nothing. |
| **Codex** | A `SessionStart` whose source is `compact` returns the restored brief in `additionalContext`. `PreCompact` is not registered. |
| **Grok Build** | Grok sends no compact `SessionStart`. `PreCompact` arms the restored brief and prints nothing. The flag survives the compact process's `SessionEnd`. The next tool result in that session, in the same process or after a resume, delivers the restored brief once. The tool result after that one does not. |
| **OpenCode** | The compaction hook checkpoints with `Stop`, then sends `SessionStart` with source `compact` and puts the restored brief in the compaction context. |
| **Hermes** | Compression does not send a second `SessionStart`. The next `prefetch` returns the restored brief once, for the session that did the work. A gateway chat gets none. `on_pre_compress` checkpoints and adds nothing to the summary prompt. |
| **Antigravity** | The CLI can compact, but it exposes no compaction event or marker in existing hooks. See [Antigravity hook details](antigravity.md). |

```mermaid
flowchart TD
  accTitle: Which event returns the brief
  accDescr: Claude Code and Codex use the first UserPromptSubmit. Antigravity uses the first PreInvocation. OpenCode queues it for the context hook. Grok uses the first tool result. Hermes prefetch delivers it after the first prompt. After compaction, Claude Code and Codex return the restored brief on compact SessionStart. OpenCode puts it in the compaction context. Grok sends no compact SessionStart. PreCompact arms the restored brief, the flag survives that process's SessionEnd, and the next tool result carries it once. Hermes prefetch carries it once for the session that did the work. A gateway chat gets none. Antigravity has no compact event.
  H[Host] --> CL[Claude Code or Codex]
  H --> AG[Antigravity]
  H --> OC[OpenCode]
  H --> GR[Grok]
  H --> HE[Hermes]
  CL --> C1[First UserPromptSubmit]
  AG --> A1[First PreInvocation]
  OC --> O1[Prompt queues it]
  O1 --> O2[Next context hook injects it]
  GR --> G1[First PostToolUse]
  HE --> H1[First prompt requests it]
  H1 --> H2[Next prefetch injects it]
  H --> AFTER[After compaction]
  AFTER --> CL2[Claude or Codex compact SessionStart]
  AFTER --> OC2[OpenCode compaction context]
  AFTER --> GR2[Grok next tool result once]
  AFTER --> HE2[Hermes next prefetch once]
  AFTER --> AG2[Antigravity has no compact event]
```
