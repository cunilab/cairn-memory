import assert from "node:assert/strict";
import { test } from "node:test";
import { buttonsFor, issueTitle } from "./fixes-buttons.ts";
import { readFileSync } from "node:fs";

test("buttons follow fix type and status; Undo is never offered", () => {
  const types = ["server", "computer", "agent", "report"] as const;
  const statuses = ["pending", "applying", "queued", "waiting", "done", "failed", "resolved", "ignored", "expired"] as const;
  for (const fix_type of types) for (const status of statuses) {
    const buttons = buttonsFor({ fix_type, status });
    let expected: string[] = [];
    if (status === "pending") expected = fix_type === "agent" ? ["Copy prompt", "Mark done", "Ignore"] : fix_type === "report" ? ["Ignore"] : ["Apply", "Ignore"];
    else if (status === "failed") expected = ["Apply", "Ignore"];
    else if (status === "waiting" && fix_type === "agent") expected = ["Copy prompt", "Mark done", "Ignore"];
    else if (status === "queued" && fix_type === "computer") expected = ["Ignore"];
    assert.deepEqual(buttons, expected, `${fix_type}/${status}`);
    assert.ok(!buttons.includes("Undo"));
  }
});

test("a fix without a prompt offers none to copy", () => {
  assert.deepEqual(buttonsFor({ fix_type: "agent", status: "pending", prompt: null }), ["Mark done", "Ignore"]);
  assert.deepEqual(buttonsFor({ fix_type: "agent", status: "pending", prompt: "p" }), ["Copy prompt", "Mark done", "Ignore"]);
});

test("a waiting suggestion comes before another Copy prompt", () => {
  assert.deepEqual(buttonsFor({ fix_type: "agent", status: "pending" }, true), ["Mark done", "Ignore"]);
  assert.deepEqual(buttonsFor({ fix_type: "agent", status: "waiting" }, true), ["Mark done", "Ignore"]);
  const sheet = readFileSync(new URL("../_components/fixes.tsx", import.meta.url), "utf8");
  assert.match(sheet, /A suggestion is waiting\./);
  assert.match(sheet, /buttonsFor\(selected, reviewed && suggestion !== false\)/);
  assert.match(sheet, /onWaiting=\{setSuggestion\}/);
});

test("computer guidance names the device and commands", () => {
  const sheet = readFileSync(new URL("../_components/fixes.tsx", import.meta.url), "utf8");
  assert.match(sheet, /Runs on .* the next time someone there runs cairn doctor, cairn init or cairn fixes apply\./);
});

test("searches load with the searches tab and history is paged", () => {
  const sheet = readFileSync(new URL("../_components/fixes.tsx", import.meta.url), "utf8");
  assert.match(sheet, /admin\/fixes\?group=open/);
  assert.match(sheet, /group: "history"/);
  assert.match(sheet, /tab !== "searches"/);
  assert.doesNotMatch(sheet, /Promise\.all\(\[cairn<Fix\[\]>\("admin\/fixes"\), cairn<Search\[\]>\("admin\/searches"\)\]\)/);
});

test("issueTitle names a relearned lesson", () => {
  assert.equal(issueTitle("F13"), "Review a lesson agents keep re-learning");
});

test("F9 Apply requires confirmation and names the covered fields", () => {
  const sheet = readFileSync(new URL("../_components/fixes.tsx", import.meta.url), "utf8");
  assert.match(sheet, /<AlertDialog/);
  assert.match(sheet, /<AlertDialogAction[^>]*onClick=\{\(\) => void action\("Apply"\)\}/);
  assert.match(sheet, /title, summary, reason, and kind fields/);
  assert.match(sheet, /evidence or an older version/);
  assert.doesNotMatch(sheet, /removes the text for good/);
});
