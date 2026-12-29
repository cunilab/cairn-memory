---
id: CM-REF-005
title: "Accounts and authentication"
status: draft
description: "Account and device credentials, project visibility and data handling."
---

# Accounts and authentication

## Accounts and sessions

- **Bootstrap**: The first registered account becomes the sole administrator. Open signups are disabled.
- **Humans**: Web console users authenticate via cookie-backed sessions. Passwords are hashed with Argon2. Resetting a password revokes active web sessions without invalidating device tokens.
- **Console mutations**: For requests other than GET and HEAD, the console compares any `Origin` header with its normalized public origin, including scheme and port. Behind a reverse proxy it uses the forwarded scheme and host. Any `Sec-Fetch-Site` header must be `same-origin`. The console returns 403 `cross_origin` if a check fails. Login and logout use this rule too. Scripts and curl can omit both headers.
- **Role separation**: Account administration, audit viewing, and Fixes management require an administrator session.

## Closing an account

The administrator can close an account and open it again under **Settings → Accounts**. Both need an admin web session; a device token cannot do it.

- **Stops at once**: sign-in, web sessions, and every device of the account: hooks, MCP and background uploads. Signing in to a closed account gets the same answer as a wrong password.
- **Stays**: memories, projects, skills, votes, notes, sessions and audit entries. What the account shared stays readable for others. Personal memories stay private, also from the administrator. Work the server already received is still finished.
- Hooks show at most one short line per session when the account is closed. `cairn setup`, `cairn doctor` and MCP tool errors also say when the account is closed. Captures wait on the device and are sent after reopening. Hook recall can take up to five minutes to resume.
- The person signs in with their current password. Connected devices work again by themselves, and a removed device stays removed. If a device was lost or stolen, tick **Disconnect all devices of this account**. Each computer must then be connected again.
- Other members keep their access to a project whose owner is closed. Only the owner can rename it. The administrator can transfer ownership to an active member. An owner who is not the administrator is not told that a member's account is closed.
- **Limits**: the administrator account cannot be closed. A password reset does not open a closed account.

## Device tokens

- **Agents**: Coding agents authenticate via [device tokens](../glossary.md#device-token) generated under **Settings → Devices**.
- **Scope**: Device tokens have read/write access to memories and skills according to the owning user's project memberships.
- **Restricted surface**: Device tokens cannot manage accounts, create devices, or view account-wide audit logs. They cannot accept or refuse a suggested text, or change a published skill.
- **Notes and suggestions**: They are text from agents. The console shows them as plain text, with no HTML and no links, and the fix prompt marks them as data. Secrets are redacted as for memories. An account that cannot read a project learns nothing about its instructions' notes or suggestions, not even a count.
- **Revocation**: Revoking a device immediately invalidates its bearer credential.
- **Save attribution record**: `hook-state` holds the worker record (empty files named by a hash of the host and session ID), a liveness file for each running Claude Code worker (named by hashes of the server URL and the session) and call links (named by a hash of the tool-use ID, holding the session ID), with no prompt text, paths or content. None has the credential in it, so a token rotation keeps them; liveness is per device and server, not per account. A local process can rewrite `claude-call/<key>` to name a different session and make a worker's save follow ordinary rules. Tampering with the local files is outside the threat model. A process that can write this folder can already read the device token and save ordinary notes. The `hold` flag on a save can only make it stricter, and only the client sets it.
- **Save provenance**: The device's Cairn client reports the recorded agent and chat kind. A device token holder could report either value and already has permission to save ordinary notes, so provenance adds no new trust.

## Admin API

Administrative endpoints under `/cairn-memory/admin/` require an active administrator web session:

- **`GET /fixes`**: Lists open and resolved system issues. F13, "Review a lesson agents keep re-learning", is a copy-prompt card for a memory saved 3 or more times.
- **`POST /fixes/{id}/apply`**: Applies automated fixes (fingerprint validation protects against stale state).
- **`GET /searches`**: Returns redacted recent query logs.
- **`POST /memories/{id}/rewrite`**: An administrator rewrite creates a new version. The old text stays on the superseded record, and that record stays readable. Rewrite is versioning, not erasure. A leaked secret must also be rotated.

## Privacy and data

- **Secret redaction**: Pre-storage redaction automatically masks API keys, bearer tokens, private keys, and passwords.
- **Audit trail**: Account creation, closing and opening an account, project joins, ownership transfers, and memory rewrites produce permanent audit events.
- **File declarations**: Concurrent changes to a checkout, whether to the final file or an ancestor, are out of scope because they require local write access as the same user, who can already read those files.
- **Scope isolation**: Personal memories belong strictly to the owner; project memories can be read by members of the project (joined through `.cairn/project.json`) and by the person who wrote them.
- **Applies here**: A personal memory saved in a project applies only there by default. Personal rules and preferences saved in a coding checkout can carry across coding projects. Agent retrieval checks the chat tag separately from `applies_here`. Every personal memory saved in a Hermes chat stays in that chat for agent recall, including rules and preferences. The owner's web session can also read those chat memories. Outside chats, explicit search and pins can show the owner's memories from other projects.
- **Library**: An agent save to global must pass the Library guard, checked against that caller's projects only. Otherwise the reply is 400 `Library entries must not name projects, repo files or memory ids (<reason>); save it with scope project instead.` Promotion checks the text it publishes. The guard also checks short one-word names when they follow “project”, “repo” or “repository”. The Library is not in the brief.
- **Related hints**: A save made from a chat gets no related hints, including one shared into a project. Personal memories that apply only in another project are not related. Other related lines come from the caller's non-chat personal memories and the current project.

See [Project membership](../users/memory/scopes.md#init-and-membership) and [Deployment limits](deployment.md#limits).
