import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { ALLOWED } from "./proxy.ts";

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
  assert.match(panel, /disabled=\{busy \|\| item\.outdated\}/);
});
