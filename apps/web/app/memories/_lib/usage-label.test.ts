import assert from "node:assert/strict";
import test from "node:test";
import { usageLabel } from "./usage-label.ts";

test("a memory nobody was shown or used says so", () => {
  assert.equal(usageLabel({ fetched: 0, pushed: 0, push_used: 0 }), "Never used");
});

test("a memory found by search has uses and no showings", () => {
  assert.equal(usageLabel({ fetched: 1200, pushed: 0, push_used: 0 }), "Used 1,200×");
});

test("a shown memory gives both numbers", () => {
  assert.equal(usageLabel({ fetched: 0, pushed: 7, push_used: 0 }), "Shown 7× · never used");
  assert.equal(usageLabel({ fetched: 3, pushed: 7, push_used: 2 }), "Shown 7× · used 3×");
  assert.equal(usageLabel({ fetched: 0, pushed: 7, push_used: 2 }), "Shown 7× · used 2×");
});
