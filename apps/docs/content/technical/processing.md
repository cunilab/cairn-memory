---
id: CM-DOC-TECHNICAL-PROCESSING
title: "Processing and jobs"
status: accepted
description: "Follow typed captures through checkpoints, distillation, retrieval indexing and retries."
---

# Processing and jobs

## Session handoffs and distillation

[Distillation](../glossary.md#distill) turns captured [observations](../glossary.md#observation) into candidate notes and [handoffs](../glossary.md#handoff). It keeps their uncut source in `detail`. `digest_written` stays false.

- **Session boundaries**: Triggered at checkpoints (`Stop`, `PreCompact`) and session termination (`SessionEnd`).
- **Scope resolution**: Sessions touching multiple projects distill each attachment independently; indeterminate cohorts stay personal.
- **Handoff generation**: The summary names the task (the first line of the session's first request of three or more words, up to 100 characters), the edited files (three by name, then a count), the last command and whether it passed, the open-item count and the date, for example `Task: Fix queue.py so it prints ok. Edited queue.py; last run `python3 queue.py` passed; 0 open items; last activity 2026-11-28.` The task gets only the room left after the other parts, within 240 characters. Next steps are the agent's `Next:` lines from its final message when it wrote any, else explicit `next:` and `todo:` prompt lines, else `Last request: <line>` when a later request differs from the task. Open questions are the agent's `Open:` lines when present, else prompt lines with markers such as `todo` or `blocked`, followed by commands that are still failing. Short chats or automated sessions (`CAIRN_SESSION_ORIGIN=automation`) do not overwrite useful developer handoffs.
- **Observation privacy**: Raw observations expire after 30 days and are never exposed to memory search. Captures of ended, distilled sessions are removed after 7 days. That sweep does not delete sessions.

## Durable jobs

Asynchronous background workers manage compute-intensive tasks via a PostgreSQL job queue:

| Job name | Responsibility | Trigger |
| --- | --- | --- |
| `distill` | Writes candidate notes and handoffs, and keeps their uncut source in `detail` | Checkpoint or SessionEnd |
| `embed` | Computes 384-dimensional vector embeddings with local MiniLM | Memory save or update |
| `link` | Traverses entity references to establish graph edges between memories | New or revised memory |
| `consolidate` | Adds `relates` links at cosine 0.75 or higher. Cosine 0.92 promotes across projects when the published text passes the Library guard | When an embedding is written (the embed job queues it) |

- **Nightly pass**: The nightly pass is the Fixes detectors. Consolidation runs when an embedding is written.
- **Save-time merge**: Cosine 0.85 or higher, with the same kind and scope, returns the existing id, increments `proof_count` and unions the evidence. The hint is `merged into <id>: a similar <kind> already exists`. A handoff, status, global save, system save or explicit `supersedes` does not merge. A save with `contradicts` does not merge. Personal kinds other than rule and preference merge only in the place they were saved. If that target was just forgotten or replaced, the save inserts a new row.
- **Rule terms**: A rule save stores each all-caps acronym of 3 to 12 characters, with at least one capital, as a lowercased `term` entity. Queries look those terms up.
- **Library check**: An agent's Library save is checked against that caller's own projects. Promotion checks the text it publishes.

- **Leases & backoff**: Workers acquire jobs with time-bounded leases and retry with exponential backoff.
- **Quarantine**: Jobs failing repeatedly are quarantined. Administrators can review or retry them in the console.

See [Data model](data-model.mdx) and [Main flows](index.mdx#main-flows).
