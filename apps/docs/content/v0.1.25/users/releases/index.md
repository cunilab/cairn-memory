---
id: CM-DOC-USERS-RELEASES-INDEX
title: "Release notes"
status: accepted
description: "Compatibility, migrations and upgrade notes for each version."
---

# Release notes

Version history, breaking changes, database migrations, and upgrade instructions for Cairn Memory releases.

| Version | Key changes | Upgrade check |
| --- | --- | --- |
| [0.1.25](0.1.25.md) | Shorter session start, one memory after a message, forgotten memories keep their older versions away, memories grouped by scope, how often each one was shown, used and opened, the never-used number opens its list, notes and suggested changes for skills and instructions that a person accepts or refuses, close and reopen an account, find pieces of code names | Additive migrations 0046 and 0048. Closing accounts needs no migration. Upgrade the server, then the web console, then each device. |
| [0.1.24](0.1.24.md) | Prompt recall matches task prompts and facts, whole answers, no muting, cards return after compaction, search shows the current version, Indonesian word forms | Migration 0045, additive. Back up, then server, web console, then clients. |
| [0.1.23](0.1.23.md) | Hooks run on Windows in Claude Code, Codex, Grok Build and Antigravity, `cairn doctor` names Windows hooks that cannot run, dependency updates | No migration. Run `cairn update` on each device. On Windows, trust the changed hooks once in Codex. |
| [0.1.22](0.1.22.md) | Captured work is saved on the device first and sent in order, rule cards count once printed, `cairn setup` lists your agents, Cairn tokens are hidden | Migrations 0041–0044, additive. Back up, then server, web console, then clients. |
| [0.1.21](0.1.21.md) | Worker saves and held notes | Back up, then upgrade the server, web console and clients. |
| [0.1.20](0.1.20.md) | Prompt recall scores each sentence, agent notes are hidden only when their shown text is weak, the save reply says when a note is not shown, pushed notes show their memory id, a one-time re-check un-hides old notes, new coding bench cases | No migration. Back up, then server, web console, then clients. The first server start re-checks hidden agent notes once. |
| [0.1.19](0.1.19.md) | File topics show the opened file first, and opening that file still shows a muted note | No migration. Upgrade the server, then the web console, then the clients. |
| [0.1.18](0.1.18.md) | Grok restores the brief after a headless compact, a named project becomes a card, a failed command still shows its gotcha, a worker mark lasts seven days, first-prompt instructions are not corrections | No migration. Server and clients work with 0.1.17 both ways. Back up, then server, web console, then clients. |
| [0.1.17](0.1.17.md) | applies_when, no new agent preference or note, stale as a label, brief on the first prompt, handoffs, restored brief after compaction, held notes, forget keeps the chain | Migrations 0034, 0035, and 0036; stop 0.1.16 server writers first; server, then web, then clients. |
| [0.1.16](0.1.16.md) | Smaller session brief, similar-memory save hints, status kind, project about and test projects, teaching field errors, consistent console paging | Migrations 0029–0033; upgrade the server first, then web and clients. |
| [0.1.15](0.1.15.md) | Console pagination and exact totals, audit text filter, clear Hermes argument errors | Client works with a 0.1.14 server. Upgrade web and server together; no database migrations. |
| [0.1.14](0.1.14.md) | Hermes CLI and chats get Cairn instructions in the system prompt | Client works with a 0.1.13 server. Restart Hermes and send `/new`. |
| [0.1.13](0.1.13.md) | Hermes chats are guided to use Cairn tools and skills directly | Client works with a 0.1.12 server; no database changes. |
| [0.1.12](0.1.12.md) | Hermes gateway tools, improved agent handoffs and recall, larger memory text limits | Migrations 0026–0028; upgrade server and clients together. |
| [0.1.11](0.1.11.md) | Hermes memory provider, profile cleanup on removal, Dependabot resolution | Requires Hermes ≥ v2026.4.23; refresh each active profile. |
| [0.1.10](0.1.10.md) | Layered recall (L0–L3), memory trust, pins, global skill library, Claude import | 11 startup migrations; refresh client hooks and instructions. |
| [0.1.9](0.1.9.md) | Project handoffs, non-Git init, Stop reminder notes, automated Fixes, aliases | 9 startup migrations; run `cairn setup <agent>` after update. |
| [0.1.8](0.1.8.md) | Stale cause explanations (`feedback` vs `missing`), dot-directory path fix | No migrations; client and server update together. |
| [0.1.7](0.1.7.md) | Absolute ranking scores, duplicate deduplication, cleaner handoffs | No migrations; client and server update together. |
| [0.1.6](0.1.6.md) | Rust hooks, 5 MCP tools, local MiniLM embeddings, new web console | **Fresh database required**; breaking schema change from 0.1.5. |

[Upgrade guide](../upgrade.md) · [GitHub release assets](https://github.com/cunilab/cairn-memory/releases)
