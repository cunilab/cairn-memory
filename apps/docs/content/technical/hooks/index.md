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
| `PreToolUse` | Denies direct shell `cairn save` in recorded or marked workers. Looks up command warnings. For Claude Code's `mcp__cairn__memory_save`, links the tool-use ID to the session locally, even in a `.cairnignore` folder. | Up to 2 rules, gotchas or procedures for matching commands |
| `PostToolUse` | Captures file edits and shell commands | File topic note (at most 2 memories in one note of at most 300 bytes; a count line when 3 or more match); name recall from a non-Cairn tool result; recognizes Cairn saves; runs prompt recall on structured user answers on supported hosts |
| `PostToolUseFailure` | Intercepts failed tool results (Claude Code) | Related gotchas and procedures from error output |
| `Stop` | Checkpoints session work | Evaluates Stop reminder to save reusable notes |
| `PreCompact` | Checkpoints active session before context compaction | None. The hook prints nothing. On Grok this event arms the restored brief. The flag survives the compact process's `SessionEnd`, and the next tool result in that session delivers it once. |
| `SessionEnd` | Concludes session and enqueues background distillation. A session that sent at least one prompt closes even when it did no work; that close carries no `nudge_asked` or `nudge_saved`, so reminder statistics count worked sessions only. A session with no prompt and no work sends no close. | None |

A host that never fires `SessionEnd`, or a session that is killed, closes at the server's idle sweep, 30 minutes after its last capture, with the same distillation. OpenCode 2.4.1 has no session-end hook, so Cairn registers none there and its sessions close at that sweep.

