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
- **[Always](../../glossary.md#always)**: Personal and current-project pins.
- **[Now](../../glossary.md#now)**: The latest eligible current status with its ID and summary, then one-line titles for preferences.
- **Rules**: one-line titles in their own space.
- The brief does not carry the handoff or other memories. Ask your agent to search for them.
- See [Recall layers](layers.md) for size caps and ordering.

## After a message

Cairn adds at most one memory after a message, and only when it fits very well. When none fits, it adds nothing, or one skill. So a memory that fits only loosely stays out: search finds it.

## Search explicitly

When automatic context is insufficient, instruct your agent to call `memory_search`:

- **Keyword queries**: Search specific terms, file paths, tool names, or error messages (`cairn search "PostgreSQL schema"`). Code names can match by their pieces even when the words split differently. For example, `oauth client` finds `OAuthClient` and `oauth_client`. A card with the exact name comes first. Other cards are ordered by how well they match. With meaning search on, a card that matches only by pieces can still be left out when its meaning is far from your query. In the console, choose **Related** to search by pieces.
- **Handoff continuity**: Pass `kind: "handoff"` to retrieve recent session continuity summaries. When no handoff matches the words of the query, as with “where did we stop”, search returns one: the last useful handoff of this checkout that you may read. That is the handoff of the latest session, or the latest one with content when that one is empty. A session you resume does not move its old handoff up; its next handoff counts for the new work. A handoff voted wrong is skipped. Its `why` says it did not match. Date, branch and version filters still apply, and with no handoff the answer is empty.
- **Fetch full record**: Call `memory_get` with the returned ID. The summary stays short. Pass `detail: true` (`cairn get <id> --detail`) to read extra context in `detail`.

| Search | Before 0.1.25 | In 0.1.25 |
| --- | --- | --- |
| `quartz claim` | Could miss a note that only says `quartzClaim` | Finds `quartzClaim` |
| `quartz_queue.rs` | Could miss a note that only gives the path | Finds `src/jobs/quartz_queue.rs` |
| `oauth_client` | Could miss a note that only says `OAuthClient` | Finds `OAuthClient` |

## When a record does not appear

1. **Verify scope & membership**: Ensure your account belongs to the project where the memory was saved.
2. **Check project status**: Confirm the project is active (the project memories of an archived project are excluded from agent retrieval; your own handoffs are personal and can still be found). A name that starts with `E2E ` marks a test project. It shows like any other project until you archive it. Archiving one also forgets its handoffs.
3. **Test lexical match**: Query with an exact title word to verify whether the semantic relevance gate dropped a paraphrase.
4. **Look at the votes**: Any `wrong` vote stops the automatic cards of a memory. Search still finds it.
5. **Check applies_when, wrong votes, and the stale label**: Automatic recall skips them. Search still returns a labelled memory. A forgotten memory stays out of normal retrieval, and so do the older versions it replaced. Its row keeps the title and embedding.
