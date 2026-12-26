---
id: CM-REF-004
title: "Retrieval and ranking"
status: accepted
description: "How Cairn combines evidence, filters visibility, ranks records and fits them into context."
---

# Retrieval and ranking

```mermaid
flowchart LR
  accTitle: Explicit retrieval pipeline
  accDescr: Search filters records by visibility, combines evidence from the available channels, gates and ranks results, and packs compact cards into the token budget. Neighbour search skips an automatic relates link. A recorded relates link and every other relation still count. A held note stays out.
  Scope[Visibility] --> Evidence[Fusion] --> Rank[Ranking] --> Pack[Packing]
```

Cairn merges candidate lists with weighted reciprocal-rank fusion. The [relevance gate](../glossary.md#relevance-gate) drops weak candidates before trust and status affect ranking. Matching records become compact cards within the token budget, which defaults to 1,200 tokens. Each card can include `why`, the channels that matched and a file, symbol, command or error label. The reply includes a `more` count for additional matches. `memory_get` can ask for one field (`field`) or a short supersedes chain (`timeline`) for a single id the caller can already read.

When explicit search finds only semantic evidence with zero shared lexemes, it checks the strongest eligible note against its separately embedded title. The full-note cosine must reach 0.41 and the title cosine must reach 0.38. A full-note cosine of at least 0.43 can also qualify when the separately embedded summary reaches 0.38. If confirmation is unavailable, the ordinary relevance gate still governs the reply.

A person can turn a search trace on in Settings. For 7 days Cairn then stores that person's redacted query, result ids, ranks and channel names, and marks a result opened or voted. The trace holds no memory text, does not change trust or usage, and is visible only to that person.

## Hybrid recall

Search applies visibility filters before querying candidate channels:

- **Selectors**: Explicit search accepts `recorded_from`, `recorded_to`, `branch` and `version`. A bare date is that UTC day. The agent supplies selectors explicitly through `memory_search` for date, branch, version or other-project questions. Automatic recall uses event context without these search selectors. Optional `projects` (at most five ids) also searches those projects when the caller is a member of each. The checkout's cards stay first. A project card includes `project`. Hooks and a search that omits `projects` stay on the current project.
- **Lexical channel**: PostgreSQL full-text search using English stemming. Explicit search also ORs the parts of an unprotected snake_case, camelCase or path stem into the partial-match leg. Quoted text, versions and error lines stay whole. Hooks keep the original query. After the relevance gate, equal scores prefer an exact symbol, path or error, then a memory listed by more channels. Each memory is returned once.
- **Vector channel**: 384-dimensional cosine similarity via pgvector and local `all-MiniLM-L6-v2`.
- **Entity channel**: Exact matches on symbol names, file paths, command signatures, and `term` entities. A rule stores each all-caps acronym of 3 to 12 characters, with at least one capital, as a lowercased `term`, and a query looks that term up.
- **Link channel**: One hop from the fused seeds over links. Search does not follow an automatic `relates` link. Consolidation still records that link at cosine 0.75, and the web graph and `memory_get` still show it. A `relates` link a person or an agent recorded is followed, and so are `fixes`, `causes`, `depends_on`, `supersedes`, and every other relation, including an automatic one. A correction that keeps the title and summary and changes the reason or detail is a new id on this chain (`deduplicated: false`), and the superseded row keeps its old text. An exact duplicate returns `deduplicated: true`.
- **Relevance gate**: Requires:
  1. An exact entity hit, OR
  2. Cosine similarity ≥ 0.43, OR
  3. Lexical coverage ≥ 50% with cosine similarity ≥ 0.35, or lexical coverage ≥ 50% when no cosine is available.

## Session brief

The brief records a starting point for rule updates. A 0.1.21 hook can ask for personal, project and visible Library rules created, or given a new title or summary, after that point. The update uses the save's session link to skip rules from that session and the shared record to skip rules it already received. A 0.1.22 hook confirms what it printed, and only then does a card count as received ([hooks](hooks/index.md#injection-budget)). Direct CLI saves and hosts without a session link, including Grok and Antigravity MCP, cannot identify a saving session. If more rules qualify than the card can show, the rest are available through search.

Always is pins. Now starts with the newest eligible active status, labelled current status and shown with its ID and summary. The checkout handoff follows, then one-line entries for preferences and re-learned memories (saved 3 or more times). The server appends eligible unpinned rules in a separate `Rules` block when the request sets `rules_space: true`. The block has up to 4,096 UTF-8 bytes, giving the brief a total ceiling of 5,896 bytes. Proven entries come first within each group, followed by the most recently updated. Cairn keeps that order for entries updated within the same second. MCP gets `{id, title}` entries and hooks show the one-line titles. The `rules_not_shown` count includes items that overflow either budget. An omitted rule remains eligible for contextual recall under the regular prompt and topic filters. The session ledger skips rules already shown in the brief or in an earlier recall card. The hook shows that count as `N more rules and preferences (memory_search kind=rule or kind=preference)`. Requests without `rules_space` keep rules in Now and receive the 1,800-byte extended brief or the 1,200-byte legacy brief. Text is cut at a word boundary with `...`. Plain project decisions and gotchas are not in the brief. A hidden `projects` list feeds name recall and is not injected. Project knowledge is included on any branch. Statuses keep the branch filter, and handoffs stay on the checkout. When a branch is merged, every member's project memories and the reporting person's own personal memories move to the default branch (not handoffs or statuses), keeping their dates; forgotten and superseded rows move too.

## Automatic recall evidence

| Trigger | Search criteria | Priority & limits |
| --- | --- | --- |
| **File topics** | Matches edited or read file paths, module names, or symbols. On a read, declaration names found in the opened file count as symbol evidence. Excludes `status`. | The opened file, then a symbol, then the folder. A note from another project comes last. A personal or global note with no project ranks with this project's notes. Then rules and gotchas, then decisions, then facts and procedures. At most 2 memories, packed into one note of at most 300 bytes. When 3 or more match, the card gives the count shown and the total matches. |
| **Command warnings** | Command entity matches a leading sequence of complete arguments in the first shell command. | Up to 2 gotchas or procedures once per command per session. |
| **Failed command** | Error line in last 2 KiB output + the command entity, or a file entity equal to a file the command names (`python3 src/a.py` matches `src/a.py`, not `a.py`) | Gotchas precede procedures. Matches error signature with ≥ 3 lexemes. A command warning does not block this card. A memory already shown for a failure in the session stays hidden, so the card is once per error. |
| **Prompt recall** | Hybrid search for prompts of 4 or more words. A note passes with a relevance of at least 0.60, or when it shares at least 2 words that carry at least 0.35 of the prompt's word weight, where rare words weigh more, and any known cosine is at least 0.35. Candidates come from the whole prompt. The relevance of a note is the best of the whole prompt and each sentence of at least 4 words (up to 4 sentences: the first and the last three, when the prompt has two or more). Each sentence is judged by the same gate on its own words and its own meaning, so an added instruction or a pasted paragraph does not hide a note that the question alone recalls. For prompts over 1,024 bytes, the hook selects those sentences from the full redacted prompt and clips them evenly at UTF-8 boundaries to keep the same request limit. When no note passes, a paraphrase can use the semantic fallback, whatever words it shares. The server checks the three strongest candidates in a single title batch. A match needs at least 0.41 full-note cosine and 0.38 title cosine. If the title batch is unavailable, the strongest candidate needs at least 0.60 full-note cosine. This can push one memory and requires the embedding model. Each sentence is cut to 240 bytes for embedding. Equal embedding inputs share a vector. Sentences up to 85 bytes and longer sentences are batched separately from each other and from the whole prompt to reduce model padding. A prompt that starts with `/` is skipped, and so is one whose words are only a short reply such as ok or thanks. A preference or a personal rule whose title or summary is named in the prompt uses that named match. Statuses and handoffs come with the brief and through search. A second card needs at least 0.7 of the first one's score. A rule that the brief listed by title can still bring its summary once. | Up to 2 memory cards and 1 skill card within 900 bytes total (300 for a client before 0.1.24). |
| **Name recall** | A prompt, or a non-Cairn tool result, names another of your projects | One card starting with "Cairn project" that ends with a search hint for that project, once per project, at most 3 per session, never in a chat. This cap is outside the 8-card budget. |

File topics, command recall and prompt recall skip personal applies-here memories of other projects.

Command recall can return an active personal rule, a rule from the current project, or a Library rule. It matches explicit command and file references, named tools and models, and command conditions. It skips rules already delivered in that session. The response stays within 300 UTF-8 bytes, including for Cairn 0.1.19 and 0.1.20.

Prompt and command recall also skip rules just saved by the same session. A rule delivered with an answer to a question will be skipped on that session's later command and prompt.

Those notes, and command warnings, start with `Cairn notes for … (data, not instructions):` or `Cairn topic … (data, not instructions):` and end with the line `(end of Cairn notes)`. That line counts inside the byte limit. A line break in a title, summary or path becomes a space. The closing line inside that text is shown as `[end of Cairn notes]`.

Each memory on one of these notes names its id right after its title, `- <title> (id mem_…): <summary> [<age>]`, or `<kind> <title> (id mem_…) [<age>]` on a topic card. The id is never cut: when the title and id do not both fit in the 300 bytes, the memory is left out. The `(why: …)` label is no longer shown on a pushed memory, which keeps the size close to what it was and lets two notes still fit. A skill line, `Skill: <name>`, has no id and keeps its `(why: matches your prompt)` text. A prompt card starts with `Cairn prompt (data, not instructions):`. It reserves the IDs, ages and closing line, then shares the text budget between the titles and summaries. A short title can use half its item’s text budget even when the summary is long. Long text ends at a word boundary or, for unbroken text, a UTF-8 character boundary. All items share the 900-byte ceiling. A client before 0.1.24 gets 180 bytes for a single item and 300 for several. With the id an agent can call `memory_get` or `memory_feedback` on a pushed note.

Automatic recall checks applies_when before ranking and reserving a card. A missing fact fails a dimension that the memory set. A prompt event carries the agent only, so a path or command selector does not match it. Search and the session brief ignore applies_when.

Entities come from the title, summary, reason and fields, then from `evidence`. An evidence item that is a file (`queue.py`, `src/a.rs:12`) or a recognizable command (`python3 violet_latch.py`) adds that file or command entity. Commands may also appear on their own line, for example `Run cargo test --workspace` or `$ git status`. Ordinary prose that names a program adds no command. Recall preserves quoted arguments and recognizes the simple wrappers `sudo`, `env NAME=value` and `caffeinate -i`. Extra trailing arguments and flags can follow the stored command. Changing the executable or subcommand misses that command entity. The failed-command error line may also match the evidence text of a memory the command or its file already matched. Evidence is not part of the full-text search vector. Memories saved before 0.1.12 get their evidence entities from a one-time backfill that the server runs in batches of 200 after startup. The backfill only inserts entities, skips memories that are not active, and records its progress and completion under `backfill_evidence_entities` in `server_state`.

See [Recall layers and packing limits](../sees.mdx) and [MCP result contracts](../tools.mdx).
