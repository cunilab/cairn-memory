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
| `SessionEnd` | Concludes session and enqueues background distillation. A session that sent at least one prompt closes even when it did no work; that close carries no `nudge_asked` or `nudge_saved`, so reminder statistics count worked sessions only. A session with no prompt and no work sends no close, and neither does a resumed session that captured and did nothing since its last end. While another hook writes the session state, the end waits for it for up to 1 second, within its time limit, so that the list of changed files can be sent. If the state stays busy, the end is saved without that list and the state is kept, so a resumed session can still send it. | None |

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

- **Session instruction**: The hook appends the web-editable session instruction, the one full copy (the default is 351 bytes), to the brief on the first prompt of a session. It tells the agent to use Cairn as its memory and to put extra context in `detail`. A SessionEnd that read the session state clears the brief-delivery state. On the first prompt after `claude -p --resume`, Cairn sends the instruction again to re-establish the memory directions for the resumed run. Brief cards already shown in that session are not repeated (the session ledger). The pointer sentence is 337 bytes. MCP initialize instructions include that sentence and any checkout brief. The marked block in CLAUDE.md, AGENTS.md, and SOUL.md wraps it in cairn:begin and cairn:end comments. Update refreshes that block. When the Cairn client is older than the server, the server adds one update line to the session's startup context. Coding hooks and the Hermes coding provider get it with the session instruction. MCP gets it in the brief returned at initialize, and the Hermes gateway gets it in the first chat prefetch. The line fits within the existing instruction or brief budget.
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

A 0.1.21 hook and server can deliver one short update after a session's brief when another session saves or replaces a visible rule, or a rule's title or summary is rewritten. The next hook that can add context shows the newest matching entries within 300 UTF-8 bytes and points to `memory_search kind=rule` for any overflow. A rule already seen in the session is skipped unless its title or summary changed since. The server answers without its per-person lock when no rule that this session could be shown is newer than the session's cursor or waits from a cancelled card: another person's personal rule, a candidate, a rule the session saved and a rule already shown do not count. The cursor sits 10 seconds behind the newest rule shown, so a rule whose save committed late still arrives, and the session ledger drops any repeat. It never passes a rule that the update left out. A rule that takes more than 10 seconds to commit can miss the update; it is still in search and in the next brief. Rules that did not fit in one update arrive in the next, once each. Rule updates use the same eight-entry session budget as other contextual recall. A 0.1.19 or 0.1.20 hook still gets named rules from command recall and keeps its existing brief and prompt behavior.

Starting in 0.1.22, prompts and question answers that make both requests run prompt recall and the rule poll together. If one ledger slot remains, the first request the server processes can take it. When both return a card, the hook prints prompt recall first.

