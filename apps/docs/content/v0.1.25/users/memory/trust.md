---
id: CM-DOC-USERS-MEMORY-TRUST
title: "Trust and corrections"
status: accepted
description: "Read Cairn’s trust labels, correct outdated knowledge and forget your own records."
---

# Trust and corrections

The memory list and detail sheet show the lifecycle badge (such as **Active**, **Held**, or **Superseded**) beside the [trust label](../../glossary.md#trust-level) (**New**, **Normal**, **Proven**, or **Doubted**). Pin, stale, and mute markers are separate. **Muted** reflects your own automatic recall. A held note shows **Held** and **New** until it is accepted.

```mermaid
stateDiagram-v2
  accTitle: Active, held, stale label, superseded, forgotten
  accDescr: An automated session's note starts held. An exact save from a normal session or acceptance in the console makes it active. A later distill leaves it held. Forget hides it and keeps the row. Stale is a label on an active memory. Superseding or forgetting clears the label. A replaced memory stays replaced, also after the newer version is forgotten, until its owner brings it back in the console. A replaced handoff becomes active again by itself. Forgotten leaves normal retrieval. The row keeps its title and embedding.
  [*] --> Active
  [*] --> Held: automated distill
  Held --> Active: exact normal save or console acceptance
  Held --> Forgotten: forget
  Active --> Active: stale label feedback or missing
  Active --> Superseded: supersede
  Active --> Forgotten: forget
  Superseded --> Forgotten: forget
  Superseded --> Active: newer forgotten, owner brings it back
  Forgotten --> [*]
```

Wrong votes flag a record as doubted. Superseding and forgetting change its status separately.

## Trust labels

Cairn evaluates confidence in order:

1. **[Doubted](../../glossary.md#doubted)**: Displayed after a wrong vote or when the record is stale. One wrong vote marks the record doubted and removes it from automatic push. An owner's own wrong vote immediately withdraws the note from automatic recall and the console's still-live count. That vote, or wrong votes from two people, adds the stale label and lowers the note's search rank. A missing label stays, and votes do not change lifecycle status.
2. **[New](../../glossary.md#new)**: A distilled candidate note, an unverified group-chat save, a new Library entry, or an agent save whose title or summary is weak or that looks like a duplicate of another note. Ranks lower and stays out of Now. Distillation writes handoffs and candidate notes and keeps source text in `detail` up to the save limit. A typed `Gotcha:` needs an immediate `Fix:` line, and a typed `Procedure:` needs two immediate `Step:` lines, so the automatic note gives the agent an action it can take. A note saved or distilled from a recorded automated session is [held](../../glossary.md#held). Search and automatic recall leave it out. The session page shows it with a Held badge, and the Memories status filter can show it. The owner can select **Accept held note**. A normal session can also activate the same ID by saving the same identity, reason, detail, `supersedes` and `contradicts`. For this match, omitted detail counts as empty. An ordinary save that differs from a held correction saves independently. A different save that matches a held note's ordinary identity returns the held ID and explains how to accept it.
3. **[Proven](../../glossary.md#proven)**: Validated with at least two helpful votes or a proof count of at least three from exact repeat saves. Proven one-liners come first in the brief, then the newest. A memory saved 3 or more times is [re-learned](../../glossary.md#re-learned).
4. **[Normal](../../glossary.md#normal)**: Standard verified memory.

```mermaid
flowchart TD
  accTitle: Wrong votes and automatic push
  accDescr: One wrong vote blocks push. The feedback label needs the owner or two people. A missing label is unchanged. Status stays active.
  V[Vote] --> MISS{Cause is missing?}
  MISS -->|yes| KEEP[Keep missing]
  MISS -->|no| OWN{Owner voted wrong, or two people did?}
  OWN -->|yes| FEED[Set feedback on the active row]
  OWN -->|no| CLEAR[Clear a feedback label]
  FEED --> OUT[Status stays active]
  CLEAR --> OUT
  KEEP --> OUT
  OUT --> PUSH{Any wrong vote?}
  PUSH -->|yes| NO[Skip automatic push]
  PUSH -->|no| OK[Push can include it]
```

## Corrections, links and forgetting

- **Supersede**: Pass `supersedes: "<old_id>"` when saving an update. The same title and summary with a changed reason or detail creates a new version (a new id, `deduplicated: false`). The old record stays superseded and keeps its old text. An exact duplicate replies `deduplicated: true`. Omitting `detail` on a reason-only correction keeps the stored detail within the same scope and project, including a correction by another project member. An empty string clears it. A save that widens scope does not carry the detail. Correcting a version that was already replaced is refused: `<target> is no longer the current version; get its current version and save again with supersedes set to it.` A save whose text matches an older, already replaced version cannot supersede anything.
  An explicit save is held when the [host links the save to a recorded automated session](../reference/mcp.md#session-on-a-save), or when the client asks for the hold because its own records say the session is automated (the server may not have seen the session yet). A request can only make a save stricter. When a Claude Code save cannot be linked to its session, the client refuses it as a retryable error while an automated Claude Code session for the same server is running on this device, instead of saving it as active. Cairn uses a 24-hour wall-clock age cutoff as a local estimate of which workers are active. A late hook can make a finished worker look active again. Session end preserves a liveness marker refreshed by a resume after the end hook began. The client's records are per device and server, not per account, so an automated session of another account on the same device and server can refuse an unlinked save. A 0.1.19 server has no held worker saves, so a worker's save there is active, as in 0.1.19. Otherwise ordinary save rules apply.

  A held correction leaves the earlier version active. Cairn checks the target again on acceptance. If the target changed or can no longer be corrected, the note stays held.
  A wrong vote can label the earlier version stale. While it is still active, accepting a held correction can supersede it.
- **Contradict**: Save a `contradicts: "<id>"` link when disputing a record owned by another person or project.
- **Similarity hint**. Each distinct save gets its own id. When an active memory of the same kind in the same cohort has a matching claim and a cosine similarity of at least 0.85, the reply adds `Similar to <id> '<title>': if this is the same lesson, save again with supersedes=<id>; otherwise keep both.` The personal cohort has the same owner and chat, and the same project except for rules and preferences. The project cohort has the same project. Handoffs, statuses, global and system saves, exact duplicates, and saves with `supersedes` or `contradicts` get no similarity hint. Only exact duplicates can raise the proof count. Consolidation can add a `relates` link at a cosine similarity of at least 0.75 when it detects no negation or enable/disable flip. The 0.92 threshold applies to cross-project promotion. A change in negation, enable/disable wording, numbers or versions can rule out a duplicate hint or promotion. Detail can vary.
- **Forget**: Call `memory_forget` or `cairn forget <id>` to hide an owned memory from normal retrieval. The row keeps its title and embedding. Forgetting a memory does not bring its older versions back. For your agents they are forgotten too: search (also by date), browsing, `memory_get` and links leave them out, and only the console still shows them. Handoffs are not versions of each other: forgetting one hides only that one, and the handoff it replaced is active again.
- **Bring back**: Open an older version in the console and select **Bring this version back**. It becomes the current one. The button shows only to its owner, after the newer version was forgotten, when no other version of it is current. A status also needs its place to have no other current status. A newer version may be another member's, when it is a memory of a project you belong to; every version the button changes must be yours. A project memory also needs you to be a member of a project that is not archived. Age alone never deletes or hides records.

## Read the counters

Inspect memory confidence metrics in the web console sheet:

- **Shown**: Brief and topic pushes.
- **Used** (`fetched`): A `memory_get`, or an agent save that supersedes the record.
- **[Seen](../../glossary.md#seen)**: Search hits. A search hit does not count as a use.
- **Detail**: Requests for full long-form technical content.

No memory is hidden for going unused. See [Recall layers](layers.md).

See [Recall layers](layers.md) for automatic recall eligibility and muting rules.
