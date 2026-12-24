---
id: CM-DOC-USERS-HELP-TROUBLESHOOTING
title: "Troubleshooting"
status: accepted
description: "Resolve connectivity, recall, project and capture problems from their symptoms."
---

# Troubleshooting

Diagnose and resolve connection errors, missing memories, semantic search misses, and capture delays.

## Common symptoms and solutions

| Symptom | Diagnostic check | Recommended resolution |
| --- | --- | --- |
| **Cannot connect to server** | Run `cairn doctor` | Verify URL in config matches server. Ensure HTTPS for remote addresses (HTTP allowed only on loopback). Include `/agent` prefix if using reverse proxy routing ([Deployment](../../technical/deployment.md#routing)). |
| **Server returns HTTP 401** | Check device status in console | Device token is revoked or missing. Choose **Rotate token** for the device under **Settings → Devices** and run `cairn setup <url>`. If the device was revoked, add a new one: work waiting on this computer [moves to it](../../technical/hooks/index.md#outbox). An older Cairn release on a device that has sent to a 0.1.22 server also gets HTTP 401 for new captures: update that install instead ([Upgrade](../upgrade.md#upgrading-to-0122)). |
| **Expected project memory missing** | Verify `.cairn/project.json` | Confirm your account is an active member. Check whether the project was archived in the console ([Archive and restore](../memory/scopes.md#archive-and-restore)). A name that starts with `E2E ` marks a test project. It shows like any other project until you archive it. Archiving one also forgets its handoffs. |
| **Exact search works, paraphrases miss** | Check semantic search health | Verify MiniLM model files on server. Paraphrase recall relies on cosine similarity; exact lexical and entity matching remain operational. Rules keep all-caps acronyms of 3 to 12 characters, such as E2E and MCP, as terms that queries look up. |
| **Capture appears delayed** | Inspect `.cairnignore` and stderr | Check if `.cairnignore` exists in checkout root. Captures wait in the private [outbox](../../technical/hooks/index.md#outbox) while the server is unavailable, and a background drainer sends them later. Use `cairn doctor` for held sessions and `cairn outbox drain` to run a pass now. A capture that an older server may already have received, including one an older release queued, is sent again for one day after its first send; after that, and for a session end, the session stays held. See [Failed sends to an older server](../../technical/hooks/index.md#outbox). |
| **Automatic recall quiet** | Review recall quotas | A memory pushed 3 times with zero uses is muted ([Recall layers](../memory/layers.md#automatic-recall)). Also check applies_when, a wrong vote, and a stale label. Any wrong vote skips automatic push. Rules and preferences are never muted. A search hit does not bring a muted memory back. Fetch it with `memory_get` or vote helpful. |
| **Claude save refused: could not link this save** | Run `cairn doctor` | An automated Claude Code session is running and Cairn could not tie the save to its session. Retry the save; run `cairn doctor` to check the worker-state directory and the managed save hook. Restart Claude Code if its hook was repaired. If an automated session worked in a `.cairnignore` folder, Cairn permanently refuses its `memory_save` calls from every folder. Save the memory from a normal session. |
| **Save rejected for fields** | Read the `fields for …` error | The `fields` object has a key that kind does not use, or a list was sent as text. Send only that kind’s keys. `alternatives` and `steps` are lists of texts. Put anything else in `detail`. For example, `fields for decision: alternatives must be a list of texts, like ["first", "second"]. Decision fields: context (text), alternatives (list of texts), consequences (text).` and `fields for fact: "analyst" is not a fact field. Fact fields: source (text). Put anything else in detail.` |
| **Background jobs failing** | Review **Activity → Jobs** | Inspect quarantined jobs in the web console as administrator. Workers retry with exponential backoff. |
| **Hermes chat memory disabled** | Verify profile and versions | Requires Hermes ≥ v2026.4.23 and server ≥ 0.1.10. Start the gateway process again after setup, then issue `/new`: a gateway running during setup shows no Cairn tools until it starts again ([Hermes gateway](../agents/hermes-gateway.md)). |
