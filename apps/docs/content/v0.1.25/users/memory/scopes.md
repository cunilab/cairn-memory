---
id: CM-REF-003
title: "Projects and memory scopes"
status: draft
description: "Understand visibility, membership, and what happens when you archive or restore a project."
---

# Projects and memory scopes

A memory’s [scope](../../glossary.md#scope) determines who can see it.

## Memory scopes and record

- **[Personal](../../glossary.md#personal-scope)**: Visible only to the creating account. Save a preference as a rule with personal scope. Put examples in detail. Existing preference memories remain searchable and eligible for recall. Preferences and notes default to personal scope. A personal memory saved inside a project applies only there by default ([applies here](../../glossary.md#applies-here)). Personal rules and preferences saved in a coding checkout can carry across coding projects. Every personal memory saved in a Hermes chat stays in that chat for agent recall, including rules and preferences. Search and pins still show your own memories from every project. A held note stays out of search.
- **[Project](../../glossary.md#project-scope)**: Visible to members of the project, and to the person who wrote the memory. Decisions, rules, gotchas, facts, procedures, and status default to project scope in a repository when you belong to the project.
- **Chat**: A Hermes chat can store personal memories tagged to that thread. Only that chat and the gateway account’s web session can read them. See [Hermes chat recall](../agents/hermes-gateway.md#hermes-chat-recall).
- **[Global](../../glossary.md#global-scope) (the Library)**: Visible to authenticated accounts on the server. An agent save to global must pass the [Library guard](../../glossary.md#library-guard). The guard checks the title, summary, reason, detail, fields, evidence, and aliases. The text must not name a memory or project id, a repo file path, or a distinctive project name or org/repo. Otherwise the server returns 400 `Library entries must not name projects, repo files or memory ids (<reason>); save it with scope project instead.` A Library entry keeps no repository, branch, worktree, or commit. The check uses only the caller’s own projects. Promotion checks the text it publishes. Short one-word project names are checked when they follow “project”, “repo” or “repository”, with or without quotes. New Library entries start as candidates. The Library is not part of the session brief. Shared skills are a separate library.
- **Retention**: Memories never expire by age. Forgotten memories are hidden from normal retrieval, and the row keeps its title and embedding. A stale label sits on an active memory and lowers its rank. Superseded memories stay searchable, with the superseded status and a lower rank, except those under a forgotten newer version: your agents no longer see them. A [held](../../glossary.md#held) note from a recorded automated session stays out of search and the brief until a normal session saves it or its owner accepts it.

See [CLI and MCP](../reference/mcp.md) for tool interfaces.

## Init and membership

```mermaid
flowchart TD
  accTitle: Owner, members, and visibility
  accDescr: The owner registers the project. A person with the project id joins. The owner can archive it or transfer it to an active member. Personal memory stays with one account. Project memory stays with members. The Library is for every signed-in account.
  OWN[Owner runs cairn init] --> FILE[.cairn/project.json]
  FILE --> JOIN[Member joins with the project id]
  JOIN --> TEAM[Project memories]
  OWN --> ARC[Archive]
  ARC --> RO[Read-only in the console]
  ARC --> HIDE[Hidden from agent recall]
  OWN --> XFER[Transfer to an active member]
  YOU[Personal] --> ONE[That account only]
  LIB[Library] --> ALL[Every signed-in account]
```

Initialize a project directory and commit `.cairn/project.json`:

```sh
cairn init "Project name"
cairn init --about "One-line description"
```

- **Project ID is authority**: Anyone possessing the committed project ID can join and access project memories. A Git remote alone does not grant membership.
- **About**: [`about`](../../glossary.md#about-line) is one line, at most 240 bytes, and Cairn redacts it. Any member can set it with `cairn init --about "..."`, and the last write wins. The owner can use Edit about on the project page.
- **Test projects**: A name that starts with `E2E ` marks a [test project](../../glossary.md#test-project). It shows like any other project until you archive it. Archiving one also forgets its handoffs.
- **Single-remote attachment**: A checkout lacking a `.cairn/project.json` file automatically attaches if its Git remote matches exactly one existing project membership for that user. Zero or multiple matching memberships default to personal scope.
- **Renaming**: Project owners rename projects in the web console. Teammates update their local file by re-running `cairn init`.
- **Ownership transfer**: Owners can transfer project ownership to any active member via the web console.

A project note saved from a group chat stays a candidate until it gets a helpful vote. Cairn records the chat kind when a note is saved, even when the same device token is used for coding. Older project candidates stay hidden from automatic recall if Cairn cannot establish how they were saved.

## Archive and restore

Project owners and administrators can archive inactive repositories from the project page:

- **What happens on archive**:
  - Project memories are hidden from agent retrieval, briefings, and topic notes.
  - Members can still view records in read-only mode under **Projects → Archived**.
  - Memory IDs, links, history, and memberships are completely preserved.
  - A test project’s handoffs are forgotten and do not come back on restore.
- **Restore**:
  - Click **Restore** under **Projects → Archived** to immediately re-enable agent search and resume queued processing.
