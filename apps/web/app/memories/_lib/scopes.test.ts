import assert from "node:assert/strict";
import test from "node:test";
import { groupByScope } from "./scopes.ts";

test("a grouped page keeps the scope order, the row order, and only scopes with rows", () => {
  const groups = groupByScope([
    { id: "g", scope: "global" },
    { id: "p1", scope: "personal" },
    { id: "p2", scope: "personal" },
  ]);
  assert.deepEqual(
    groups.map((group) => [group.label, group.rows.map((row) => row.id)]),
    [
      ["Personal", ["p1", "p2"]],
      ["Global", ["g"]],
    ],
  );
});
