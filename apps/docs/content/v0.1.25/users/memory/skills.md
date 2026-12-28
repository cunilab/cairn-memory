---
id: CM-DOC-USERS-MEMORY-SKILLS
title: "Skills"
status: accepted
description: "Find skills, leave notes when one is wrong, decide on suggested changes, and go back to an earlier text."
---

# Skills

A [skill](../../glossary.md#skill) is a reusable Markdown procedure stored in a shared, versioned library.

```mermaid
flowchart LR
  accTitle: How a skill gets better
  accDescr: Agents leave notes on a wrong text. Notes from two sessions make a fix. An agent suggests a better text. A person accepts it, which publishes a new version, or refuses it.
  N[Notes] --> F[Fix] --> S[Suggestion] --> D{Person}
  D -->|accept| V[New version]
  D -->|refuse| K[Text stays]
```

## Discover and publish skills

- **Search**: `skill_search` searches the global skill library via PostgreSQL full-text search.
- **Read**: `skill_get` fetches a specific version or defaults to the latest active revision.
- **Publish**: `skill_save` with a new name creates the skill at once: a stable lowercase name, title, description, Markdown body and change note.
- **Change**: `skill_save` from an agent on an existing name only makes a [suggestion](#suggested-changes). A person publishes from the web console.
- **Feedback**: `skill_feedback` records a `helpful` or `wrong` vote (one vote per person and version) and keeps each note.

## Notes

When a person corrects an agent, or a step fails, the agent votes `wrong` with a short note on the skill or instruction.

- Each note is kept with its version, account, device, session and time. The same words from the same session count once. One session can keep 5 notes on one version.
- A note on a skill can be read by the account that wrote it and by server admins. A note on an instruction can be read by its writer and by those who decide on that instruction. Everyone else sees only how many there are.
- Secrets are redacted as for memories. Do not put private or project details in a note.
- Votes cast before 0.1.25 and their notes stay as they were and are not listed.

Two `wrong` notes from two sessions on the current text put it on the [Fixes](../web-console.md#fixes) page. Cairn does not judge what the notes mean: a person does.

## Suggested changes

An agent suggests a new text, and a person compares it with the current one and accepts or refuses it. Each account and text has one open suggestion; a newer one replaces it. A suggestion written for a version that is no longer current cannot be accepted.

| Text | Who accepts or refuses |
| --- | --- |
| A skill | Any signed-in account: a skill has no owner, and any account may also edit it |
| A global instruction | A server admin |
| A project instruction | The project's owner or a server admin |

Accepting and refusing need a browser sign-in, never a device token, and both are in the audit log. An archived skill takes no suggestion, and saving its name does not bring it back.

## Instructions

Agents name the instruction texts `instruction:session`, `instruction:stop` and `instruction:chat`, in the same two tools:

- The name means the text the session got: the project's own text when it has one, else the global text. A chat gets the global text.
- `instruction:session@global` names the global text. `instruction:session@<project id>` is taken only from that project's folder.
- `version` is ignored: the note or suggestion goes to the text that is current.
- A note is required, with vote `wrong` or `helpful`. In a suggestion, `body` is the whole new text, at most 600 bytes.
- This needs a `cairn` from 0.1.25. An older one is told to run `cairn update`.

## Limits and governance

| Field | Size limit | Notes |
| --- | --- | --- |
| **Name** | 1–64 characters | Lowercase ASCII letters, numbers, and hyphens |
| **Title** | 80 UTF-8 bytes | Concise label |
| **Description** | 240 UTF-8 bytes | Matched during automatic prompt recall. A skill card is this match. A Library entry is a global memory and is not part of the session brief. |
| **Change note** | 240 UTF-8 bytes | Describes what changed in this version |
| **Body** | 32,000 UTF-8 bytes | Full Markdown procedure or workflow |
| **Search query** | 1,024 UTF-8 bytes | Maximum query length |

- **Web console**: Browse revision history, inspect author timestamps, or roll back by republishing an earlier revision. An instruction lists its earlier texts, and **Bring back** saves one again.
- **Size**: The console shows each suggested change's size before and after, and says when agents will read more text.
- **Admin archive**: Administrators can archive skills to hide them from agent search without deleting data.

See [MCP contracts](../reference/mcp.md#tools).
