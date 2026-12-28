import assert from "node:assert/strict";
import test from "node:test";
import { emptyList, keptAfterFailure } from "./list-state.ts";

test("a failed filter shows no rows from the filter before it", () => {
  const used = { query: "use=used", page: { total: 9 } };
  assert.equal(keptAfterFailure(used, "use=never"), null);
  assert.equal(keptAfterFailure(null, "use=never"), null);
});

test("a failed reload keeps the answer to the same query", () => {
  const used = { query: "use=used", page: { total: 9 } };
  assert.equal(keptAfterFailure(used, "use=used"), used);
});

const none = { search: false, exact: false, narrowed: false, pinned: false };

test("an empty list says whether a scope or filter hides the rest", () => {
  assert.deepEqual(emptyList(none), { title: "No memories yet", hint: "Agents save memories as they work." });
  assert.deepEqual(emptyList({ ...none, narrowed: true }), { title: "No memories match", hint: "Try another scope or remove a filter." });
  assert.deepEqual(emptyList({ ...none, pinned: true }), { title: "No memories match", hint: "Pin a memory from All." });
  assert.equal(emptyList({ ...none, pinned: true, narrowed: true }).hint, "Try another scope or remove a filter.");
  assert.equal(emptyList({ ...none, search: true, exact: true }).hint, "No exact phrase. Related search uses the usual word matches.");
  assert.equal(emptyList({ ...none, search: true }).hint, "Try other words, another scope or fewer filters.");
});
