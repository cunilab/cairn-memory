---
id: CM-DOC-USERS-MEMORY-KINDS
title: "Kinds and records"
status: accepted
description: "Select the right record type and supply the fields that help agents reuse it."
---

# Kinds and records

Every authored memory requires a `kind`, `title`, and `summary`. Choose a specific kind, for example fact, and provide a reason. Existing notes can still be read and edited. Save a preference as a rule with personal scope. Put examples in detail. Existing preference memories remain searchable and eligible for recall. Add [`evidence`](../../glossary.md#evidence) (source files/URLs) and kind-specific fields to maximize reuse value.

`applies_when` is optional. It limits automatic recall to matching paths, command prefixes, and agents. Search and the session brief ignore it.

The summary stays short. Extra context goes in optional `detail`, at most 8,000 characters. Agents leave it out of ordinary reads and fetch it with `memory_get` (`detail: true`). The web console shows it on the memory sheet. An administrator can add or edit it there. That save supersedes the previous version, which keeps its own detail. An empty detail clears it on the new version.

## Memory kinds

| Kind | Purpose | Example | Kind-specific fields |
| --- | --- | --- | --- |
| **[Decision](../../glossary.md#decision)** | Architectural or design choice and rationale | *Use disposable schemas for integration tests* | `context` (text), `alternatives` (list of texts), `consequences` (text) |
| **[Rule](../../glossary.md#rule)** | Hard project constraint or guideline | *Preserve existing migration files* | `exceptions` (text) |
| **[Gotcha](../../glossary.md#gotcha)** | Verified failure symptom and fix | *Setup targeted wrong profile* | `symptom` (text), `cause` (text), `fix` (text) |
| **[Procedure](../../glossary.md#procedure)** | Step-by-step repeatable workflow | *Rotate a device credential* | `steps` (list of texts), `when` (text) |
| **[Fact](../../glossary.md#fact)** | Verified environment or configuration property | *Server listens on port 3111 by default* | `source` (text) |
| **[Preference](../../glossary.md#preference)** | Save a preference as a rule with personal scope. Put examples in detail. Existing preference memories remain searchable and eligible for recall. | *Ask before replacing a provider* | `example` (text) |
| **[Note](../../glossary.md#note)** | Choose a specific kind, for example fact, and provide a reason. Existing notes can still be read and edited. | *Notes from a migration review* | None |
| **[Status](../../glossary.md#status-kind)** | Current state of one place (the project, or your own personal or chat place). A newer status supersedes the older ones of that place. In a repository it defaults to project scope. Two saves of one place at the same moment leave one active. | *Release branch is frozen* | None |
| **[Handoff](../../glossary.md#handoff)** | Distillation writes this continuity record and keeps source text in `detail` up to the save limit | *Resume after the last test run* | `next_steps`, `open_questions`, `files`, [`dead_ends`](../../glossary.md#dead-end), [`replaced_handoff`](../../glossary.md#replaced-handoff) (system-managed) |

Send only that kind’s keys. `alternatives` and `steps` are lists of texts. Put anything else in `detail`. A wrong shape is rejected. See [MCP tools](../reference/mcp.md#tools).

## Linked relations

- **`supersedes`**: Reference an existing memory ID when [superseding](../../glossary.md#superseded) an outdated record. The same title and summary with a changed reason or detail creates a new version (a new id, `deduplicated: false`). The previous record stays superseded and keeps its old text. An exact duplicate replies `deduplicated: true`.
- **`contradicts`**: Declare a contradiction against another record you cannot replace directly.
- **Inspect record**: Call `memory_get` with an ID to view scope, trust rating, counters, timestamps, and relationship links.

See [Tool arguments and compact responses](../reference/mcp.md#tools).
