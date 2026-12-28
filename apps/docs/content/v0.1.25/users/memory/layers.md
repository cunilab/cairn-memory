---
id: CM-DOC-USERS-MEMORY-LAYERS
title: "Recall layers"
status: accepted
description: "See which context Cairn delivers automatically and what agents can request."
---

# Recall layers

Always, Now and the separate Rules block form the opening [session brief](../../glossary.md#session-brief). Here delivers event-triggered cards as the agent works. Search answers explicit requests. For questions about dates, branches, versions or other projects, the default session instruction tells agents to call `memory_search` with the matching filters. Use `recorded_from` and `recorded_to` for dates, and `branch`, `version` or `projects` for the other selectors.

## Automatic recall

| Layer | Content | Budget | Delivery trigger |
| --- | --- | --- | --- |
| **[Always](../../glossary.md#always)** | Personal pins (max 3) and current project pins (max 4), split 50/50 with spillover, oldest first | 900 UTF-8 bytes (~225 tokens) | First prompt, or Grok's first tool result. The [restored brief](../../glossary.md#restored-brief) brings eligible pins back once after compaction. |
| **[Now](../../glossary.md#now)** | Latest current status with its ID and summary, then one-line entries for preferences | 900 UTF-8 bytes (~225 tokens) | First prompt, or Grok's first tool result. The restored brief brings eligible entries back. A card of this session's work is added when the session has observations, outside this budget and capped at 600 bytes. |
| **Rules** | Eligible unpinned rules in one-line entries, proven first and then newest | 4,096 UTF-8 bytes | After Now in the opening and restored briefs. |
| **[Here](../../glossary.md#here)** | File topics, command warnings, failed-command recall, and at most one memory after a message | 300 UTF-8 bytes per card, up to 900 after a message (max 8 cards/session) | Tool execution, command errors, or prompt match |
| **[Search](../../glossary.md#search)** | Hybrid retrieval results via `memory_search` | Configured token budget (1,200 default) | Explicit agent tool call |

The brief does not list the handoff, decisions, gotchas, facts or procedures, however often they were saved. An agent finds them with `memory_search`, and `kind: "handoff"` gives the last handoff. With the same memories, the brief is never longer than 0.1.24 made it, and every rule or preference that 0.1.24 listed is still listed. This holds for every agent and every size of brief. A later file or command card can show a memory that 0.1.24 had only listed at the start, so a session with little stored can get somewhat more text in total than before.

Opening a supported source file inside the checkout can surface notes about functions and types declared in that file. Cairn sends the declaration names alongside the path for the same file topic lookup and uses the same card budget. The opened text stays on the device.

```mermaid
flowchart TD
  accTitle: Brief and automatic recall
  accDescr: The brief contains pins, current status and preferences, followed by a separate 4,096-byte block for unpinned rules. After compaction the brief brings back eligible pins, essentials and rules once. It starts with Restored after compaction. When the session has observations, a work card follows, at most 600 bytes, outside the brief budget. The brief ignores applies_when. Automatic recall checks applies_when before it reserves a card. One wrong vote, a stale label, or candidate rank skips the push. A held note stays out. A Here note names the id of each memory it shows and ends with (end of Cairn notes) inside its 300 bytes.
  EV[Event] --> BRIEF[Brief on first prompt]
  EV --> REST[Restored brief after compaction]
  EV --> L2[Here during work]
  EV --> L3[Search on request]
  BRIEF --> L0[Always pins, 900 bytes]
  REST --> L0
  BRIEF --> L1[Now status and preferences, 900 bytes]
  REST --> L1
  BRIEF --> RULES[Unpinned rules, up to 4,096 bytes]
  REST --> RULES
  REST --> WORK[Work card, at most 600 bytes]
  L2 --> AW{applies_when matches?}
  AW -->|no| SKIP[Do not reserve a card]
  AW -->|yes| PUSH{Wrong vote, stale label, or candidate?}
  PUSH -->|yes| SKIP
  PUSH -->|no| CARD[One note, at most 300 bytes, then end of Cairn notes]
  L3 --> FIND[Search ignores applies_when]
```

### Delivery rules and budgeting

- **New rules in open sessions**. When someone saves or replaces a rule after your session brief, Cairn 0.1.21 can show it at the next hook that can add context. The card covers applicable personal, project and Library rules saved by another session. A Library rule can arrive on this card, or on a matching command, once it leaves candidate rank; other Library entries are found by search. It shows the newest ones and gives a search hint for the rest. This update needs a 0.1.21 hook and server. Sessions that got their brief on an older hook or server can use search for updates until they fetch another brief.

- **Session brief cap**: Fits within 5,896 bytes when the client requests `rules_space: true`. Requests without that flag keep rules in Now and receive up to 1,800 bytes with `extended_brief: true` (900 B for each layer), or up to 1,200 bytes with neither flag (up to 600 B for Always, with Now using the remainder).
- **Always pin split and overflow**: Personal and project pins each get half of Always, with unused room spilling over to the other scope. When not all pins fit, Always reports `"N more pinned not shown"`.
- **Now contents**: The latest eligible active status appears first with its ID and summary. Preferences follow, proven first and then newest. Text is cut at a word boundary with `...`. A hidden `projects` list feeds name recall and is not injected.
- **Not in the brief**: Handoffs, decisions, gotchas, facts and procedures, also [re-learned](../../glossary.md#re-learned) ones. `memory_search` finds them. Prompt recall, topics and command recall still bring decisions, gotchas and procedures while you work.
- **Rules** get their own space after Now, so a long status leaves room for the same rules. MCP shows `{id, title}` entries and hooks show titles. An overflow rule can appear once in that session when a later prompt or file matches it and it passes the usual recall filters. A rule already shown in the brief is not repeated, except that after a message a rule listed there by its title can bring its summary once. The hook's overflow line counts items from both budgets and reads `N more rules and preferences (memory_search kind=rule or kind=preference)`.
- **Session ledger**: Up to eight Here cards are shared across file topics, command warnings, error recall, and prompts per session. Brief cards are recorded in the session ledger to prevent ordinary repeats and count usage without consuming the 8-card Here budget. A restored brief counts usage only for cards new to the session. A command warning does not block the failure card for the same memory. The failure card is once per error. [Name recall](../../glossary.md#name-recall) has its own cap of 3 cards per session, outside that budget.
- **applies_when**: Filters automatic Here recall before a card is reserved. Paths, command prefixes, and agent ids must all match the event. A prompt carries the agent only. The session brief and search do not use applies_when.
- **Prompt recall**: A note is judged on the whole prompt and on each sentence of 4 or more words (the first sentence and the last three), and the best result counts. So an added instruction or a pasted paragraph does not hide a note that your question alone would recall. When the full prompt exceeds 1,024 UTF-8 bytes, the hook fits the selected sentences into the same request limit. Rare words count more than common ones, so a long task prompt can still bring up the right note. Every kind can match except statuses and handoffs. A memory must fit very well to be shown: a relevance of at least 0.70 from its words and meaning, or enough rare words in common. Naming the same folder, file or name is not enough on its own: opening the file still brings its file card. A message brings at most one memory. When two fit about equally well, the one with more use wins: cards your agents used, plus opens of the record and helpful votes from anyone who may read it. Being shown does not count, and a memory nobody used is still shown when it fits best. When no memory fits that well, Cairn checks the titles of up to three close paraphrases and shows the first confirmed match. If the title check is unavailable, the full-note cosine must reach 0.60. A prompt note has up to 900 bytes. A rule that the brief listed by its title can still bring its summary once.
- **Name recall**: A prompt or a non-Cairn tool result that names another of your projects injects one card that starts with "Cairn project" and ends with a hint to search that project with `memory_search` and its `projects` filter. Each project is shown once. Chats do not get these cards. Topics exclude status. Command recall, topics, and prompt recall skip personal memories that apply only in another project.
- **Command recall**. Give a gotcha or procedure an exact command in its text or evidence, such as `cargo test`. The command still matches when a run adds flags or arguments at the end. A command can also bring back a rule about the tool, agent or model it names, subject to the rule's scope and conditions. Quoted paths stay whole. Simple `sudo`, `env NAME=value` and `caffeinate -i` wrappers are recognized.
- **Note ids**: Each memory on a pushed note names its id, right after its title: `- Queue lock order (id mem_…): Take the lock first. [3d]`. When three or more memories match a file, the card gives the number shown and the total. The id follows the title the same way. The id is whole or the line is left out, and an agent can pass it to `memory_get` or `memory_feedback`. A pushed note no longer shows why it matched; the id takes that room. A skill line, `Skill: <name>`, has no id and keeps its `(why: matches your prompt)` text; a skill is fetched by name.
- **Note close**: A file topic, command warning, failed-command recall or prompt recall ends with the line `(end of Cairn notes)`. That line counts inside the 300 bytes, or the 900 bytes of a prompt note. A line break in the memory text becomes a space. That same line inside the text is shown in square brackets.
- **Skill prompt recall**: A prompt that brings no memory, outside Hermes gateway chats, can inject one matching skill card (requires ≥ 0.60 lexeme overlap).
- **[No muting](../../glossary.md#muting)**: A memory is not hidden because nobody fetched it. A `wrong` vote stops its automatic cards. Shown counts brief and topic pushes. Used (`fetched`) counts a `memory_get` or an agent save that supersedes the record. [Seen](../../glossary.md#seen) counts search hits.
- **After compaction**: Cards shown earlier in the session left the agent's context, so each may be shown again, and the 8 slots are free again.
- **Similar memories**. Each distinct save gets its own record. A same-kind memory in the same cohort with a matching claim and a cosine similarity of at least 0.85 can add `Similar to <id> '<title>': if this is the same lesson, save again with supersedes=<id>; otherwise keep both.` Only exact duplicates can raise proof count. Consolidation adds a `relates` link at 0.75 or above. Cross-project promotion uses 0.92. Proven is 3 saves or 2 helpful votes. See [Trust and corrections](trust.md).

[Pin a memory](pins.md) · [Use search](recall.md) · [Technical ranking and gates](../../technical/retrieval.md)
