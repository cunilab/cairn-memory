---
id: CM-DOC-USERS-MEMORY-PINS
title: "Pins"
status: accepted
description: "Pin an owned memory so it leads the session brief."
---

# Pins

A [pin](../../glossary.md#pin) puts an owned personal or project memory at the front of the opening [session brief](../../glossary.md#session-brief). The pins list shows your own memories from every project, including a personal memory that applies only in another project. A held note is not listed.

## Pin management

- **Web console**: Use the pin control on a memory row or in the memory sheet. **Pinned** lists personal and project pins with their quotas. Archived project memories are read-only. A full quota stays as it is until you unpin one.
- **API endpoint**: `POST /cairn-memory/memories/{id}/pin` with `{"pinned": true|false}`.

## Quotas and rules

| Scope | Quota limit | Shared with |
| --- | --- | --- |
| **Personal** | Up to 3 pins per account | Owner only |
| **Project** | Up to 4 pins per project | All project members |

- **Brief priority and layout**: Always splits its 900-byte budget (600 bytes on legacy clients) evenly between personal and current-project pins (oldest first within each scope), with unused room spilling over to the other side.
- **Overflow visibility**: When all eligible pins cannot fit in Always, the brief reports `"N more pinned not shown"`, and the console displays quota usage and both counts, such as **Always · 3 shown, 2 omitted**.
- **Existing pins over cap**: Pins saved above the quota before updating stay pinned until unpinned; new pins are blocked once a quota is reached.
- **Bypass muting**: Pinned memories are exempt from automatic muting. A search hit does not count as a use and does not bring a muted memory back. A `memory_get`, a helpful vote, or an agent save that supersedes the record does.
- **Exclusions**: Archived projects, forgotten memories, and superseded records are excluded from Always. A superseded record keeps the text it had. A superseded pin retains its slot until unpinned.
