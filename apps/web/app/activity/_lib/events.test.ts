import assert from "node:assert/strict";
import { test } from "node:test";
import type { AuditEvent } from "../../../lib/generated/AuditEvent.ts";
import { readFileSync } from "node:fs";
import { actionsLabelled, auditLabel, dayKey, dayLabel, describeEvent, TIMELINE_FILTERS } from "./events.ts";

const event = (action: string, metadata: Record<string, unknown> | null = {}, extra: Partial<AuditEvent> = {}): AuditEvent => ({
  audit_id: "a",
  action,
  subject_id: null,
  device_id: null,
  metadata,
  created_at: 0,
  ...extra,
});

test("system events read as Cairn did it, counts first", () => {
  assert.equal(
    describeEvent(event("memory_merged", { into: "m1", merged: ["a", "b"] }, { titles: { m1: "Migrations must be additive" } })),
    'Cairn merged 2 duplicate memories into "Migrations must be additive"',
  );
  assert.equal(describeEvent(event("links_added", { count: 1, entity: "src/money.rs" })), "Cairn linked 1 memory that cites src/money.rs");
  assert.equal(describeEvent(event("repo_state", { stale: 3, revived: 1 })), "Cairn marked 3 stale, revived 1");
  assert.equal(describeEvent(event("memories_expired", { count: 5, by_kind: { note: 5 } })), "Cairn expired 5 memories (5 note)");
  assert.equal(describeEvent(event("session_distilled", { branch: "feat/x", notes: 2 })), "Cairn wrote a handoff for feat/x and saved 2 notes");
  assert.equal(describeEvent(event("job_quarantined", { kind: "link", attempts: 5, error: "boom" })), "A link job stopped after 5 tries: boom");
});

test("missing metadata never throws and unknown actions stay visible", () => {
  assert.equal(describeEvent(event("repo_state", null)), "Cairn checked memories against the repository");
  assert.equal(describeEvent(event("something_new")), "Cairn: something_new");
});

test("audit labels are human and fall back to the action", () => {
  assert.equal(auditLabel("device_registered"), "Created a device token");
  assert.equal(auditLabel("custom_thing"), "Custom thing");
});

test("fix and project audit events have explicit labels", () => {
  assert.equal(auditLabel("fix_applied"), "Applied a fix");
  assert.equal(auditLabel("fix_ignored"), "Ignored a fix");
  assert.equal(auditLabel("fix_done"), "Completed a fix");
  assert.equal(auditLabel("fix_failed"), "Fix failed");
  assert.equal(auditLabel("fix_copied"), "Copied a fix prompt");
  assert.equal(auditLabel("project_auto_joined"), "Joined a project automatically");
  assert.equal(auditLabel("project_about_changed"), "Changed project about");
  assert.equal(auditLabel("memory_rewritten_by_admin"), "Rewrote a memory as admin");
});

test("every timeline chip names an action the server counts as Cairn's own", () => {
  const rust = readFileSync(new URL("../../../../../crates/core/src/account/audit.rs", import.meta.url), "utf8");
  const system = [...rust.slice(rust.indexOf("SYSTEM_ACTIONS"), rust.indexOf("];")).matchAll(/"([a-z_]+)"/g)].map((m) => m[1]);
  assert.ok(system.length > 0);
  assert.deepEqual(TIMELINE_FILTERS.find((f) => f.value === "all")?.actions, []);
  for (const filter of TIMELINE_FILTERS) {
    for (const action of filter.actions) assert.ok(system.includes(action), `${filter.value}: ${action}`);
  }
});

test("days are labelled relative to now", () => {
  const now = Math.floor(new Date(2026, 10, 22, 12).getTime() / 1000);
  assert.equal(dayLabel(dayKey(now), now), "Today");
  assert.equal(dayLabel(dayKey(now - 86400), now), "Yesterday");
});

test("a text search also sends the actions whose label contains it", () => {
  assert.deepEqual(actionsLabelled("signed in"), ["login"]);
  assert.deepEqual(actionsLabelled("DEVICE TOKEN"), ["device_registered", "device_rotated", "device_revoked"]);
  assert.deepEqual(actionsLabelled("  "), []);
  assert.deepEqual(actionsLabelled("zzz"), []);
});

test("closing and opening an account are named in the audit", () => {
  assert.equal(auditLabel("account_closed"), "Closed an account");
  assert.equal(auditLabel("account_reopened"), "Opened an account again");
  assert.equal(auditLabel("account_devices_disconnected"), "Disconnected all devices of an account");
});
