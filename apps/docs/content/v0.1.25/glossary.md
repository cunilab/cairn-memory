---
id: CM-DOC-GLOSSARY
title: "Glossary"
status: accepted
description: "Look up Cairn memory kinds, recall layers, trust labels, and integration terms."
---

# Glossary

## Records and memory kinds

### Memory

A saved record with a kind, title, summary, owner, and scope. It can also carry a reason, evidence, detail, and fields specific to its kind. [Kinds and records](users/memory/kinds.md)

### Decision

A choice and the reason behind it, such as using disposable schemas for tests.

### Rule

A standing constraint or instruction, including any known exceptions.

### Gotcha

A verified failure pattern with a symptom, cause, or fix.

### Procedure

A repeatable workflow with steps and guidance on when to use it.

### Fact

Verified information about a project, environment, or system.

### Preference

An old kind. Save a preference as a rule with personal scope, and put examples in detail. Existing preference rows stay searchable and can still be recalled.

### Note

General context that does not require fields specific to another kind. Choose a specific kind, for example fact, and provide a reason. Existing notes can still be read and edited.

### Status (kind)

A memory kind with no fields. It records the current state of one place: the project, or your own personal or chat place. A newer status supersedes the older ones of that place. In a repository it defaults to project scope. Two saves of one place at the same moment leave one active.

### Handoff

