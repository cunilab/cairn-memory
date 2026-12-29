import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { ALLOWED } from "./proxy.ts";
import { moveEdit, notesBehind, rebase, refusedDecision, startEdit } from "./text-review.ts";

const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
const panel = read("../components/text-review.tsx");

test("the console reaches the review routes", () => {
  for (const route of ["text-review", "suggestions"]) assert.ok((ALLOWED as readonly string[]).includes(route), route);
});

test("a skill, an instruction and a fix show the same review", () => {
  assert.match(read("../app/skills/_components/skill-sheet.tsx"), /<TextReview/);
  assert.match(read("../components/agent-instructions-editor.tsx"), /<TextReview[\s\S]*onRestore/);
  assert.match(read("../app/fixes/_components/fixes.tsx"), /selected\.detector === "F14"[\s\S]{0,120}<TextReview/);
  assert.match(read("../app/skills/_components/skills.tsx"), /open_suggestions \? <Badge>Suggested change/);
});

test("the review shows agent text as text, and says what a person needs to know", () => {
  assert.doesNotMatch(panel, /dangerouslySetInnerHTML|<a |href=|Markdown/);
  for (const needed of [
    "Agents will read more text because of this.",
    "It cannot be accepted.",
    "Notes behind it",
    "written for version",
    "sizeChange(before, after)",
    "Bring back",
  ]) {
    assert.ok(panel.includes(needed), needed);
  }
  assert.match(panel, /disabled=\{busy \|\| stale \|\| item\.outdated\}/);
});

test("notes behind a suggestion are the earlier wrong ones on its version", () => {
  const note = (over: object) => ({
    version: 2, current: true, vote: "wrong", note: "n", author: null, author_closed: false, mine: false, created_at: 100, ...over,
  });
  const notes = [
    note({ note: "before" }),
    note({ note: "same second", created_at: 200 }),
    note({ note: "helpful", vote: "helpful" }),
    note({ note: "older version", version: 1 }),
    note({ note: "after the suggestion", created_at: 201 }),
  ];
  assert.deepEqual(notesBehind(notes, { base_version: 2, created_at: 200 }).map((found) => found.note), ["before", "same second"]);
  assert.match(panel, /notesBehind\(review\.notes, item\)/);
});

test("the panel names what it compares, takes one reason for both, and drops an old read error", () => {
  assert.ok(panel.includes("Compared with the current text, version"));
  assert.ok(panel.includes("Reason for Accept or Refuse (optional)"));
  assert.match(panel, /decide\(item\.id, "accept", reason\)/);
  assert.match(panel, /body: JSON\.stringify\(reason\.trim\(\) \? \{ reason: reason\.trim\(\) \} : \{\}\)/);
  assert.match(panel, /setReview\(next\);\s+setLoadError\(""\);/);
});

test("typed text stays over a newer version, and untouched fields take the new text", () => {
  assert.deepEqual(rebase({ a: "typed", b: "old " }, { a: "old", b: "old" }, { a: "new", b: "new" }), { a: "typed", b: "new" });

  const skill = { version: 1, title: "Release", description: "Ship it", body: "Tag." };
  const started = startEdit(skill);
  const edit = { ...started, draft: { ...started.draft, body: "Back up, then tag.", change_note: "safer" } };
  assert.equal(moveEdit(edit, skill), edit);
  const moved = moveEdit(edit, { ...skill, version: 2, title: "Releases", body: "Tag and push." });
  assert.equal(moved.version, 2);
  assert.equal(moved.moved, true);
  assert.deepEqual(moved.draft, { name: "", change_note: "safer", title: "Releases", description: "Ship it", body: "Back up, then tag." });
  assert.equal(moved.base.body, "Tag and push.");
});

test("the skill sheet sends the version it shows and keeps the form when the text changed", () => {
  const sheet = read("../app/skills/_components/skill-sheet.tsx");
  assert.match(sheet, /version: edit\.version/);
  assert.match(sheet, /version: skill\.version, current_version: history\[0\]\?\.version/);
  assert.match(sheet, /moveEdit\(current, detail\)/);
  assert.match(sheet, /failure\.code === "text_changed"/);
  assert.ok(sheet.includes("Your text is still here."));
  // The vote note outlives an accepted suggestion, which changes the version.
  assert.doesNotMatch(sheet, /<form key=\{skill\.version\}/);
  assert.match(sheet, /value=\{note \?\? skill\.my_note \?\? ""\}/);
});

test("every conflict reads the text again, also a decision somebody else made", () => {
  let reads = 0;
  const stale = () => { reads += 1; };
  assert.equal(refusedDecision({ status: 409, code: "conflict" }, stale), null);
  assert.match(refusedDecision({ status: 409, code: "text_changed" }, stale) ?? "", /changed meanwhile/);
  assert.equal(refusedDecision({ status: 403, code: "forbidden" }, stale), null);
  assert.equal(reads, 2);
  assert.match(panel, /const own = failure instanceof ApiError \? refusedDecision\(failure, onStale\) : null;/);
});

test("a conflict reads the open fix again, and a running save holds Bring back", () => {
  const fixes = read("../app/fixes/_components/fixes.tsx");
  assert.match(fixes, /onStale=\{\(\) => void reread\(selected\.fix_id\)\}/);
  assert.match(fixes, /\{ \.\.\.open, prompt: null \}/);
  assert.match(read("../components/text-review.tsx"), /disabled=\{saving \|\| busy\} onClick=\{\(\) => onRestore\(item\.text\)\}/);
  assert.match(read("../components/agent-instructions-editor.tsx"), /saving=\{busy\}/);
});

test("a suggestion of unknown version says so", () => {
  const panel = read("../components/text-review.tsx");
  assert.match(panel, /!item\.base_known \? \(/);
  assert.match(panel, /item\.base_known \? ` · written for version/);
  assert.match(panel, /The version this was written for is unknown/);
});

test("the buttons that publish a skill show only to who may use them", () => {
  const sheet = read("../app/skills/_components/skill-sheet.tsx");
  assert.match(sheet, /skill\.can_edit && !archived && !historical/);
  assert.match(sheet, /skill\.can_edit && !archived && historical/);
  assert.match(sheet, /Only an admin or whoever created this skill can change it/);
  assert.match(read("../components/text-review.tsx"), /An admin or whoever created this skill decides/);
});

test("the controls of the review, the edit forms and a fix are 44 px high on a phone", () => {
  const touch = /max-sm:(min-h-11|py-3)/;
  for (const [path, tags] of [
    ["../components/text-review.tsx", ["Button", "Input", "summary"]],
    ["../components/agent-instructions-editor.tsx", ["Button"]],
    ["../app/skills/_components/skill-sheet.tsx", ["Button", "Input", "summary"]],
    ["../app/fixes/_components/fixes.tsx", ["Button", "summary"]],
  ] as const) {
    const source = read(path);
    for (const tag of tags) {
      const found = source.match(new RegExp(tag === "Input" ? "<Input\\s[\\s\\S]*?/>" : `<${tag}\\s[\\s\\S]*?</${tag}>`, "g")) ?? [];
      assert.ok(found.length > 0, `${path} has no ${tag}`);
      for (const control of found) assert.match(control, touch, `${path}: ${control.slice(0, 120)}`);
    }
  }
});
