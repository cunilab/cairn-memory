import assert from "node:assert/strict";
import test from "node:test";
import { usageLabel } from "./usage-label.ts";

const label = (pushed: number, push_used: number, fetched: number) => usageLabel({ pushed, push_used, fetched });

test("a shown memory gives your showings and uses, then everyone's opens", () => {
  assert.equal(label(7, 2, 3), "Shown 7×, used 2× · opened 3×");
  assert.equal(label(7, 2, 0), "Shown 7×, used 2×");
  assert.equal(label(4, 0, 1), "Shown 4× · opened 1×");
  assert.equal(label(8, 0, 0), "Shown 8× · never used");
});

test("a memory never shown to you gives the opens, or says it was never used", () => {
  assert.equal(label(0, 0, 0), "Never used");
  assert.equal(label(0, 0, 3), "Opened 3×");
  assert.equal(label(0, 0, 1200), "Opened 1,200×");
});

test("a use with no showing on record says nothing about showings", () => {
  assert.equal(label(0, 2, 0), "Used 2×");
  assert.equal(label(0, 2, 3), "Used 2× · opened 3×");
});

test("the two counts are not merged, whichever is larger", () => {
  assert.equal(label(5, 2, 3), "Shown 5×, used 2× · opened 3×");
  assert.equal(label(1, 3, 1), "Shown 1×, used 3× · opened 1×");
});
