---
id: CM-DOC-USERS-MEMORY-LAYERS
title: "Recall layers"
status: accepted
description: "See which context Cairn delivers automatically and what agents can request."
---

# Recall layers

L0 and L1 form the opening [session brief](../../glossary.md#session-brief). L2 delivers context as the agent works. L3 answers explicit search requests.

## Automatic recall

| Layer | Content | Budget | Delivery trigger |
| --- | --- | --- | --- |
| **[L0 Identity](../../glossary.md#l0-identity)** | Personal pins (max 3) and current project pins (max 4), split 50/50 with spillover, oldest first | 900 UTF-8 bytes (~225 tokens) | Session start brief |
| **[L1 Essential](../../glossary.md#l1-essential)** | Checkout handoff, then one-line id and title entries: current status, then rules, then preferences, then re-learned memories (saved 3 or more times) | 900 UTF-8 bytes (~225 tokens) | Session start, after L0 |
| **[L2 Contextual](../../glossary.md#l2-contextual)** | File topics, command warnings, failed-command recall, and prompt cards | 300 UTF-8 bytes per card (max 8 cards/session) | Tool execution, command errors, or prompt match |
| **[L3 Search](../../glossary.md#l3-search)** | Hybrid retrieval results via `memory_search` | Configured token budget (1,200 default) | Explicit agent tool call |

### Delivery rules and budgeting

- **Session brief cap**: Fits within 1,800 bytes (900 B L0 + 900 B L1) when the client requests `extended_brief: true`. Standard clients receive up to 1,200 bytes total (up to 600 B L0, with L1 using the remainder).
- **L0 pin split and overflow**: Personal and project pins each get half of L0, with unused room spilling over to the other scope. When not all pins fit, L0 reports `"N more pinned not shown"`.
- **L1 contents**: The checkout handoff comes first, with its task, edited files, last run, counts and first next step (its card may use 520 of the 900 bytes; a long task is cut before the rest). Then one-line `{id, title}` entries: the current status, then rules, then preferences, then [re-learned](../../glossary.md#re-learned) memories. Proven entries come first, then the newest. Many rules can crowd preferences into the overflow line, `N more rules and preferences (memory_search kind=rule or kind=preference)`. Plain project decisions and gotchas are not in the brief. They arrive through prompt recall, topics, command recall, and search. Text is cut at a word boundary with `...`. A hidden `projects` list feeds name recall and is not injected.
- **Session ledger**: Up to eight L2 cards are shared across file topics, command warnings, error recall, and prompts per session. Brief (L0/L1) cards are recorded in the session ledger to prevent repeats and count usage without consuming the 8-card L2 budget. [Name recall](../../glossary.md#name-recall) has its own cap of 3 cards per session, outside that budget.
- **Name recall**: A prompt or a non-Cairn tool result that names another of your projects injects one card that starts with "Cairn project". Each project is shown once. Chats do not get these cards. Topics exclude status. Command recall, topics, and prompt recall skip personal memories that apply only in another project.
- **Skill prompt recall**: Prompts outside Hermes gateway chats can inject one matching skill card (requires ≥ 0.60 lexeme overlap).
- **[Muting](../../glossary.md#muting)**: Three pushes across separate sessions with zero uses mute a memory from automatic recall. Rules and preferences are never muted. Shown counts brief and topic pushes. Used (`fetched`) counts a `memory_get` or an agent save that supersedes the record. [Seen](../../glossary.md#seen) counts search hits. A search hit does not count as a use and does not bring a muted memory back. A `memory_get`, a helpful vote, or an agent save that supersedes the record does.
- **Similar memories**. Each distinct save gets its own record. A same-kind memory in the same cohort at a cosine similarity of at least 0.85 can add `Similar to <id> '<title>': if this is the same lesson, save again with supersedes=<id>; otherwise keep both.` Only exact duplicates can raise proof count. Consolidation adds a `relates` link at 0.75 or above. Cross-project promotion uses 0.92. Proven is 3 saves or 2 helpful votes. See [Trust and corrections](trust.md).

[Pin a memory](pins.md) · [Use search](recall.md) · [Technical ranking and gates](../../technical/retrieval.md)