A system-generated continuity record from a session. It can carry unfinished work, next steps, and the latest execution result into a later checkout session. Distillation writes the handoff and keeps source text in detail up to the save limit. The summary leads with the task and the next step, then the open-item count, the last run, a file count and the date, within 240 characters. A delegated Orca worker, whose first prompt starts with `You are working inside Orca, a multi-agent IDE. You are a dispatched worker.`, does not replace it. A Grok child session whose event carries `subagentType` does not replace it either. If Orca changes that text, the session is treated like any other. The mark survives a session end for the same session id. Sweep removes it after seven days. When a handoff replaces one that another session wrote after this session started, it stores a [replaced handoff](#replaced-handoff) and names it in `detail`. The brief does not list handoffs: `memory_search` with `kind: "handoff"` finds them. A session's own checkpoint, an older handoff, and a handoff with the same identity do not. That one stays the one row. A final message can also leave [dead end](#dead-end) lines, `Dead end: what - why`. Those are stored in `dead_ends` and in `detail`. The summary does not include them. [Session handoffs](technical/processing.md#session-handoffs-and-distillation)

### Dead end

A line in the agent's final message, `Dead end: what - why`. Distill stores it in `dead_ends` and in `detail`, capped like next steps. It is not a next step or an open question. The summary leaves it out. The Stop reminder tells the agent the line. [Session handoffs](technical/processing.md#session-handoffs-and-distillation)

### Replaced handoff

The handoff a different session wrote after this session started, when this session's handoff replaces it. The new handoff keeps `replaced_handoff` with that id and task, at most 100 characters, and names it in `detail`. The summary stays the same. This session's own checkpoint, a handoff older than this session, and a handoff with the same identity store no pointer. That one stays the one row. The replaced row stays superseded and opens by id. Handoffs are not versions of each other: each is the record of its own session. Forgetting a handoff hides only that one, and the handoff it replaced is active again. [Session handoffs](technical/processing.md#session-handoffs-and-distillation)

### Evidence

File paths, URLs, or other references that help someone verify a record. The reason explains why the record is worth keeping.

### Detail

Optional long-form content on a memory, up to 8,000 characters. The summary stays short, and extra context goes here. Search returns compact results. Read the full detail with `memory_get` and `detail: true`.

### Alias

An alternate question used to express how someone might look for a memory. Aliases are stored and embedded. Alias vector search is disabled in the shipped retrieval configuration described in [Benchmarks](technical/benchmarks.mdx).

### Link

A typed edge between memories. Cairn uses relations such as `relates`, `causes`, `fixes`, `depends_on`, `supersedes`, and `contradicts` to connect records and preserve history. Consolidation adds a `relates` link when two memories are at least 0.75 similar. Search does not follow that automatic link. The graph and `memory_get` still show it. A `relates` link a person or an agent recorded, and every other relation, still take part in search. Cross-project promotion uses 0.92.

### Related

An optional line on a save reply. It names up to two rules or decisions at a cosine similarity of at least 0.60 and asks you to check that the new memory still agrees. The line is `Related <kind> <id> '<title>': check it still agrees.` A save made from a chat gets none, including one shared into a project. Personal memories that apply only in another project are not related. Other lines come from your non-chat personal memories and the current project. Related does not affect rank.

### Similar memory hint

An optional line on a save reply that names an active memory of the same kind and cohort with a matching claim and a cosine similarity of at least 0.85. The save keeps its own record. Only exact duplicates can raise the proof count. See [Trust and corrections](users/memory/trust.md#corrections-links-and-forgetting).

### Suggest

An optional line on a save reply that offers a personal (not chat) gotcha, fact, or procedure to the Library. It does not affect rank.

## Visibility and access

### Scope

The visibility boundary on a memory: personal, project, or global (the Library). Scope answers who can access a record. A personal memory can also apply only where it was saved. [Projects and scopes](users/memory/scopes.md)

### Personal scope

Visible to the owning account. Save a preference as a rule with personal scope. Put examples in detail. Existing preference memories remain searchable and eligible for recall. A personal memory saved inside a project applies only there, except a rule or a preference, which applies everywhere. A personal memory saved in a chat stays in that chat, whatever its kind. Search and pins still show your own memories from every project. A held note stays out of search. A personal memory tagged to a Hermes chat also has a [chat boundary](#chat-tag).

### Applies here

The flag on a personal memory saved inside a project or chat, so that memory applies only in that place. Rules and preferences do not carry it. Existing preference memories remain searchable and eligible for recall.

### Applies when

Optional paths, command prefixes, and agent ids on a memory. Automatic recall requires every supplied dimension to match the event. A missing fact fails a dimension the memory set. Search and the session brief do not use it.

### Project scope

Visible to members of the associated project and to the person who wrote the record. Archived project records remain available for read-only inspection in the console.

### Global scope

Visible to authenticated accounts on the Cairn server. The Library holds memories an agent saves with global scope. Those saves must pass the [Library guard](#library-guard). New Library entries start as candidates, and the Library is not part of the session brief. The skill library is also shared server-wide.

### Library guard

The check on an agent's Library save, using only that caller's projects. The text must not name a memory or project id, a repo file path, or a distinctive project name or org/repo. Otherwise the server returns 400 `Library entries must not name projects, repo files or memory ids (<reason>); save it with scope project instead.` Promotion checks the text it publishes. Short one-word project names are checked when they follow “project”, “repo” or “repository”, with or without quotes.

### Project

A memory namespace shared by members on a Cairn server. An account with the project ID in `.cairn/project.json` can join. [Project membership](users/memory/scopes.md#init-and-membership)

### About line

A one-line description of a project, at most 240 bytes. Cairn redacts it. Any member can set it with `cairn init --about "..."`, and the last write wins. The project owner can edit it on the project page.

### Test project

A project whose name starts with `E2E `. It shows like any other project until you archive it. Archiving one also forgets its handoffs.

### Checkout

A local copy of a repository. Separate branches or worktrees can carry different handoff context while sharing project memory.

### Archive

A reversible action that hides a project from agent recall or an archived skill from skill search. Archived records remain stored. [Archive and restore](users/memory/scopes.md#archive-and-restore)

### Account

A person's identity on the Cairn server. The first account is the sole administrator, and other people have their own accounts.

### Closed account

An account the administrator has closed. It is refused everywhere until it is opened again, and nothing it owns is deleted. [Closing an account](technical/security.md#closing-an-account)

### Device token

A revocable bearer credential issued from the web console. The CLI, hooks, and integration authenticate as the token's account and use that account's project memberships. [Device tokens](technical/security.md#device-tokens)

### Web session

A cookie-backed sign-in used by people in the console. It authenticates account and device management actions.

### Chat tag

A tag that limits a gateway's chat-scoped personal record to the originating thread and the gateway account's web session. Explicit project records follow project membership. [Hermes chat recall](users/agents/hermes-gateway.md#hermes-chat-recall)

## Trust and record status

### Trust level

A confidence label derived from the record's rank, status, and feedback. [Trust labels](users/memory/trust.md#trust-labels)

### New

A record with candidate rank, such as a distilled candidate note, an unverified group-chat save, or an agent save with a weak title or summary or a likely duplicate. Candidates stay out of the session brief. New Library entries start as candidates.

### Candidate

A stored record awaiting verification. Candidate is a rank, and New is the trust label for a candidate without a stronger warning.

### Normal

The usual trust label for a verified record without enough helpful feedback or repeated saves to qualify as Proven.

### Proven

Trust earned through at least two helpful votes or a proof count of at least three from exact repeat saves. In the brief, proven records come first among preferences and among rules, then the newest. Unpinned rules have their own group after Now.

### Re-learned

A memory saved at least three times. The brief does not list it for that reason alone. Fixes can show a copy-prompt card, "Review a lesson agents keep re-learning", for that memory.

### Doubted

A trust warning shown after a wrong vote or when an active record carries a stale label.

### Stale

A label on an active record, not a separate status. `stale_cause` is `feedback` or `missing`. The label lowers rank. Search keeps the record and names the cause. Feedback sets `feedback` after one wrong vote from the owner or wrong votes from two people. A cited file that is gone sets `missing`.

### Active

The record status for a memory that has not been superseded or forgotten. An active memory can still carry a stale label.

### Superseded

A record replaced by a newer version through a `supersedes` link. Cairn retains the old record and its old text. Saving the same title and summary with a changed reason or detail creates that new version. An exact duplicate does not. A newer status supersedes the older statuses of the same place. Omitting detail on a reason-only correction keeps the stored detail. An empty detail clears it. It stays replaced, also when the newer version is forgotten: briefs, cards and search then leave it out. Its owner can bring it back in the console.

### Contradiction

A `contradicts` link records disagreement with another memory without replacing it.

### Forgotten

A record hidden from normal retrieval by its owner. The row keeps its title and embedding. Age alone does not hide a memory. Forgetting the current version of a chain also keeps its older versions away from agents, until the owner brings one back in the console. A forgotten row stays forgotten. Links stay.

### Held

A note saved or distilled from a recorded automated session, including an Orca worker. Search, automatic recall, and the dashboard leave it out. Choose Held in Memories or open it from the session page. The owner can accept it there, or a normal session can repeat the save with the same identity, reason, detail and links. Either action keeps the ID and makes the note active. A proposed correction takes effect on acceptance if its target still qualifies.

### Feedback

A helpful or wrong vote. Memory votes affect confidence, and skill votes apply to a specific skill version.

### Note on a skill or instruction

The short text an agent leaves with `skill_feedback` when a skill or instruction was wrong. [Notes](users/memory/skills.md#notes)

### Suggestion

A new text for a skill or instruction that an agent proposed and a person has not yet decided on. It does not change what agents read. [Suggested changes](users/memory/skills.md#suggested-changes)

### Muting

Before 0.1.24, a memory shown in three sessions and never fetched was hidden from automatic recall. That rule is gone: a card that says enough needs no fetch. The 0.1.24 migration brings back every memory it had muted. A `wrong` vote still stops automatic cards. [Delivery rules](users/memory/layers.md#delivery-rules-and-budgeting)

### Seen

A count of search hits on a memory. It is separate from used (`fetched`), which counts `memory_get` or an agent save that supersedes the record, and from shown, which counts brief and topic pushes.

## Recall and context

### Recall

Delivery of relevant stored knowledge to an agent. Recall can arrive on the first prompt, or on Grok's first tool result, and again during work. Search is on request. Startup only records the workspace baseline. [Recall layers](users/memory/layers.md)

### Session brief

Opening context supplied to a supported agent. Always gives eligible pins first priority within capacity. Now shows the latest eligible current status with its ID and summary, then preferences. It lists no handoff and no other memory: search finds those. Up to 4,096 bytes of eligible unpinned rules follow Now. Proven records come first in each group, then the newest. MCP shows `{id, title}` entries and hooks show titles. The total ceiling is 5,896 bytes. Older clients keep rules in Now and receive up to 1,800 or 1,200 bytes. Text is cut at a word boundary with `...`. A hidden project list feeds name recall and is not injected. After compaction the host receives the [restored brief](#restored-brief) once.

### Always

Personal and current-project pins, the first part of the brief. They are split evenly between both scopes with spillover and ordered oldest first within each.

### Now

The second part of the brief shows the latest eligible current status with its ID and summary, then one-line titles for preferences. Those one-line titles list proven records first, then the newest. Handoffs, decisions, gotchas, facts and procedures are not in this list. The overflow line counts both Now items and unpinned rules that did not fit.

### Here

Cards delivered when relevant to a file, command, failure, or prompt. A session ledger limits repeat delivery and counts cards against the session budget. A command warning does not block the failure card for that memory. The failure card is once per error. Each memory on a note shows its id after its title. Each of these notes ends with the line `(end of Cairn notes)` inside its byte limit: 900 bytes for a prompt note, 300 for the others. A line break in the memory text becomes a space.

### Search

Explicit search, such as an agent calling `memory_search` or a person running `cairn search`.

### Pin

An owned personal or project memory selected to lead eligible briefs in Always. [Pin management](users/memory/pins.md#pin-management)

### Card

A compact summary that a brief or tool reply can include, or a one-line `{id, title}` in the brief. The memory ID lets an agent fetch the full record.

### Name recall

A card injected when a prompt or a non-Cairn tool result names another of your projects. The card starts with "Cairn project". Each project is shown once, at most 3 times per session, and never in a chat. This cap is separate from the 8-card budget.

### Hybrid retrieval

Search that combines lexical, vector, entity, and link evidence. The relevance gate filters weak matches before the reply is packed into a context budget. [Hybrid recall](technical/retrieval.md#hybrid-recall)

### Lexical match

A match on words or word stems, scored by the full-text search channel.

### Entity

An extracted file, module, symbol, command, test, service, or term that search can match to a record.

### Embedding

A numeric vector used to compare text by meaning. Cairn can calculate embeddings with local MiniLM and store them using PostgreSQL with pgvector.

### Relevance gate

A filter that requires strong enough entity, lexical, or vector evidence before returning a search match.

### Token budget

A limit on how much text is sent back to an agent. Briefs are limited to 5,896 bytes with separate rules space, or to 1,800 or 1,200 bytes for older clients. Contextual cards have a separate session budget. Name recall has its own cap.

## Capture and processing

### Capture

Collection of selected events from an agent session, such as prompts, edits, and tool results. Cairn applies redaction before storing observations. [Hook protocol](technical/hooks/index.md)

### Hook

An integration callback that runs when the agent starts, handles a tool call, receives a prompt, reaches a checkpoint, or ends a session. Host capabilities determine which events are available.

### Observation

A redacted event stored for background processing. Observations have a retention period and are excluded from memory search.

### Distill

Process observations into candidate notes and handoffs at a checkpoint or session end. Source text stays in detail up to the save limit. [Session handoffs and distillation](technical/processing.md#session-handoffs-and-distillation)

### Checkpoint

A lifecycle boundary, such as a stop event or pre-compaction, at which Cairn can queue distillation before the session ends.

### Restored brief

The brief a host receives once after it compacts the chat. It brings back eligible pins, essentials and rules the session already saw. It starts with "Restored after compaction." When the session has observations, a short work card follows: the handoff summary, then up to five project paths (`Files: a, b, +N more`). The card is built from those observations and does not wait for distillation. The label and the card add at most 600 bytes. Always, Now and the rules block keep their budgets. This card is the one thing a restored brief adds to the brief. Grok sends no compact `SessionStart`. `PreCompact` arms this brief, the flag survives the compact process's `SessionEnd`, and the next tool result in that session delivers it once, in the same process or after a resume. [Session handoffs and distillation](technical/processing.md#session-handoffs-and-distillation)

### Job

A persisted background task such as distilling observations, embedding a memory, linking records, or identifying duplicates. [Durable jobs](technical/processing.md#durable-jobs)

### Outbox

A queue on a device that keeps captured events and session ends until the server has them, and retries delivery after failures. Past 256 waiting captures Cairn warns and keeps them. PostgreSQL on the server remains the authoritative store. [Offline outbox](technical/hooks/index.md#outbox)

### Coding gate

The coding-memory bench that CI runs on every change. A neutral first prompt takes the brief, and the hook score is only the next event. Floors, set over all cases, are explicit MRR@5 0.83, recall-all@5 0.83, and weak-empty 0.7778, and hook MRR@5 0.70, recall-all@5 0.67, and weak-empty 0.7778. `unauthorized_shown` must be 0. The floors were reset on purpose when the `real_use` cases joined, and rose with the 0.1.20 fixes. The 0.1.19 cases are also gated on their own at their 0.1.19 values: explicit MRR@5 0.79 and recall-all@5 0.79, hook MRR@5 0.60 and recall-all@5 0.56, weak-empty 0.6667 for both. [Benchmarks](technical/benchmarks.mdx)

## Skills and integrations

### Skill

A reusable Markdown procedure in a shared, versioned library. A person's save of the same name creates a new immutable revision; an agent's makes a [suggestion](#suggestion). [Skills](users/memory/skills.md)

### MCP

Model Context Protocol. Supported agents call Cairn tools through the local `cairn mcp` process, which talks to the Cairn server. [MCP tools](users/reference/mcp.md#tools)

### Provider

The Hermes integration that exposes Cairn as the host's native memory provider, with prompt prefetch and memory and skill tools. [Hermes Agent](users/agents/hermes.md)

### Gateway

A dedicated Hermes profile for messaging platforms. It tracks per-thread sessions and can share records through an explicitly chosen project. [Hermes chat gateway](users/agents/hermes-gateway.md)

### Web console

The browser interface for inspecting memories, projects, sessions, skills, and devices. The administrator also manages accounts and system Fixes here. [Web console](users/web-console.md)

### Fixes

Reviewable actions the console surfaces for an administrator to address certain memory or system issues.
