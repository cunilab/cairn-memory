---
id: CM-DOC-USERS-DAILY-USE
title: "Daily use"
status: accepted
description: "Save, find and correct useful decisions and resume work across devices."
---

# Daily use

## Save a decision

Instruct your agent to save verified findings immediately:

- **What to provide**: Title, summary, and explicit reason. Add context, alternatives, or source evidence where relevant.
- **CLI equivalent**:
  ```sh
  cairn save '{"kind":"decision","title":"Title","summary":"Summary","reason":"Why"}'
  ```
- **Rule of thumb**: Save only verified, reusable decisions, rules, gotchas, or procedures.

## Find the full record

Retrieve context explicitly whenever automatic recall is insufficient:

- **Search**: Run `cairn search "query"` or instruct the agent to call `memory_search`.
- **Read record**: Run `cairn get <id>`. The summary stays short. Pass `detail: true` (`cairn get <id> --detail`) to read extra context in `detail`.

## Correct what changed

Keep memory accurate when requirements or architectural choices evolve:

- **[Supersede](../glossary.md#superseded)**: Save the revised decision with `supersedes: "<old_id>"` and a clear reason for the change. The same title and summary with a changed reason or detail creates a new version (a new id, `deduplicated: false`). An exact duplicate replies `deduplicated: true`.
- **History preserved**: The superseded record remains searchable with a `superseded` status and keeps its old text.
- **Feedback**: Call `memory_feedback` with `helpful` or `wrong` to adjust confidence rankings ([Trust and corrections](memory/trust.md)).

## Resume on another device

Seamlessly continue development across machines or teammates:

- **Configure device**: Add a new token under **Settings → Devices** or join from a teammate account.
- **Attach repo**: Open the repository checkout and run `cairn init`. Any member can set the one-line about with `cairn init --about "..."`. The last write wins. A name that starts with `E2E ` is a test project.
- **[Handoffs](../glossary.md#handoff)**: Project members automatically receive project-scoped decisions. Personal handoffs track your account and checkout context. The brief does not carry the handoff: ask your agent for the last one.

## Capture controls

The Stop reminder can ask the agent to save a correction made during a conversation, including the first prompt after a resume or compaction. One bullet or number can precede an English or Indonesian correction. A line starting with “Do not” needs a correction sign or a reference back in the same prompt.

Control how Cairn records development activity:

- **[Automatic capture](../glossary.md#capture)**: Hooks capture prompts, code edits, and non-read-only terminal commands.
- **Opt out**: Add a `.cairnignore` file in a checkout root to disable capture entirely for that directory. Cairn still keeps a small local note of an automated session (a hashed id, no content). If an automated Claude Code, Codex, OpenCode or Hermes session works in an ignored folder, Cairn refuses its `memory_save` calls through MCP or the Hermes provider from every folder, even after the session ends and resumes. The `cairn save` command uses only the automation environment mark.
- **Assistant text**: Disabled by default; enable with `CAIRN_CAPTURE_ASSISTANT=1`. Without it, only the `Next:`, `Open:` and `Dead end:` lines of the agent's final message are kept, for the handoff. A dead end is one line, `Dead end: what - why`. Distillation writes the handoff and candidate notes and keeps source text in `detail` up to the save limit.
- **Automated sessions**: Set `CAIRN_SESSION_ORIGIN=automation` in CI or batch scripts to capture and distill without overriding personal handoffs or triggering Stop reminders ([Hook protocol](../technical/hooks/index.md)). A session whose first prompt starts with `You are working inside Orca, a multi-agent IDE. You are a dispatched worker.` is automated too. A Grok child session is automated when its event carries `subagentType`. If Orca changes that text, the session is treated like any other. Cairn remembers an automated session by its session id for good, also after it ends. Notes from an automated session are [held](../glossary.md#held). In a supported shell hook, use `memory_save` in an automated session. If the worker ran in an ignored folder, save from a normal session. The Stop reminder asks for a `Dead end: what - why` line. The hook delivers the full session instruction, which you edit in the web console. The marked block in `CLAUDE.md`, `AGENTS.md`, or `SOUL.md` is one pointer line.
