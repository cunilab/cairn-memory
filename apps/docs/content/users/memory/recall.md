---
id: CM-DOC-USERS-MEMORY-RECALL
title: "Find and use memories"
status: accepted
description: "Read a brief or handoff, search for a decision, and fetch the full record."
---

# Find and use memories

Strategies for consuming opening briefs, triggering contextual recall, and executing explicit searches.

The [recall glossary](../../glossary.md#recall-and-context) defines the layers, cards, and search terms used here.

## Start from the brief

On the first prompt, Cairn injects the opening brief. Grok injects it with the first tool result. Startup only records the baseline.
- **[L0 Identity](../../glossary.md#l0-identity)**: Personal and current-project pins.
- **[L1 Essential](../../glossary.md#l1-essential)**: The latest eligible current status with its ID and summary, then the checkout handoff and one-line titles for preferences and re-learned memories.
- See [Recall layers](layers.md) for size caps and ordering.

## Search explicitly

When automatic context is insufficient, instruct your agent to call `memory_search`:

- **Keyword queries**: Search specific terms, file paths, tool names, or error messages (`cairn search "PostgreSQL schema"`).
- **Handoff continuity**: Pass `kind: "handoff"` to retrieve recent session continuity summaries.
- **Fetch full record**: Call `memory_get` with the returned ID. The summary stays short. Pass `detail: true` (`cairn get <id> --detail`) to read extra context in `detail`.

## When a record does not appear

1. **Verify scope & membership**: Ensure your account belongs to the project where the memory was saved.
2. **Check project status**: Confirm the project is active (archived projects are excluded from agent retrieval). A name that starts with `E2E ` marks a test project. It shows like any other project until you archive it. Archiving one also forgets its handoffs.
3. **Test lexical match**: Query with an exact title word to verify whether the semantic relevance gate dropped a paraphrase.
4. **Inspect muting**: A memory pushed three times with zero uses is muted from automatic recall. Rules and preferences are never muted. A muted note still shows when its own file is opened, if it belongs to this project or to no project. A muted note from another project stays muted. A match on only the folder or a symbol stays muted. A search hit does not bring it back. Fetch the record with `cairn get <id>` or vote helpful ([Troubleshooting](../help/troubleshooting.md)). A pushed note shows its id, so an agent can do this when the note helps.
5. **Check applies_when, wrong votes, and the stale label**: Automatic recall skips them. Search still returns a labelled memory. A forgotten memory stays out of normal retrieval, and its row keeps the title and embedding.