- **Automation**: Automated sessions capture and distill without prompting the Stop reminder or overwriting personal handoffs. A session is automated when `CAIRN_SESSION_ORIGIN=automation`, when its first prompt starts with `You are working inside Orca, a multi-agent IDE. You are a dispatched worker.`, or when a Grok event carries `subagentType`. That sentence is Orca's worker prompt: if Orca changes it, the session is treated like any other. A Grok child session carries `subagentType` on its own events, starting with `UserPromptSubmit`. Claude subagent fields do not mark the session, because those events use the parent session id. Cairn claims the first prompt by host and session ID, including in ignored folders. The empty claim survives checkout changes, token rotation and session end. An environment mark can still identify a worker on any hook event.
- **Worker record**. When the hook sees that a session is automated (the sources above, or the session's own stored state), it adds an empty file `worker/<key>.auto` under `hook-state`, and `worker/<key>.ignored` when the event came in a `.cairnignore` folder, which the server never saw. `<key>` is a hash of the host and the session ID: no server, credential, path or prompt text. Files are only added: nothing rewrites them, the sweep removes only a `worker/<key>.prompt` first-prompt marker after 30 days, and a session end, a token rotation or a restarted MCP process does not touch them, so a resumed session keeps them and a session automated in an ignored folder stays refused from every folder. Hooks in a normal folder read `.auto` when they decide a capture's origin, so a worker that moved out of an ignored folder is captured as automation. A Claude Code worker also touches `worker-live/<server hash>/<key>` on each event. `SessionEnd` removes it, and the sweep removes it a day after its last touch. Only the unlinked-save check reads it. The session's own state file is the hook's record: no save reads it, and the sweep removes it after seven days.
- **Claude Code call link**. The managed `PreToolUse` hook writes `claude-call/<key>` for `mcp__cairn__memory_save`, where `<key>` is a hash of the tool-use ID, even in a `.cairnignore` folder. It holds only the session ID and is created once. If another session records the ID or the link cannot be read, the hook adds `<key>.ambiguous`, and the call links to nothing. If the save hook knows the session is automated and cannot write its worker record, it still tries to touch liveness and mark the call ambiguous. If the hook cannot write the worker record or call link, it denies that tool call and points to `cairn doctor`. On the first known worker prompt, it also reports a worker record write error. The sweep removes links after seven days. The link has no credential and no evidence in it. The MCP client reads the selected configuration and then the session's worker record when it delivers the save, so a token rotation, a restarted MCP process, a session end or a slow delivery cannot change the outcome. Run `cairn doctor` to restore a managed save hook or repair an older matcher, then restart Claude Code.
- **Refusals and the requested hold**. Every save path drops a `session_id` and a `hold` the model wrote. For a session the host names (Codex's `threadId`, OpenCode's session ID, the Hermes provider, or the session a Claude Code call link names), the client reads its worker record. `.ignored` refuses the save before any request (`This automated session worked in a folder Cairn ignores (.cairnignore), so it can never save from any folder. Save the memory from a normal session.`), because the server never saw the session and cannot hold it. `.auto`, or `CAIRN_SESSION_ORIGIN=automation` in the process, sends `hold: true` on the save (each item of a batch). With neither, no flag is sent, and the server holds the save only if its session row says automation. A Claude Code save whose tool-use ID has no usable link (no hook ran, or the ID is ambiguous) is refused with a retryable tool error (`Cairn could not link this save to its session. Retry the save. If it fails again, run cairn doctor to check the worker-state directory and the Claude Code save hook.`) while a Claude Code worker of this server is running, and otherwise only the environment decides. `cairn save`, Grok and Antigravity name no session, so only the environment decides; `cairn save` also drops a `session_id` written in the record. The client sends the flag only after `/health` reports 0.1.20 or later. A reply with no version, or one that cannot be parsed, is treated like an older server: no flag, and the save goes through. A failed request is a retryable local error and sends nothing. A 0.1.19 server has no held worker saves, so a worker's save there is active. Only "not found" means no: a worker file, liveness folder or call link that cannot be read is a retryable tool error (`Cairn could not read its local save records (<file>) and stopped the save. Check the reported problem in the hook-state folder next to your Cairn config file, then retry the save.`), nothing is sent, and no file is rewritten. A session's own state file that cannot be read or parsed is moved to `<name>.json.<time>.damaged`, never over an earlier copy, and the session starts empty and the hook keeps working; the sweep removes the copy after seven days. That state is not save evidence. Cairn estimates Claude Code liveness from the local wall clock using a 24-hour age cutoff. A late hook or a missing session end can leave a worker looking active until the marker ages out. Under a shared lock, `SessionEnd` keeps a marker whose modification time is newer than the end hook's entry time, so it preserves evidence already refreshed by a resumed session. Liveness is per device and server, not per account: an automated session of another account on the same device and server can make an unlinked Claude Code save refuse. [Claude Code hook payload](https://code.claude.com/docs/en/hooks#pretooluse).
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

A 0.1.21 hook and server can deliver one short update after a session's brief when another session saves or replaces a visible rule. The next hook that can add context shows the newest matching entries within 300 UTF-8 bytes and points to `memory_search kind=rule` for any overflow. A rule already seen in the session is skipped. The server answers without its per-person lock when no rule that this session could be shown is newer than the session's cursor: another person's personal rule, a candidate, a rule the session saved and a rule already shown do not count. The cursor sits 10 seconds behind the newest rule shown, so a rule whose save committed late still arrives, and the session ledger drops any repeat. A rule that takes more than 10 seconds to commit can miss the update; it is still in search and in the next brief. Rules that did not fit in one update arrive in the next, once each. Rule updates use the same eight-entry session budget as other contextual recall. A 0.1.19 or 0.1.20 hook still gets named rules from command recall and keeps its existing brief and prompt behavior.

Starting in 0.1.22, prompts and question answers that make both requests run prompt recall and the rule poll together. If one ledger slot remains, the first request the server processes can take it. When both return a card, the hook prints prompt recall first.

In the rare case where a rule reply is lost after the server commits it, the session can miss the card. Later sessions can still receive the rule in their brief.

- **Session brief**: Up to 5,896 bytes with `rules_space: true` (900 B Always, 900 B Now and up to 4,096 B for eligible unpinned rules after Now). Always is pins. Now shows the latest eligible active status with its ID and summary before the handoff, then lists preferences and re-learned memories. Hooks show the one-line titles, with proven entries first in each group, then the most recently updated. Cairn keeps that order for entries updated within the same second. Requests without `rules_space` keep rules in Now and use the 1,800-byte extended or 1,200-byte legacy ceiling. Combined overflow is `N more rules and preferences (memory_search kind=rule or kind=preference)`. Text is cut at a word boundary with `...`.
- **Long prompts**. The hook scans the full redacted prompt for the first and last three scorable sentences when the prompt exceeds 1,024 UTF-8 bytes. It clips the selected sentences to fit the existing request. Older servers can read the same request.
- **Session ledger**: Up to 8 Here cards shared across file topics, command warnings, error recall, and prompts per session ID; session brief cards deduplicate without spending the Here budget. A brief the MCP server delivered is recorded as `brief_mcp`, chosen from the client kind of the request, so a later hook brief for the same session leaves those cards out. A command warning does not block the failure card for the same memory. A memory already shown for a failure in that session stays hidden, so the failure card is once per error.
- Automatic Here recall checks applies_when before ranking and reserving a card. Paths match exact repository-relative files or a directory prefix ending in /. Commands match literal leading tokens. Agents match integration IDs. Every supplied dimension must match the current event. Manual retrieval and the session brief remain available.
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

A hook has one time limit for all of its requests and Git commands. Cairn keeps a third of the limit, at most 1 second, for what its clock cannot see: the host starting the process (a cold first launch of a new binary costs about 0.3 to 0.55 s on macOS, before the budget starts) and finishing it. It also reserves part of the remaining time to write the outbox. Prompt recall and repo-state reporting start only with 0.3 seconds of network time left, and the new-rule update only with its full second. A replay after a delivered capture or at the end of a hook needs the same 0.3 seconds; the replay that runs first, because a queued close of the session is pending, does not check it. A prompt hook marks the session brief delivered only after it prints the output, so a hook the host kills first leaves the brief for the next prompt. A hook that finds another hook of the same session delivering the brief does not wait for it. It skips the brief and, on a prompt, the recall too, because recall must follow the brief's reservation on the server. If that hook fails, the next event asks again; after a busy brief lock, a brief that was lost is recovered only by the session's next brief-eligible event, so a session with none left (for example a Grok session whose last tool result overlapped) gets no brief. A hook that cannot save the mark that it asked for a brief sends no request at all, and the next event asks again. The server may already have recorded that brief's cards as shown, so the next ask after an undelivered one is a compact brief, which repeats cards already shown, except the cards the MCP server delivered at `initialize` for the same session ID (the hook marks that request `retry`, which an older server ignores); its text starts with "Restored after compaction." A capture or session close it cannot send in time waits for a later hook. A close waits behind earlier captures for that session, and a resumed session sends the queued close before sending new captures. The server-down cooldown still skips network calls. Checkpoints retry after the next meaningful turn when the server cannot accept them.

Only the separate closes file, `<capture file>.closes.json`, uses version 4. The capture file stays version 3. Cairn 0.1.19 and 0.1.20 never open the closes file, and a 0.1.21 hook replays both.

### Time limits by host

The numbers are seconds. Each entry lists the limit Cairn setup or the adapter gives the host, followed by Cairn's whole-run budget for network and Git. A dash means Cairn does not register that event on that host.

| Host | Session start | Prompt or invocation | Before tool | After tool | After tool failure | Stop | Before compaction | Session end |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Claude Code | 10 / 8.85 | 5 / 3.85 | 3 / 1.85 | 10 / 8.85 | 3 / 1.85 | 10 / 8.85 | 10 / 8.85 | 3 / 1.85 |
| Codex | 10 / 8.85 | 5 / 3.85 | 3 / 1.85 | 10 / 8.85 | — | 10 / 8.85 | — | 3 / 1.85 |
| Grok Build | 10 / 8.85 | 5 / 3.85 | 3 / 1.85 | 10 / 8.85 | — | 10 / 8.85 | 10 / 8.85 | 3 / 1.85 |
| OpenCode | 4 / 2.85 | 4 / 2.85 | 2.5 / 1.5 | 4 / 2.85 | — | 4 / 2.85 | — | — |
| Hermes | 6 / 4.85 | 6 / 4.85 | 2.5 / 1.5 | 7 / 5.85 | — | 6 / 4.85 | 6 / 4.85 | 6 / 4.85 |
| Antigravity CLI | 10 / 8.85 | 5 / 3.85 | 3 / 1.85 | 10 / 8.85 | — | 10 / 8.85 | — | — |

Hermes uses up to 2 seconds for instruction lookup and 65 seconds for its native memory tool subprocess. The lookup budget can be shorter when its caller has already spent part of the time. OpenCode runs the Stop and session-start subprocesses separately during compaction. Subagent Stop events, where forwarded, use the Stop budget.

The rule poll can spend up to 1 second on an event that delivers context after the first brief. Tool events share one poll a minute per session. Prompts and question answers poll whenever the full second remains and the server advertised support. When both the poll and prompt recall run, they share the same network cutoff. The hook uses the card from either request if the other fails or times out.

Before the whole-run limit, the individual request deadlines could add up as follows. Local work could add up to 2 seconds for each Git command and 1 second for each lock acquisition, plus input parsing and disk writes. Repository hooks check the checkout root, and work context can add two Git calls. A brief can add status and recent history. Repo-state reporting can check up to 200 paths individually, plus the file list, branch, merged branches, commit and symbols. A timed-out Git command stopped further Git calls for that event.

| Event | Previous sequential request deadlines |
| --- | --- |
| Session start | No request for ordinary startup. Up to 4 seconds for compact brief and repo-state reporting. Grok defers this work to the next tool result. |
| Prompt or invocation | Up to 9 seconds for capture, replay, brief, prompt recall and repo-state reporting. Grok fetched its brief on a tool result, so its prompt path used up to 5 seconds. Hermes chat can spend 1 second checking chat support and skips repository reporting. |
| Before tool and tool failure | Up to 1 second for command recall. Hermes before-tool policy runs locally. |
| After tool | Up to 4 seconds per edited file for capture and replay, up to 32 seconds for 16 topic lookups, 1 second for failed-command recall and another second for the Hermes terminal warning. Grok's first tool result can also fetch a brief and report repo state, up to 4 seconds. A failed compaction brief can prompt another brief attempt. Hermes chat checks chat support first. |
| Stop | Up to 10 seconds for assistant capture, the changed-file list, two replays and checkpointing. Hermes chat checks chat support first and has no changed-file list. |
| Before compaction | Up to 6 seconds for the changed-file list, replay and checkpointing. |
| Session end | Up to 6 seconds for the changed-file list, replay and close. The common case with no queued captures could still spend 4 seconds on two requests. |
| Hermes instruction and native memory tools | Up to 1 second for the instruction. An automated native save could run a server-version check and then the save, up to 60 seconds each. Gateway chat tools use a 1-second chat support check before a 2-second tool request. |

A local disk [outbox](../../glossary.md#outbox) queues transient failures of captures and session closes. A failure is no answer, a 429 or a 5xx. It is two files side by side, bound strictly to the server URL and the device token hash:

- **Capture file**: `outbox.json` in the config dir (or `CAIRN_OUTBOX`), or `outbox.<device>.json` beside it when the main file is a readable queue bound to another device. A main file that cannot be read, or is no queue, has an unknown owner: this device neither claims it nor leaves it for good (see **Unreadable files**). The capture file always stays version 3, the format a 0.1.20 client reads; 0.1.21 only adds an optional `queued_at` (nanoseconds) to each entry. Its spill files carry that file's name only while it is bound (see **Busy file**).
- **Closes file**: `<capture file>.closes.json`, version 4, holds the session closes. A 0.1.20 client never opens it. The first close of a device creates an empty capture file if there is none, so the device keeps this pair. It does so while holding the capture lock, so two first closes never share a staging name; a close that cannot take the lock in time waits in a spill file under the device's holding name. A replay lists the close spills once, under both locks. If that list is not empty it binds the capture file first (leaving the spills untouched and sending nothing if it cannot), then folds exactly that list; a replay with no close spill binds nothing. A close spill that appears after the list was taken waits for the next replay.
- **One queue**: Replay merges both files by `queued_at`. An entry without one, written by 0.1.20, counts as oldest. So a close follows its session's earlier captures, and a capture that resumes after a close follows that close. An online session end queues its close instead of sending it while any event of that session is queued, or while a file or spill file cannot be read. The check holds the capture lock, then the closes lock, without waiting, and releases both before any request. Any lock that cannot be taken counts as pending, whether it is busy or cannot be opened, so a fold in flight cannot hide a queued event; the same check holds a live capture back. The one exception is a folder where nothing is queued at all (no file, no spill file), so live delivery goes on there. A capture or close that finds a lock busy or unusable is kept in a spill file. Queued work is sent by a later hook that replays, and it can wait until such a hook runs: a hook replays after a delivered capture or when a close is pending, and a lock held past the end of the last hook delays it.
- **Replay**: After a delivered capture, and whenever a close is pending, a hook replays one batch: up to 20 eligible entries from the front of the merged queue. The requests share a 2 second deadline, cut to the host's network budget, and the time left is read again after each health read, which can itself wait for a lock. A retryable failure (no answer, 429, 5xx), a 401 or a 403 stops the batch. A 401 or 403 stays a denial even when its reply body cannot be read, and it charges no attempt: the denied event stays queued. Any other rejection (a 400, a 404, a 422) is permanent: the server will not accept that event, so it is removed as done and not sent again. The replay's own file waits, the health read before each request, clearing the error mark after a delivery and the final write, each take up to 1 second, cut to the hook's remaining time. The snapshot never waits: a busy lock stops the replay. Before it sends anything, the replay reads the capture spill files once more; a new or unreadable one means a capture was queued while it was starting, so it sends nothing this time and a later hook replays. A chat capture that the caller cannot send holds back the later events of its session, so a close never goes ahead of its capture, and does not hold back other sessions; a batch can therefore reach past the first 20 entries for another session. A `.replay.lock` is held for the whole replay. The file locks are held only to take the snapshot and to write the result, never while a request is in flight: the capture lock first, then the closes lock without waiting. If either is busy, nothing is sent; when a busy lock stopped the replay and the hook then queued its own capture, the hook tries the replay once more if its budget still allows a call. At the end both files are read again, only the delivered events are removed and the failed one gets an attempt, so an event another client queued meanwhile stays.
- **Capacity**: 256 captures; the oldest capture is dropped when full. Closes do not count against the cap and are never dropped for capacity: they are tiny and there is one per session. Each failed replay adds one to the event's attempt counter, and an event is dropped after 10 attempts. Attempt and depth reporting are best effort: a failure with no time left to record it, or a final write that fails, leaves the counter unchanged, and a busy health lock reports a depth of 0. A close dropped after its attempt limit no longer holds back its session's later captures. There is no backoff. A retry of an event that is already queued, in either file or a spill file, keeps its place and attempts and drops nothing.
- **Busy file**: A capture or close that cannot be sent waits for its file lock for up to 1 second, cut to the hook's remaining time but never below 300 ms, even when the hook budget is spent. If the lock is still busy, the event is not dropped: it is written without the lock to a spill file, linked into place whole and never over an existing file. While the capture file exists and is bound to this device, the spill is named after its target, `outbox.json.spill.<time>-<pid>-<n>.json` for a capture and `outbox.json.closes.json.spill.<time>-<pid>-<n>.json` for a close. While the capture file is absent or cannot be verified, it is named with the device's holding name, `outbox.<device>.json.spill.…` and `outbox.<device>.json.closes.json.spill.…`, which no other device owns and which every file pair of this device scans, so a later change of token cannot strand it. The next locked step folds the spill files into their file by `queued_at` (ordered by that stamp across both names, so of two copies of one event the earlier one is kept), skips an event the file already holds, writes the file, and only then removes the spill files. A spill never deletes a file.
- **Unreadable files**: A spill file or queue file of this device that cannot be read, or an outbox directory that cannot be listed, is unknown work. A main file that cannot be read has an unknown owner: it might be another device's, so this device writes nothing to it, to its spill files or to its closes file. New work waits in holding spills named with this device's digest (`outbox.<device>.json.spill.…` for a capture, `outbox.<device>.json.closes.json.spill.…` for a close), and delivery fails closed. Whichever pair the device selects once main can be read, its own or the device file, scans and folds those holding spills, and they count in the pending checks, the depth and `cairn doctor`. Replay then sends nothing, an online session end queues its close, a new event goes to a fresh spill file, and the hook prints a warning that names only the file's basename, the error category and the line and column, never request data. Because a blocked outbox counts as pending work, every live capture of the device is queued in a fresh spill file instead of being sent, until the file is fixed or removed. One unreadable spill file does not hide the readable ones from the depth. `cairn doctor` checks this locally (`outbox`) and creates or deletes nothing: it names an unreadable file, reports a lock another process holds right now as busy (nothing to fix: it clears when that process exits), reports a lock file it cannot open for writing, the way a hook opens it, as not writable (fix its permissions), and warns while a folded spill file could not be removed. That last case is a small private marker beside the queue file, `<file>.stuck`, holding only the basename and the error category; the next successful cleanup deletes it. A marker needs a writable folder. Spill files are matched on the raw bytes of their name, so a `CAIRN_OUTBOX` name that is not UTF-8 finds its own spills. A spill file of another server or device, checked by its origin and device, is left alone. If a folded spill file cannot be removed, the replay sends nothing and tries again at the next hook. A lock that cannot be opened (a permission error, not a busy lock) also sends a new event to a spill file instead of failing it, and the hook warns.
- **Depth**: The `outbox_depth` a capture reports counts the distinct event IDs in both files and their spill files, holding spills included, so a blocked file cannot hide behind an empty queue and a copy in two files counts once.
- **Messages**: A hook's stderr lines and the `last_error` stored with a queued event carry only the HTTP status, a fixed category (unauthorized, forbidden, rate limited, rejected, server error) and a local hint, never the server's reply text, which can quote the request.
- **Older clients**: A 0.1.20 client reads and writes the capture file and ignores the closes file and every spill file. With two binaries on one device, such as during an upgrade, neither loses an event it queued, but the order across the two is best effort. The denial rule above is 0.1.21 only: a 0.1.20 replay discards every non-retryable rejection, 403 included, so a 0.1.21 event it sends and the server denies is removed, not kept. Other order effects: a 0.1.20 rewrite of the capture file drops `queued_at`, and a 0.1.20 replay can send a 0.1.21 capture while that session's close is still pending in the closes file.
- **Known limit, 0.1.20 retention**: A 0.1.20 client keeps its own rules, which 0.1.21 cannot change: a 256 cap, a drop after 10 attempts, a 1 second lock wait with no fallback, and a session end sent once and never queued.
- **Known limit, clock**: A clock step backwards, or two events queued in the same clock tick by different processes, can reorder those events.
- **Known limit, parallel hooks**: Hooks that run at the same time can deliver live, without the outbox, out of order, as in 0.1.20.
- **Known limit, repeat close**: A close that was delivered but cannot be removed from the closes file can be sent again.
- **Known limit, shared folder**: Two device identities that use one folder at the same moment, both finding no main file, can strand a close: the second accepts the first's file without checking its owner.
- **Known limit, alternative file**: A 0.1.20 queue written to the alternative file while the main file was briefly unreadable is not imported when the main file reads again; it stays there, and no warning names it.
- **Known limit, diagnostics**: `cairn doctor` and the hook's warnings word every busy lock as holding live captures back. A lock held only by a replay (`.replay.lock`) stops other replays, not live captures, and an unreadable closes file beside a healthy capture file holds back less than the wording says: a deferred event goes to its own target or a spill file according to that target.
- **Known limit, switched outbox**: A resumed capture can overtake a queued close of its session after `CAIRN_OUTBOX` is switched to another file.


### Ordered hook protocol

The server supports device-authenticated ordered capture and close. Before enabling it, quiesce the old senders and retire their verified legacy queues. An authenticated legacy capture or close receives HTTP 401 with `ordered_writer_required` if the caller's device is enrolled or the session already has an ordered writer. This status preserves queued work in released clients. On ordered routes, once device and installation authentication succeed, an absent stream, stale writer epoch or competing device claim receives HTTP 409 with `ordered_session_conflict` and no owning device or session details, so callers can keep draining unrelated sessions. Invalid or revoked credentials and invalid installation proofs continue returning HTTP 401 with `unauthorized`. Independent legacy writers continue using `observe` and `session/end`.

The following paths are POST requests under `/cairn-memory/`.

| Path | Request and effect |
| --- | --- |
| `hook-writer/discover` | Returns the authenticated device, installation epoch and protocol limits. An optional `session_id` and `context` check the authorized session claim. |
| `hook-writer/enroll` | Binds a private `installation_proof` to the authenticated device. Store the proof outside the transferable spool. |
| `hook-writer/claim` | Takes `session_id`, `context` and `installation_proof`. Returns the writer epoch and prefix for that session. |
| `hook-writer/recover-installation` | A signed-in account owner replaces the proof for their `device_id` after quiescing it. The server fences its previous installation and writer epochs. |
| `hook-writer/rebind` | A signed-in account owner supplies the source and destination device IDs, destination installation epoch and each session's expected writer epoch and committed prefix after a verified handoff. The operation changes all supplied writers in one transaction. |
| `hook-events` | Takes `session_id`, `writer_epoch`, `installation_proof` and at most 20 `entries` in 2 MiB. Each entry carries a positive consecutive `sequence`, unique `transport_id` and frozen `entry` with `version`, `kind` and `body`. |
| `hook-events/ack` | Takes the session and writer binding, present project or chat scope, and the acknowledged sequence `through`. Send after the local outcome is durable. |
| `hook-events/reconcile-legacy` | Checks a legacy `capture` body under the current session and writer binding. Returns `duplicate` only while matching retained evidence exists. An `unknown` result leaves the attempt unresolved. |

Version 1 uses the existing observation body for `capture`, with an optional `callback_chain` for a staged brief. A `close` names the session, `close_id`, project or chat scope, and the run generation. A scoped no-session observation can support a close with no effect. The response reports `committed_through`, `outcomes` and any first `blocked` sequence. Earlier entries can commit before a blocked entry, and its suffix waits. Retries retain the exact frozen entry. A blocked reply gives no prefix when it has no entry with verified scope. A compacted receipt still identifies the sequence, result and generation where applicable. If the session moved projects, an exact retry checks membership in the current and recorded project scopes. A repeated close preserves a later run, and a late explicit close of a known swept run can fill missing nudge fields without disturbing the sweep time or job.

`POST /cairn-memory/hook-events/bind-close` verifies the active writer and an exact fresh capture receipt in the same session, callback chain and scope before returning the run for a pending close. The lookup leaves the prefix and session unchanged. A same-person writer handoff carries scoped no-session evidence with the stream, so the destination can submit the original close body and retry ID.

Device clients opt in to a scoped run observation on a session brief, prompt recall or command recall by supplying `ordered` with `installation_proof` and `callback_chain`. For an ordered brief before the first capture, the server stages the earliest brief time, redacted recent files and work context for that device, callback chain and scope. The first matching ordered capture consumes the stage and initializes the rule cursor with the usual ten-second overlap. A new client's brief-only session appears in session lists after its first capture. Unconsumed stages expire through the raw observation retention job. A legacy brief records its session row when served.

## Setup

See [Agent setup guide](../../users/agents/index.md#setup) for configuration and token registration.

A direct shell `cairn save` is denied before capture when the hook knows the session is automated. Use `memory_save` so the host can identify the session. If the worker has an ignored-folder record, use a normal session to save. Ordinary sessions can still invoke the CLI.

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