A 0.1.22 rule card counts as shown only once the hook has printed it. This needs a server that offers it (`rule_cards` in the brief reply or in `hook-writer/discover`) and a device that sends in order (see [Outbox](#outbox)). The hook polls `session/rule-cards`, which reserves the cards under receipt IDs, writes and flushes its reply, stores one record of the printed block and confirms it with `session/rule-cards/ack`. A block the host or event leaves out of the reply is not recorded. Until a card is confirmed the server offers it again, so a poll reply lost on the way, a hook stopped before it printed or a closed output brings the card back, and the server counts it once. A card can appear twice after a crash between printing and storing the record, and on a second device that polls before the first one's confirmation arrives. It is still counted once. A host that reads the output and discards it cannot be seen. See [Rule updates](../http-api.md#rule-updates).

The record holds the receipt IDs, the session with its chat and thread, and the server, account and device, and no rule text. A hook with time left confirms its own session's records. The background drainer confirms all of them, also after the session ended or the computer restarted, and after a replaced device token, when it takes the session over first. A record is removed only when the server answers `confirmed` or `cancelled`. It stays through a missing network or config, a refused token and a server without the routes, with growing pauses of up to 64 seconds between tries. A waiting record never delays a capture and is not counted in the backlog. `cairn doctor` counts shown cards that wait only when you can act on the reason, such as a refused token or a server to update.

One hook of a session polls at a time, from the request until the record is stored; the others skip their poll, while their captures and recall go on. A session that has used `session/rule-cards` never asks `session/new-rules` again: if the route disappears it stops polling until the server offers it again. Against an older server, or before the device sends in order, the hook uses `session/new-rules`, which counts a card when the server answers. A reply lost after that leaves the session without the card, though later sessions still receive the rule in their brief.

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
18. Cairn device and web tokens (`cairn-device-` or `cairn-web-` with at least 32 hex characters, and the older `cdt_...`)
19. Legacy Hermes owner IDs

## Outbox

A hook has one time limit for all of its requests and Git commands. Cairn keeps 1.05 seconds of the limit for what its clock cannot see: the host starting the process (a cold first launch of a new binary costs about 0.3 to 0.55 s on macOS, before the budget starts) and finishing it. It also reserves part of the remaining time to write the outbox. Prompt recall and repo-state reporting start only with 0.3 seconds of network time left, and the new-rule update only with its full second. Optional draining begins with at least 0.3 seconds left and uses at most one request capped at 2 seconds. Ticket publication has a separate 50 ms allowance. A prompt hook marks the session brief delivered only after it prints the output, so a hook the host kills first leaves the brief for the next prompt. A hook that finds another hook of the same session delivering the brief does not wait for it. It skips the brief and, on a prompt, the recall too, because recall must follow the brief's reservation on the server. If that hook fails, the next event asks again; after a busy brief lock, a brief that was lost is recovered only by the session's next brief-eligible event, so a session with none left (for example a Grok session whose last tool result overlapped) gets no brief. A hook that cannot save the mark that it asked for a brief sends no request at all, and the next event asks again. The server may already have recorded that brief's cards as shown, so the next ask after an undelivered one is a compact brief, which repeats cards already shown, except the cards the MCP server delivered at `initialize` for the same session ID (the hook marks that request `retry`, which an older server ignores); its text starts with "Restored after compaction." A durably admitted capture or close can wait for a later drainer pass. A close waits behind earlier captures for that session, and a resumed session sends the queued close before sending new captures. The server-down cooldown still skips network calls. Checkpoints retry after the next meaningful turn when the server cannot accept them.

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

The rule poll can spend up to 1 second on an event that delivers context after the first brief. Tool events share one poll a minute per session. Prompts and question answers poll whenever the full second remains and the server advertised support. A poll that does not fit is put off to a later event. When both the poll and prompt recall run, they share the same network cutoff. The hook uses the card from either request if the other fails or times out. A card's record is written right after the reply, and its confirmation is sent after the capture delivery, only with 0.3 seconds of network time left.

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

The private local [outbox](../../glossary.md#outbox) records complete redacted captures and closes before delivery. It uses Cairn's per-user state directory. Changing the checkout, config filename or `CAIRN_OUTBOX` leaves the active journals in place. The client attributes work to the configured origin and authenticated device, and keeps unverified work private until it can prove its owner.

- **Admission and replay**. A synced journal frame fixes the event's place in its session. The drainer reads the ready prefix, verifies captured run evidence before numbering a close, and records outcomes locally before releasing payloads. A close with nothing left to end is settled on the device without a number: its chain captured nothing since the last end, or the server shows that the run already ended. A session's new captures wait behind the ones an older release queued for it. Another session can keep sending while a session waits for scope, ownership or missing bytes.
- **Backlog**. Capture continues past 256 events. The hook and `cairn doctor` report the retained count or warn when an incomplete scan may have missed work. The drainer retires fully settled journals during its passes. The session checkpoint carries the order and run evidence forward.
- **Recovery**. A hook starts a background drainer as soon as it has saved its work, before its other requests, and at most once in 15 seconds; the start after `cairn update` is not held back. A clock that was set back holds neither the next start nor a retry. Each device token has its own, so two config files with two tokens do not wait for each other: a drainer neither holds nor waits for work saved with a token another config file holds. The drainer stays for those 15 seconds even when nothing waits and sends what later hooks save in them. While anything waits, a rule card record included, it retries every 30 seconds, and it sends newly saved work without waiting for the retry. A rule card record does not count as waiting once it was refused (HTTP 401, 403, 404 or 405), was printed under another account's token or belongs to a replaced token whose work cannot move here: the record stays, and the drainers later hooks start try it again. After a rollback to a server older than 0.1.22, nothing can be sent in order, so the drainer leaves once no capture waits, card records included; the next hook's drainer asks again. A pass visits up to 32 sessions that have something to do, in rotation. Run `cairn outbox drain` to run a pass at once. `cairn doctor` reports held sessions by a local reference, the reason and retained backlog. If the original queue or exact outcome is missing, keep the available files for recovery.
- **Replaced device token**. Use **Rotate token** to replace a token: the device stays the same and everything continues. When another device's token replaces it in the same config file, for the same account on the same computer, the work that waited and the conversations started under the old token move to the new one by themselves, also when the old device is revoked. Nothing moves while a config file Cairn has used still holds a token of the old device, so two files with two tokens keep their own conversations. The server moves a session only for a caller that shows the installation proof it accepted for the old device, so the old token alone moves nothing. A device replaced before it registered a proof, for example while the switch-over still waited, writes no session on the server: another active device of the same account takes its place without one.
- **Upgrade**. Upgrade the server first. The drainer checks every known launcher path, waits for legacy replay locks and verifies the original files before retirement. Set `CAIRN_OUTBOX` during a drain to register a previously used location. Both legacy file pairs and their spills can be discovered. A running `cairn mcp` server does not count as an old writer, and neither does a current Cairn process: each holds a lock that names the executable it runs, and a drain removes what killed processes left. A check that cannot run, such as a process list, launcher record or legacy folder that cannot be read, also keeps cutover waiting: delivery goes on over the old wire and `cairn doctor` names the check. A session journal that cannot be read holds only that session. A background drainer runs in its spool folder, so it holds no project folder, and it exits once an update replaces or removes its executable, another server is configured or its config file is removed. `cairn update` starts the new one at once, and otherwise a hook does, after the 15 seconds; it does not wait for an old one still at work. Confirmed older servers use legacy wire delivery for non-chat work until ordered activation. Chat capture and close wait in the spool for authorized ordered delivery.
- **Failed sends to an older server**. A server before 0.1.22 cannot say whether an earlier try arrived. Cairn sends a capture or close to it again when it cannot have arrived: the host name did not resolve, no connection was made, the certificate was rejected, or the server refused the credential (HTTP 401). After any other failure, such as a timeout, a server error, HTTP 403 or 429, or a hook killed while it waited, the send may have arrived. Such a capture is sent again, with the same event ID and content, for one day after its first send, with the usual retry pauses: the server answers a repeat of a capture it holds as a duplicate and stores nothing. A capture an older release queued counts as first sent when it was queued, which is at most a few seconds after its first send; one Cairn 0.1.19 or 0.1.20 queued records no time, so it is not sent. The session's later captures wait behind it. A session end is never sent a second time, because it could close the work of a later run. After such an end, or once the day is over, the session stays held. A hook sends to such a server only when it can wait for the whole two-second request, and otherwise leaves the send to the drainer. The answer is recorded even when another hook is at work on the same session at that moment. An upgraded server can settle a held capture, as described under Known limits.

#### Known limits

- A previously loaded agent can keep launching a cached path to a different executable after its config was refreshed. Automatic activation waits while a recorded path still resolves to an older or unverifiable executable. Doctor names the launcher or path to resolve.
- Older clients retain their release-specific replay limits and may have already misordered or dropped work. Legacy queues may lack evidence of who sent an entry, which attempt succeeded or how events in independent files interleave. Cairn retains those cases for recovery.
- A capture first sent, or queued by an older release, a day or more ago with no known result may already have arrived, and so may one Cairn 0.1.19 or 0.1.20 queued. It is not sent to an older server again. Once the server is upgraded, Cairn hands such work over through `hook-events/apply-legacy`: a copy the server still holds settles it, and a capture first sent less than a day ago with no copy is stored, because a copy that had arrived would still be there. An older one is stored only where no capture of the session ever arrived, which the server knows for a session it has no record of and for one whose record carries no trace of a capture, such as a session that only got its brief. With a trace of a capture and no copy, Cairn keeps it unsent, and that session's later captures wait behind it. `cairn doctor` shows how many such captures a session holds, its local reference and this reason. A server restored from an older backup, or one whose session rows were deleted by hand, can store such a capture twice.
- Within a day of its first send a capture is sent again because a server with no copy of it never received it. That is wrong where someone deleted it on the server, or the server was restored from an older backup: it is then stored again. The day is measured by this computer's clock, so a clock set back after the first send lengthens it by as much, and a wrong clock can count an older capture as recent.
- A session end that nothing ties to a run is held, and the session's later captures wait behind it. This covers a session left open across the upgrade, an end an older release queued and an end that may already have reached the server. A drainer pass settles it with no effect once the server shows the run ended, by an explicit end or by the idle sweep, which closes a session 30 minutes after its last capture. A 0.1.19–0.1.21 server cannot be asked, so such an end waits for the server upgrade. The sweep reads only captures of the last 48 hours: a run it never saw, because the server was down that long, keeps its end held.
- A 0.1.19–0.1.21 server names no device. After a device token is replaced, sessions with nothing waiting keep sending. Work still waiting from before the replacement stays held, with that session's later captures behind it, because nothing proves the new token is the same device. `cairn doctor` shows it.
- After a new device's token replaces another, the old work stays held, with the reason in `cairn doctor`, when the new token is another account's, when the installation proof the old device registered is gone (a deleted state directory, or a spool copied to another computer), or when the old token never reached the server from the same config file path, for example when the token was replaced together with a moved config file or state directory. One config file rewritten between two tokens counts every change as a replacement, so give each token its own file (`CAIRN_CONFIG`). Two files that shared one token and were later each given a new device of their own both count as its replacement: whichever drains first takes the work that waited under the shared token, and a conversation that belongs to the other file is held when it continues.
- A journal under another operating-system profile's private state directory, or on another device, is drained only by the client that wrote it. Cairn does not move a session's journal between profiles or devices on its own: the server's ordered fencing and handoff order those sessions, and a fenced session is held and shown in `cairn doctor`. Within one profile, a legacy file that is imported keeps its own journal until it drains, and a source that shows up again later is not sent twice.
- Cairn finds the spool through the current state directory (`XDG_STATE_HOME`, or `$HOME/.local/state`; `LOCALAPPDATA` on Windows). Its hooks record each state directory they use in `state-folders` beside the config file. `cairn doctor` names another recorded directory that still holds unsent work or unconfirmed rule cards, with the count and the variable to set for `cairn outbox drain`. It never searches the disk and never drains or moves another directory's work. A directory no 0.1.22 hook has run in is not recorded.
- The server accepts one installation proof for each device. A state directory without an accepted proof takes the one the server accepted from another recorded directory, so work queued under another `XDG_STATE_HOME` is still sent. An accepted proof is never replaced: one proof serves every server of a state directory, so their drainers enroll one at a time. A proof whose reply was lost may have been accepted, and counts as accepted until that server refuses it. When no recorded directory holds it, for example after the state directory was deleted, nothing is sent and `cairn doctor` says so. **Rotate token** keeps the same device and does not help: add a new device in the web console and run `cairn setup <server-url>` with its token. New conversations are then sent; work already waiting, and conversations started before, stay held. A spool and token copied to another computer carry no proof and are refused.
- One session with captures in two state directories can leave the later captures of one directory held. The server keeps which directory used each sequence number, so nothing is dropped or counted as received, and `cairn doctor` shows the held session.
- A full or unavailable disk can prevent new writes. A filesystem operation that stalls can outlast the hook's time budget. Cairn reports incomplete persistence where the hook can still write to stderr.

### Ordered hook protocol

The server supports device-authenticated ordered capture and close. Activation follows verified launcher quiescence and retirement of attributed legacy queues. An authenticated legacy capture or close receives HTTP 401 with `ordered_writer_required` if the caller's device is enrolled or the session already has an ordered writer. This status preserves queued work in released clients; a live capture refused this way is not kept by them, as they queue only on no answer, 429 and 5xx. On ordered routes, once device and installation authentication succeed, an absent stream, stale writer epoch or competing device claim receives HTTP 409 with `ordered_session_conflict` and no owning device or session details, so callers can keep draining unrelated sessions. Invalid or revoked credentials and invalid installation proofs continue returning HTTP 401 with `unauthorized`. Independent legacy writers continue using `observe` and `session/end`.

The following paths are POST requests under `/cairn-memory/`.

| Path | Request and effect |
| --- | --- |
| `hook-writer/discover` | Returns the authenticated device, installation epoch and protocol limits. An optional `session_id` and `context` check the authorized session claim, which also says whether the session has no run left to end (`run_ended`). |
| `hook-writer/enroll` | Binds a private `installation_proof` to the authenticated device. Store the proof outside the transferable spool. Repeating it with the bound proof confirms it; any other proof is refused. |
| `hook-writer/claim` | Takes `session_id`, `context` and `installation_proof`. Returns the writer epoch and prefix for that session. |
| `hook-writer/take-over` | Takes `source_device_id`, an `installation_proof` and an optional `session_id`. The caller is another active device of the same account; the source may be revoked. The proof must be the one accepted for the source, except where the source never registered one and writes no session. Without a session it only checks this. With one, which needs the proof accepted for the caller, it moves that session's writer and brief stages to the caller, keeping sequences and receipts, and repeating it changes nothing. |
| `hook-writer/recover-installation` | A signed-in account owner replaces the proof for their `device_id` after quiescing it. The server fences its previous installation and writer epochs. |
| `hook-writer/rebind` | A signed-in account owner supplies the source and destination device IDs, destination installation epoch and each session's expected writer epoch and committed prefix after a verified handoff. The operation changes all supplied writers in one transaction. |
| `hook-events` | Takes `session_id`, `writer_epoch`, `installation_proof` and at most 20 `entries` in 2 MiB. Each entry carries a positive consecutive `sequence`, unique `transport_id` and frozen `entry` with `version`, `kind` and `body`. A request may also report the hook's health (`outbox_depth`, `hook_error_class`, `hook_error_at`), which the server records on the device. |
| `hook-events/ack` | Takes the session and writer binding, present project or chat scope, and the acknowledged sequence `through`. Send after the local outcome is durable. |
| `hook-events/reconcile-legacy` | Checks a legacy `capture` body under the current session and writer binding. Returns `duplicate` only while matching retained evidence exists. An `unknown` result leaves the attempt unresolved. |
| `hook-events/apply-legacy` | The `hook-events` request with exactly one `capture` entry that may have been sent before with no receipt. A retained copy answers `duplicate`. With no record of the session, or a record that shows no capture ever arrived, the server stores the capture, and the receipt keeps that proof for the session's other such captures. It also stores one whose `first_send_age`, the seconds since its first send, given beside the entry, is under a day; that speaks for this capture only. Otherwise the entry is blocked as `uncertain`: nothing changes and no sequence is used. |

Version 1 uses the existing observation body for `capture`, with an optional `callback_chain` for a staged brief. A `close` names the session, `close_id`, project or chat scope, and the run generation. A scoped no-session observation can support a close with no effect. The response reports `committed_through`, `outcomes` and any first `blocked` sequence. Earlier entries can commit before a blocked entry, and its suffix waits. Retries retain the exact frozen entry. A blocked reply gives no prefix when it has no entry with verified scope. A compacted receipt still identifies the sequence, result and generation where applicable. If the session moved projects, an exact retry checks membership in the current and recorded project scopes. A session may move to another project its person can see on every ordered route except the close binding, which needs the project already recorded for the session; a project the person cannot see is denied with HTTP 403. A repeated close preserves a later run, and a late explicit close of a known swept run can fill missing nudge fields without disturbing the sweep time or job.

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
