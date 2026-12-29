---
id: CM-DOC-TECHNICAL-HTTP-API
title: "Server HTTP API"
status: accepted
description: "Server paths, authentication, JSON requests and responses for agents and console clients."
---

# Server HTTP API

Comprehensive REST API endpoint reference, authentication requirements, JSON payloads, and response status codes.

The Cairn server listens on port `3111` by default. All endpoints are prefixed with `/cairn-memory`.

## Authentication and errors

Supply credentials in the `Authorization: Bearer <TOKEN>` header.

| Auth level | Credential required | Usage |
| --- | --- | --- |
| **Public** | None | Health checks, bootstrap, and initial login |
| **Device** | Device token | Agent CLI, hooks, and MCP tools |
| **Web** | Web session token | Web console browser sessions |
| **Admin** | Administrator web session | User administration, audit logs, and Fixes |
| **Either** | Device token or web session | Shared lookups (e.g. `/auth/me`) |

### Standard error format

```json
{"error": "Description of error", "code": "error_code"}
```

- `400`: `validation` (invalid parameters) or `quality` (insufficient title/reason length). A wrong `fields` shape is `validation`, and the `error` text names the kind and the allowed keys. Examples: `fields for decision: alternatives must be a list of texts, like ["first", "second"]. Decision fields: context (text), alternatives (list of texts), consequences (text).` and `fields for fact: "analyst" is not a fact field. Fact fields: source (text). Put anything else in detail.` A global save that fails the Library guard is `validation` with `error` `Library entries must not name projects, repo files or memory ids (<reason>); save it with scope project instead.`
- `401`: `unauthorized` (device token invalid), `ordered_writer_required` (`observe` or `session/end` for a device or session that sends [ordered events](#ordered-hook-events)), `account_closed` (a device token of a [closed account](security.md#closing-an-account)) or `session_required` (missing or ended web session)
- `403`: `forbidden` (permission or membership denied)
- `404`: `not_found` (record does not exist or inaccessible)
- `409`: `conflict` (state collision or duplicate constraint) or `ordered_session_conflict` (an ordered request that is not the session's current writer)
- `500`: `internal` (database or server failure)

## Health and credentials

| Endpoint | Method | Auth | Parameters | Description |
| --- | --- | --- | --- | --- |
| `/livez` | GET | Public | None | Process liveness check |
| `/health` | GET | Public | None | System status, storage, and semantic search health |
| `/auth/bootstrap` | POST | Public | `email`, `password` | Register initial administrator account |
| `/auth/login` | POST | Public | `email`, `password` | Create new web session |
| `/auth/logout` | POST | Web | None | Revoke active session (204) |
| `/auth/me` | GET | Either | None | Get current account details |
| `/auth/register` | POST | Admin | `email`, `password` | Create a user account. 409 when the email belongs to a closed account |
| `/auth/accounts` | GET | Admin | None | List accounts. `status` is `active` or `disabled` (closed) |
| `/auth/accounts/{person_id}/close` | POST | Admin | None | [Close an account](security.md#closing-an-account) and end its web sessions. Returns the account. Closing twice is no error. 403 for the administrator account, 404 for an unknown one |
| `/auth/accounts/{person_id}/open` | POST | Admin | `disconnect_devices` (boolean) | Open it again. `true` also removes all its devices, even when the account is already open. Returns the account |
| `/auth/audit` | GET | Web | `limit?`, `before?`, `kinds?`, `offset?`, `total?`, `q?`, `q_actions?` | Retrieve audit events (admins see all); `total=true` adds an `x-total-count` header |
| `/devices` | GET | Web | None | List user devices |
| `/devices/register` | POST | Web | `name`, `device_id?` | Create device and receive bearer token |
| `/devices/revoke` | POST | Web | `device_id` | Revoke device access |
| `/device/fixes` | GET | Device | None | Fetch pending automated fixes for device |

## Memory and retrieval

| Endpoint | Method | Auth | Parameters | Description |
| --- | --- | --- | --- | --- |
| `/search` | POST | Device | `query`, `kind?`, `limit?`, `context?`, `recorded_from?`, `recorded_to?`, `branch?`, `version?`, `projects?` (at most 5 project IDs; a name is refused as not a member). `debug`, `vote_coeff`, and `proof_coeff` change this response only when `debug` is true, the server was started with `CAIRN_DEBUG_SCORES=1`, and at least one coefficient is set. Otherwise the coefficients stay 0.05 and 0.02. The agent schema does not advertise them. | Hybrid search across accessible memories |
| `/get` | POST | Device | `ids`, `detail?`, `field?`, `timeline?` | Fetch up to 10 records. `detail: true` includes up to 8,000 characters of detail per accessible record. `field` and `timeline` each require one ID. |
| `/remember` | POST | Device | `kind`, `title`, `summary`, `reason`, `detail?`, `fields?`, `evidence?`, `applies_when?` (paths, commands, agents; 1 to 8 strings, each at most 128 bytes; object at most 2048 bytes), `hold?` (boolean; see below) | Save or update a memory. Extra context goes in `detail` (up to 8,000 characters). Global scope must pass the Library guard. A save from a session with the stored automation mark returns `held` with a reason. `hold: true` on a save, or on one item of `items`, holds it the same way (same reason, receipts, acceptance and correction rules) when the server has no automation mark for the session yet. It can only make a save stricter: absent or `false` keeps the session's rule, and nothing un-holds a save. Cairn's own client sets it from local evidence that the session is automated, and only for a server at 0.1.20 or later; a 0.1.19 server rejects the unknown field. The tool schema does not offer it, and the client drops any `hold` a model writes. A normal save accepts a held note only when its identity, reason, detail and deferred links match. A mismatched held duplicate returns `held` with acceptance guidance. |
| `/memories/{id}/accept` | POST | Web | None | The owner can activate a held note. Pending corrections are revalidated and applied in the same transaction. |
| `/memories/{id}/restore` | POST | Web | None | The owner makes an older version current again after forgetting the newer one. Any older version that was current is replaced again, and the audit log records it. 404 when the memory is not yours. 409 when it cannot come back: no forgotten version stands above it, it is already current, a current version stands above or beside it, it is a status and its place already has another current status, a version it would change is not yours, a version above it is another person's and not a memory of a project you belong to, or you are not a member of its project. These share one general message. An archived project answers 409 with its own message, which names the project. A handoff cannot be restored: forgetting the newer one already makes it active again |
| `/feedback` | POST | Device | `id`, `vote` (`helpful` \| `wrong`) | Adjust confidence rating |
| `/forget` | POST | Device | `id` | Hide an owned memory from normal retrieval. The row keeps its title and embedding. Versions it replaced stay replaced |

## Ordered hook events

The hook sends captures and session ends through the `hook-writer/*` and `hook-events*` routes. The [ordered hook protocol](hooks/index.md#ordered-hook-protocol) lists each route and its request.

## Rule updates

| Endpoint | Method | Auth | Parameters | Description |
| --- | --- | --- | --- | --- |
| `/session/new-rules` | POST | Device | `session_id`, `context` | Rules the conversation has not seen, as `text` of at most 300 bytes. They count as shown when the server answers. |
| `/session/rule-cards` | POST | Device | `session_id`, `context` | The same block with `receipts`, one ID per card. The cards are reserved, not yet shown. |
| `/session/rule-cards/ack` | POST | Device | `session_id`, `context`, `receipts` (1 to 20 IDs) | Counts the printed cards once. Returns `receipts`, each with `id` and `status`. |

Both polls pick from the same rules: active rules the person can see in the session's scope, created or given a new title or summary after the session's cursor, plus those whose card the session had cancelled and never confirmed. They share the eight-entry session budget, and `text` is empty when nothing is due or the server cannot answer within 400 ms.

A confirmed poll reserves at most two cards, and a session has one outstanding update: until its cards are acknowledged or cancelled, another poll returns the same cards under the same receipt IDs, to any device of the person. A reservation does not expire when the session ends or is swept. The server cancels it when the session moves to another project, the person leaves its project, the memory stops being visible or the rule's text changes. A cancelled card is kept out of briefs, recall and use counts in the project, chat and thread it was offered in until that rule text is delivered there, by either poll. A reserved card that a server before 0.1.22 showed after a rollback becomes `confirmed` and is not counted again.

`ack` answers a device the card was offered to, or one that replaced such a device through `hook-writer/take-over` with the `session_id`, or through `hook-writer/rebind`. The status is `confirmed` or `cancelled` and never changes, so a repeated or late acknowledgement is safe. Receipts the caller may not act on are left out of the reply. When none may be acted on, the reply is `403` `forbidden`. A poll also gets `403` when its chat or thread is not the session's, or when its `context` leads to another project than the session's or names a `project_id` the person cannot use. A `context` that names no `project_id` and leads to no project, such as a folder outside a repository, is served for the session's project, to a member of it as always. No `403` reply holds rule text or receipts.

A server that has these routes says `"rule_cards": true` in `hook-writer/discover` and in a brief reply for a request with a `session_id`. The 0.1.22 hook uses them once its device sends in order ([hooks](hooks/index.md#injection-budget)).

## Skills

| Endpoint | Method | Auth | Parameters | Description |
| --- | --- | --- | --- | --- |
| `/skills/search` | POST | Device | `query`, `limit?`, `offset?` | Search global skill library |
| `/skills/get` | POST | Device | `name_or_id`, `version?` | Retrieve full skill revision |
| `/skills/save` | POST | Device or Web | `name`, `title?`, `description?`, `body`, `change_note`, `version?`, `session_id?`, `context?` | A web session publishes; over an existing skill only as a server admin or its creator (403), and a `version` it sends must still be current. A device creates a new skill, and for an existing skill or an `instruction:` name stores a suggestion |
| `/skills/feedback` | POST | Device or Web | `name_or_id`, `version?`, `vote`, `note?`, `session_id?`, `context?` | Vote on a skill and keep the note, or leave a note on an instruction |
| `/text-review` | GET | Web | `name`, `project_id?` | Notes, suggestions and, for an instruction, earlier texts that this account may read. A project the account cannot read answers 404 |
| `/suggestions/{id}/accept` | POST | Web | `reason?` | Publish a suggestion. 403 unless the account decides on that text; 409 when it is outdated or already decided |
| `/suggestions/{id}/refuse` | POST | Web | `reason?` | Refuse a suggestion. 403 unless the account decides on that text; 409 when it is already decided |

`/text-review` marks a closed account with `author_closed` on a note or suggestion, and `changed_by_closed` on an instruction revision. A reader who cannot see a suggestion's author gets `author: null` and `author_closed: false`.

A write of a text that moved answers 409 with code `text_changed` and stores nothing. That covers a save or rollback with an old version, an outdated accept, and a suggestion of an agent that sends a `session_id` without the current version. A suggestion of a client that sends neither is stored with `base_known` false, which means unknown; its `base_version` is the version it arrived at, and the audit entry of its decision says `base_known` false too. A console save names the version it shows: `version` on `/skills/save`, `current_version` on `/skills/{id}/rollback` (whose `version` is the one to bring back), and `versions` (`{"session"?, "stop"?, "chat"?}`) on the agent-instruction writes. `GET` and `POST` of agent instructions give each field its `version`. Without one, the write works as before.

`context` is `{"project_id": ...}`, the project of the calling folder. An `instruction:` target from a device needs `session_id`; without it the answer is 400 and says to update Cairn. The [rules](../users/memory/skills.md#notes) say who reads a note and who decides.

## Projects

| Endpoint | Method | Auth | Parameters | Description |
| --- | --- | --- | --- | --- |
| `/projects` | GET | Web | None | List accessible projects |
| `/projects/init` | POST | Device | `name`, `project_id?`, `about?` | Initialize or register a project. `about` is `cairn init --about`: any member, last write wins, at most 240 bytes, redacted |
| `/projects/{id}` | GET | Web | None | Fetch project details, members and sessions, including `about` and `is_test` |
| `/projects/{id}/sessions` | GET | Web | `days?`, `limit?`, `include_no_activity?` | List project sessions. Rows include `no_activity`. Set `include_no_activity=false` to omit brief-only sessions. |
| `/projects/{id}/about` | POST | Web | `about` | Set the one-line about text. A project member's write is stored and the last write wins. The project page shows Edit about to the owner |
| `/projects/{id}/ownership` | POST | Web | `personId` | The owner or admin transfers the project to an active member. A closed member returns 409; only the administrator is told that the account is closed |
| `/projects/{id}/archive` | POST | Web | None | Archive project (pauses agent recall). Archiving a test project forgets its handoffs |
| `/projects/{id}/restore` | POST | Web | None | Restore archived project |

## Administration

| Endpoint | Method | Auth | Parameters | Description |
| --- | --- | --- | --- | --- |
| `/admin/fixes` | GET | Admin | `group?`, `status?`, `detector?`, `offset?`, `limit?` | Fix list. `group=history` with `offset` pages the history. `limit` is 1–100 and defaults to 25. The response sets `x-total-count`. F13 is "Review a lesson agents keep re-learning", a copy-prompt card for a memory saved 3 or more times. F14 is "Fix a skill or instruction marked wrong", a copy-prompt card with `subject_name`. |

See [Deployment layout](deployment.md) and [Authentication](security.md).
