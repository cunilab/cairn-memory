---
id: CM-DOC-USERS-WEB-CONSOLE
title: "Web console"
status: accepted
description: "Find memories, skills, sessions, jobs, device settings and administrator Fixes."
---

# Web console

Browser interface for inspecting memories, managing projects and devices, reviewing audit logs, and applying fixes.

The [glossary](../glossary.md#web-console) defines the records and tools you see in the console.

## Navigate the console

| Section | Purpose |
| --- | --- |
| **Overview** | What needs attention, memory health, and recent usage. |
| **Memories** | Exact phrase search by default, with a Related mode. Tabs sit above search. All and Pinned tabs, row pins, and a scope badge on each row. |
| **Projects** | Project rows, then a project overview, memories, sessions, and settings. **Connect a repository** is a header button. |
| **Skills** | Library, Suggestions, and Archived. **New skill** is a header button. This Library is shared skills, not global memories. |
| **Activity** | System events, account audit, and background jobs. System events use the same pager as the other lists. |
| **Relationships** | Desktop graph and a relationship list. Phones use the list. |
| **Fixes** | Admin queue grouped by who can act next. Open from Overview or the admin section. History uses the same pager. |
| **Settings** | Your account (devices, profile, data) and administration (accounts, agent instructions). |

On Memories, exact phrase search matches one field and highlights the phrase. Pinned shows personal and project quotas (3 and 4). Every list uses the same numbered pager, with 25, 50, or 100 rows, except the grouped first view of Memories, which has none. Phones show `2 / 5`. Row links share one look. The list does not append with Load more.

On Overview, **Tokens delivered** has its own date range. **Memory use · 30 days** stays on the last 30 days. **Durable memories never used** is a separate lifetime count. It opens the list of those memories, and says how many of them were shown to your agents. The list has the same number when no other filter is set.

The Memories page starts with up to five per [scope](../glossary.md#scope), in the current order (newest first): Personal, Project and Global, each with who can read it. **Show all** or a scope button lists one scope. When only one scope has memories, and with any filter or search, the page is one numbered list.

Each row has counts about two groups of people, such as `Shown 7×, used 2× · opened 3×`:

- **Shown** and **used** are yours. Shown is how often Cairn showed the memory to your agents by itself. Used is what your agents did with it after that: they opened it, replaced it or voted on it, or the error it was shown for did not come back. That last one is a guess, not proof. An open or a helpful vote in a later session counts too, so used can be higher than shown.
- **Opened** is everyone's: how often the agents of all who can read the memory opened or replaced it.

One open can count in both, so do not add them. A part that is zero is left out, and a row with nothing says `Never used`, or `Shown 8× · never used`. A memory can also help without being opened, so "never used" is not a reason to remove it.

The **Use** filter and the Overview number follow the same rule: used means opened by anyone, or an automatic card used in your sessions. The filter lists used memories, durable ones never used, and those shown but never used.

The Overview health card ends with one report line, `Not pushed automatically: N new (wait for a helpful vote), N muted (always 0 from 0.1.24), N still live with a wrong vote.` It counts active memories you can see that are not stale, because automatic recall skips them. The line is a report: the console has no curation screen. A memory in two groups counts in each. An owner's own wrong vote withdraws the memory from this count immediately by marking it stale.

- **New**: a [new](../glossary.md#new) memory (rank candidate). It leaves the group with a helpful vote, an exact repeat save with no weak-title hint, or a correction that supersedes it. A `memory_get` also promotes a note the system distilled.
- **Muted**: always empty from 0.1.24, which no longer mutes a memory that nobody fetched ([Recall layers](memory/layers.md#automatic-recall)).
- **Voted wrong**: one wrong vote that has not made the memory [stale](../glossary.md#stale). It leaves the group when the voter changes the vote to helpful, or a correction supersedes the memory. Wrong votes from two people, or one from the owner, make it stale, and the stale part of the line above counts it instead.

Beside the scope badge, a row names the project, or `only in <project>` for a personal memory that applies in one place. The status filter lists Active, Stale (label), Superseded, and Held. An administrator also sees Forgotten. The default Memories list and its search box leave out a [held](../glossary.md#held) note. Choosing Held shows those notes. Every held note matches New in the trust filter. After acceptance, the trust filter uses the active note’s rank and usage. Open a note you own and select **Accept held note** to make it active. A proposed correction also updates the previous version if you still have access and it is still current. The memory sheet shows usage as "seen in search". The memory list and sheet show lifecycle and trust side by side, with separate pin, stale and mute markers. A held note stays out of Relationships and the overview counts. The session page still lists it, and that row shows a Held badge.

The account audit shows names for visible subjects, with a button to copy the subject ID. Long subject names wrap. If the subject is gone or inaccessible, the row shows its ID. On phones, the Activity tabs wrap and the subject and acting device appear below the action.

Background jobs show attempts beside the status on phones, including rows with no saved error text.

Project Overview shows the five newest sessions with activity. The Sessions tab shows up to 50 from the last 30 days. Both hide brief-only sessions by default. Select **Show sessions with no activity** to include them. Their rows and session pages say **No activity**, and the summary says which sessions it counts. **Linked outputs** counts the distinct records saved or distilled by that person in that exact session and visible to you on the session page. A linked handoff counts once. Zero means there are no visible links. Older servers show **New records in this time window** instead. On phones the count appears with the branch, and the handoff column includes a separate reason when one is available.

Project owners edit the project session instruction on the project page. The hook supplies the full instruction with the session brief. Grok receives it with its first tool result. The marked block in an agent file is the pointer line.

A memory sheet with no detail says "No detail". The summary stays short. Extra context goes in detail. Administrators add or edit that text from **Rewrite memory** (up to 8,000 characters). Saving a rewrite, including a detail-only edit, stores a new version. An empty detail clears it on that version. The previous version keeps the detail it had. An older version of a memory you forgot has **Bring this version back**, which makes it current again. **Forget memory** asks `Forget '<title>'? Agents and search will no longer see it or its older versions. Cairn keeps the record as history.` The title stays "Forget this memory?" and the button stays "Forget memory". A replaced handoff names the old task and links its id. That link opens the replaced handoff in the same sheet.

The owner uses **Edit about** on the project page. `about` is one line, at most 240 bytes, and Cairn redacts it. A name that starts with `E2E ` marks a test project. It shows like any other project until you archive it. Archiving a test project says that its handoffs are forgotten.

Skill history says "by you" or "by another person".

The Skills list uses the same [search as agents](memory/skills.md). A plain search with no full match can show skills that match at least half of the distinct search words. The Archived list searches archived skills.

## Notes and suggestions

A skill's sheet, each instruction editor and an F14 fix show the same panel: the notes, newest first, and the suggested changes. A suggestion shows the text before and after, its change note, the notes behind it, who suggested it and the size in bytes and about how many tokens. **Accept** publishes it. **Refuse** stores nothing but the decision. Both take an optional reason. An outdated suggestion is compared with the current text, and the panel says so. A skill with a suggestion is marked **Suggested change** in the list. The buttons that publish show only to those who may use them; others read who decides. Who that is: [Skills](memory/skills.md#suggested-changes).

## Accounts

Administrators manage accounts under **Settings → Accounts**. The list shows each account as **Active** or **Closed**. The menu of a row holds **Reset password**, **Transfer project ownership**, and **Close account** or **Open again**. A closed account is not offered a project transfer. Closing and opening ask first and say what changes. The administrator account cannot be closed. Registering the email of a closed account says that it exists and is closed. See [Closing an account](../technical/security.md#closing-an-account).

## Fixes

The **Fixes** panel highlights detected issues. It uses the shared filters, loading, error, and time components.

```mermaid
flowchart TD
  accTitle: Fix from detection to a result
  accDescr: A detector opens a pending fix. Apply queues a device fix, or finishes a server fix. The device then reports done or failed. Ignore is available while the fix is pending, queued, or failed. Apply marks it resolved when the problem is already gone.
  D[Detector] --> P[Pending]
  P -->|device apply| Q[Queued]
  P -->|server apply| SD[Done]
  P -->|server error| FL[Failed]
  P -->|ignore| IG[Ignored]
  P -->|already gone| RS[Resolved]
  Q -->|device succeeds| SD
  Q -->|device fails| FL
  Q -->|ignore| IG
  FL -->|device apply| Q
  FL -->|server apply works| SD
  FL -->|ignore| IG
```

- **Apply or ignore**: Administrators can apply fixes directly or dismiss false positives.
- **Device fixes**: Apply locally via `cairn fixes apply [id]`, `cairn doctor`, or `cairn init`.
- **Issue titles**:
  - **F1**: Review a project with no saves
  - **F2**: Review a stale memory
  - **F3**: Review a memory whose files are gone
  - **F4**: Reconnect a device
  - **F5**: Update an agent
  - **F6**: Review project membership
  - **F7**: Review a merged memory
  - **F8**: Review search setup
  - **F9**: Review possible secret exposure
  - **F10**: Review a noisy project
  - **F11**: Review a repeated phrase
  - **F12**: Review an unused memory
  - **F13**: Review a lesson agents keep re-learning
  - **F14**: Fix a skill or instruction marked wrong

F13 is a copy-prompt card for a memory saved 3 or more times. Only exact duplicates can raise a memory's proof count. See [Trust and corrections](memory/trust.md).

F14 appears after the nightly pass when two sessions left a `wrong` note on the current text of a skill or instruction. **Copy prompt** gives an agent the notes as data, what a person last refused for that text, the text's name and limit, and asks for the smallest change as a suggestion. While a suggestion for the current text is waiting, the fix says so instead of offering the prompt again. A fix whose text has moved offers no prompt. The fix closes by itself when a new version is accepted or saved. **Ignore** works as for other fixes. Like the rest of this page, F14 is for the administrator.

See [Accounts and authentication](../technical/security.md) and [Trust and corrections](memory/trust.md).
