import assert from "node:assert/strict";
import test from "node:test";
import { useTable } from "@tanstack/react-table";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { defaultColumn, features } from "./table-features.ts";

/** The order a DataTable column of these values shows when sorted ascending. */
function sorted<T>(values: T[]): T[] {
  let shown: T[] = [];
  function Probe() {
    const table = useTable({
      features,
      defaultColumn,
      data: values.map((value) => ({ value })),
      columns: [{ accessorKey: "value" }],
      state: { sorting: [{ id: "value", desc: false }] },
    });
    shown = table.getRowModel().rows.map((row) => row.original.value);
    return null;
  }
  renderToStaticMarkup(createElement(Probe));
  return shown;
}

test("a small table sorts versions by number and names without regard to case", () => {
  assert.deepEqual(sorted(["0.1.10", "0.1.9"]), ["0.1.9", "0.1.10"]);
  assert.deepEqual(sorted(["zulu", "Bravo", "alpha"]), ["alpha", "Bravo", "zulu"]);
});

// An automatic choice reads only the first 10 rows, so these put what matters after them.
test("rows past the tenth get the same rule", () => {
  const ten = <T>(value: T) => Array<T>(10).fill(value);
  assert.deepEqual(sorted([...ten(""), "0.1.10", "0.1.9"]).slice(10), ["0.1.9", "0.1.10"]);
  assert.deepEqual(sorted([...ten("cairn"), "device10", "device2"]).slice(10), ["device2", "device10"]);
  assert.deepEqual(sorted([...ten(null), "zeta", null, "alpha", "Beta"]).slice(11), ["alpha", "Beta", "zeta"]);
});

test("empty counts sort together before the numbers, and never before every time", () => {
  assert.deepEqual(sorted([5, null, 3, 0, null, 12]), [null, null, 0, 3, 5, 12]);
  assert.deepEqual(sorted([1_800_000_000, 0, 1_700_000_000]), [0, 1_700_000_000, 1_800_000_000]);
});
