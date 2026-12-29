---
id: CM-DOC-TECHNICAL-PROCESSING
title: "Processing and jobs"
status: accepted
description: "Follow typed captures through checkpoints, distillation, retrieval indexing and retries."
---

# Processing and jobs

## Session handoffs and distillation

[Distillation](../glossary.md#distill) turns captured [observations](../glossary.md#observation) into candidate notes and [handoffs](../glossary.md#handoff). It keeps source text in `detail` up to the save limit. `digest_written` stays false.

- **Session boundaries**: Triggered at checkpoints (`Stop`, `PreCompact`), at session termination (`SessionEnd`) and when the idle sweep closes a session 30 minutes after its last capture.
- **After compaction**: The brief is sent once and starts with "Restored after compaction." When the session has observations, a card follows: the handoff summary, at most 240 characters, then up to five project paths (`Files: a, b, +N more`). The card is read from those observations and does not wait for the distill job. The label and the card add at most 600 bytes. Always and Now keep their budgets. Grok sends no compact `SessionStart`. `PreCompact` arms the restored brief, the flag survives the compact process's `SessionEnd`, and the next tool result in that session delivers it once, in the same process or after a resume.
- **Scope resolution**: Sessions touching multiple projects distill each attachment independently; indeterminate cohorts stay personal.
- **Handoff files**. Up to 20 distinct project-relative paths come from the session’s observed file-edit events. Checkout dirtiness alone does not identify a session. Shell commands are still recorded independently of these paths.
- **Handoff generation**: The summary leads with the task (the first line of the session's first request of three or more words, at most 100 characters) and the next step (at most 90 characters, including the label). A task or next step that is too long is cut at a word and ends with `…`; one long word is cut where it stands. The stored `Last request:` next step keeps its plain 100-character cut. A part that already ends with `.`, `!`, `?` or `…`, with or without a closing quote or bracket after it (`done.)`, `"done."`), is not given a second full stop. Then the open-item count, the last command (at most 60 characters) and whether it passed, a file count such as `19 project files (4 outside the project)`, and the date. A missing part is left out. The parts fit in that order, within 240 characters. For example, `Task: Prepare the release. Next: Run one Playwright pass. 0 open items. Last run: `orca orchestration send` passed. 19 project files (4 outside the project). Last activity: 2026-12-08.` The file list, next steps, open questions and dead ends go into the fields, and the full summary goes into detail up to the save limit. When this handoff replaces one written by a different session after this session started, it keeps a `replaced_handoff` field with that handoff's id and task (at most 100 characters) and names it in `detail`. The summary line stays the same. A session's own earlier checkpoint, a handoff older than this session, and a handoff with the same identity ([replaced handoff](../glossary.md#replaced-handoff)) get no pointer. That one stays the one row. The replaced handoff stays superseded and can be opened by id. Handoffs are not versions of each other: forgetting the newer one hides only that one and makes the replaced one active again. Old summaries are left as they were stored. Next steps are the agent's `Next:` lines from its final message when it wrote any, else explicit `next:` and `todo:` prompt lines, else `Last request: <line>` when a later request differs from the task. Open questions are the agent's `Open:` lines when present, else prompt lines with markers such as `todo` or `blocked`, followed by commands that are still failing. A `Dead end: what - why` line from that same message is kept in `dead_ends` and in `detail`, capped like the next steps, and is not also a next step or an open question. The summary line leaves dead ends out. Short chats or automated sessions do not overwrite useful developer handoffs. A session is automated when `CAIRN_SESSION_ORIGIN=automation`, when its first prompt starts with the Orca worker text `You are working inside Orca, a multi-agent IDE. You are a dispatched worker.`, or when a Grok event carries `subagentType`. That text is Orca-specific: if Orca changes it, the session is treated like any other. Notes saved or distilled from a session Cairn has marked automated are held. They stay on the session and are returned by ID. A save associated with the stored session returns `held` and explains why. The owner can accept it in the console. A normal session can accept the same ID by repeating the identity, reason, detail and both proposed links. Omitted detail counts as empty for this match. Cairn keeps the held ID and applies any proposed correction only after revalidating the target.
- **Size limits**: A distilled note or handoff that is over a size limit (4 KiB for all fields together) is cut before it is saved; one that fits is not changed. Every text and list keeps something. A list keeps whole entries from its front, one list after another in turns, and only a single text or a first entry is cut inside. A handoff first takes its lists as usual, considering the first 20 distinct entries of each, and only those are reordered and cut: commands that are still failing come first among the open questions, lines from prompts are newest first (the next step named in the summary stays first), and the last edited files come first; the agent's own lines keep their order. The summary counts the files and open items listed before the cut, so neither count passes 20. Cut entries are not stored, except dead ends, which stay in `detail`. An event id that is too long to store whole as evidence is left out, and the note or handoff is saved without it. A note that still cannot be saved is skipped, counted (`all_skipped` when that leaves none), and does not stop the other notes or the handoff.
- **Late handoffs**: A distill job that runs late, for example after it was stopped, writes its handoff as the newest of the checkout: it replaces the latest one and keeps a pointer to it as above. Only a handoff search that matches no words orders by session instead: each handoff counts by when its session ended, or, if it had not ended then or has ended again since, by its last capture before the handoff was written. So a resumed session does not move its old handoff up. Where the session is not known, or those captures are already deleted (7 days after a distilled session ended, 30 days at most), the time of writing counts, which can put a handoff that was written late too high.
- **Observation privacy**: Raw observations expire after 30 days and are never exposed to memory search. Captures of ended, distilled sessions are removed after 7 days. That sweep does not delete sessions.

```mermaid
flowchart TD
  accTitle: Distill a session
  accDescr: Distill writes a handoff and notes. The summary leads with the task and the next step. Dead end lines go to dead_ends and detail, and stay out of the summary. A handoff that replaces another session's later handoff stores replaced_handoff. A handoff with the same identity stays the one row and stores no pointer. An automated session does not replace the developer handoff, and its new notes are held until the owner accepts them or a normal session repeats the exact save.
  OBS[Observations] --> DIST[Distill]
  DIST --> AUTO{Automated session?}
  AUTO -->|yes| HELD[New notes stay held]
  AUTO -->|yes| KEEP[Leave the developer handoff]
  AUTO -->|no| NOTES[Candidate notes]
  AUTO -->|no| HAND[Handoff]
  HAND --> SUM[Summary leads with the task and the next step]
  HAND --> DEAD[Dead end lines in dead_ends and detail]
  HAND --> WHO{Which handoff is active?}
  WHO -->|other session and different text| PTR[Store replaced_handoff]
  WHO -->|same identity| ONE[Keep that one row]
  WHO -->|this session or older| NOP[No pointer]
```

## Durable jobs

Asynchronous background workers manage compute-intensive tasks via a PostgreSQL job queue:

| Job name | Responsibility | Trigger |
| --- | --- | --- |
| `distill` | Writes candidate notes, held notes from an automated session, and handoffs, and keeps source text in `detail` up to the save limit | Checkpoint, SessionEnd or idle sweep |
| `embed` | Computes 384-dimensional vector embeddings with local MiniLM | Memory save or update |
| `link` | Traverses entity references to establish graph edges between memories | New or revised memory |
| `consolidate` | Adds `relates` links at cosine 0.75 or higher. Cosine 0.92 promotes across projects when the published text passes the Library guard | When an embedding is written (the embed job queues it) |

```mermaid
flowchart TD
  accTitle: Agent save pipeline
  accDescr: Agent preference and note saves are rejected. A valid save is checked, and a correction inherits omitted detail and applies_when. A global save must pass the Library guard. A weak title or summary, a likely duplicate, a group chat, or the Library can mark it candidate. Reason and field hints are advice only. A forgotten identity conflicts. A duplicate returns the original ID. A held duplicate becomes active only when its reason, detail and deferred links match the save. A new row enqueues embed, and embed enqueues consolidate.
  IN[Save] --> GUARD{Agent create?}
  GUARD -->|preference or note| NO[Reject with the fix-it line]
  GUARD -->|other kind| PREP[Validate fields and text]
  PREP --> CORR[Inherit omitted detail on a correction]
  CORR --> LIB{Global agent save?}
  LIB -->|names a project, path, or id| DENY[Library guard rejects it]
  LIB -->|ok| HINT[Coaching hints]
  HINT --> RANK[Candidate if a title, summary or duplicate hint, chat, or Library]
  RANK --> ID{Same identity?}
  ID -->|forgotten| CONFLICT[Conflict, no new row]
  ID -->|exact duplicate| OLD[Return the original ID. Activate a held duplicate when reason, detail and links match]
  ID -->|new or successor| ROW[Insert row, links, usage]
  ROW --> JOBS[Enqueue embed and link]
  JOBS --> EMB[Embed writes the vector]
  EMB --> CONS[Enqueue consolidate]
```

- **Card-visible gate**: A weak title, a weak summary or a likely duplicate hides a note from automatic delivery. Title and summary checks count words or distinct meaningful letters for Japanese, Chinese, Thai and Korean text. Combining marks do not add to character counts. The reason hint and the field hints stay in the save reply and leave the rank alone. The reply ends with `Not shown automatically: <reason>.` when the note will not be pushed on its own. A repeated save gets the line the first save would, from the stored note; a candidate with no other reason says `it is new and waits for a helpful vote`. A note with a symbol entity is never called path-unmatchable.
- **One-time re-checks**. The versioned hidden-note pass uses the legacy title, summary and duplicate checks. It only checks active, non-stale agent candidates whose non-chat origin is recorded on the save, proven by the absence of a personal chat marker, or proven by a creation time before chat support. The authenticated device's Cairn client reports the agent and client kind through User-Agent and the chat kind through work context. These values carry no separate authentication. Both passes count Hermes saves with a recorded chat kind of `none` as ambiguous and keep them hidden. The hidden-note pass also counts unknown historical project origins and keeps them hidden. The separate script coaching pass checks unchanged personal candidates whose legacy hints were all about title or summary and whose text has too few English search lexemes to have triggered the old duplicate gate. Each pass records a `server_state` marker and changes only rank.
- **Typed lines**: A typed line (`Decision:`, `Gotcha:`, `Procedure:`, `Rule:`, `Fact:`) in a prompt or in captured assistant text is distilled only when it is complete, so the saved note carries enough information to use. Incomplete typed notes are skipped. A typed `Gotcha:` needs a `Fix:` line right after it, and a typed `Procedure:` needs two `Step:` lines right after it. Any typed line needs a value of at least 8 characters. A field line must follow its typed line at once; a line of prose ends the note.
- **Nightly pass**: The nightly pass is the Fixes detectors. Consolidation runs when an embedding is written. It skips automatic links when it detects a negation or enable/disable flip.
- **Similarity hint**. Each distinct save creates a row. When the supplied embedding has a cosine similarity of at least 0.85 to an active memory of the same kind in the same cohort whose claim agrees, the reply adds `Similar to <id> '<title>': if this is the same lesson, save again with supersedes=<id>; otherwise keep both.` The personal cohort has the same owner and chat, and the same project except for rules and preferences. The project cohort has the same project. Handoffs, statuses, global and system saves, exact duplicates, and saves with `supersedes` or `contradicts` get no similarity hint. Only exact duplicates can raise `proof_count`. The hint does not affect rank.
- **Rule terms**: A rule save stores each all-caps acronym of 3 to 12 characters, with at least one capital, as a lowercased `term` entity. Queries look those terms up.
- **Library check**: An agent's Library save is checked against that caller's own projects. Cross-project promotion checks claim agreement and checks the text it would publish before choosing a twin.

- **Leases & backoff**: Workers acquire jobs with time-bounded leases and retry with exponential backoff.
- **Quarantine**: Jobs failing repeatedly are quarantined. Administrators can review or retry them in the console.

See [Data model](data-model.mdx) and [Main flows](index.mdx#main-flows).
