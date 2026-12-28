import assert from "node:assert/strict";
import { test } from "node:test";
import { forgetMemoryImpact } from "./action-copy.ts";

test("forgetting a handoff does not claim that older ones go", () => {
  const impact = (kind: string, status: string) => forgetMemoryImpact({ title: "T", kind, status });
  assert.match(impact("fact", "active"), /it or its older versions/);
  assert.match(impact("handoff", "active"), /Only this handoff goes, and the one before it, if there is one, is used again\./);
  assert.match(impact("handoff", "superseded"), /Only this handoff goes\. /);
  assert.doesNotMatch(impact("handoff", "active"), /older versions/);
});
