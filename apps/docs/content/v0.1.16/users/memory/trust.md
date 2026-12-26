---
id: CM-DOC-USERS-MEMORY-TRUST
title: "Trust and corrections"
status: accepted
description: "Read Cairn’s trust labels, correct outdated knowledge and forget your own records."
---

# Trust and corrections

The [trust label](../../glossary.md#trust-level) reflects a record’s status, rank, and feedback.

```mermaid
flowchart LR
  accTitle: Memory trust from candidate to proven
  accDescr: Distillation can produce a new candidate. A verified save records normal trust. Helpful feedback or repeated saves can raise it to proven.
  New[New] --> Normal[Normal] --> Proven[Proven]
```

Wrong votes flag a record as doubted. Superseding and forgetting change its status separately.

## Trust labels

Cairn evaluates confidence in order:

1. **[Doubted](../../glossary.md#doubted)**: Displayed after a wrong vote or when the record is stale. Two wrong votes from different users, or one from the owner, mark a record [stale](../../glossary.md#stale) and lower its rank.
2. **[New](../../glossary.md#new)**: A distilled candidate note, an unverified group-chat save, or a new Library entry. Ranks lower and stays out of L1. Distillation writes handoffs and candidate notes and keeps the uncut source in `detail`.
3. **[Proven](../../glossary.md#proven)**: Validated with at least two helpful votes or a proof count of at least three from exact repeat saves. Proven one-liners come first in L1, then the newest. A memory saved 3 or more times is [re-learned](../../glossary.md#re-learned).
4. **[Normal](../../glossary.md#normal)**: Standard verified memory.

## Corrections, links and forgetting

- **Supersede**: Pass `supersedes: "<old_id>"` when saving an update. The same title and summary with a changed reason or detail creates a new version (a new id, `deduplicated: false`). The old record stays superseded and keeps its old text. An exact duplicate replies `deduplicated: true`. Omitting `detail` on a reason-only correction keeps the stored detail within the same scope and project, including a correction by another project member. An empty string clears it. A save that widens scope does not carry the detail. Correcting a version that was already replaced is refused: `<target> is no longer the current version; get its current version and save again with supersedes set to it.` A save whose text matches an older, already replaced version cannot supersede anything.
- **Contradict**: Save a `contradicts: "<id>"` link when disputing a record owned by another person or project.
- **Similarity hint**. Each distinct save gets its own id. When the closest active memory of the same kind in the same cohort has a cosine similarity of at least 0.85, the reply adds `Similar to <id> '<title>': if this is the same lesson, save again with supersedes=<id>; otherwise keep both.` The personal cohort has the same owner and chat, and the same project except for rules and preferences. The project cohort has the same project. Handoffs, statuses, global and system saves, exact duplicates, and saves with `supersedes` or `contradicts` get no similarity hint. Only exact duplicates can raise the proof count. Consolidation only adds `relates` links at a cosine similarity of at least 0.75. The 0.92 threshold is used only for cross-project promotion.
- **Forget**: Call `memory_forget` or `cairn forget <id>` to hide an owned memory from normal recall. Age alone never deletes or hides records.

## Read the counters

Inspect memory confidence metrics in the web console sheet:

- **Shown**: Brief and topic pushes.
- **Used** (`fetched`): A `memory_get`, or an agent save that supersedes the record.
- **[Seen](../../glossary.md#seen)**: Search hits. A search hit does not count as a use and does not bring a muted memory back.
- **Detail**: Requests for full long-form technical content.

Rules and preferences are never muted. A `memory_get`, a helpful vote, or an agent save that supersedes the record brings a muted memory back. See [Recall layers](layers.md).

See [Recall layers](layers.md) for automatic recall eligibility and muting rules.
