import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { formatWhyNone, hasHandoff, hasSaves, renderOutcomeStatus, summaryLine } from "./session-summary.ts";

test("the sessions table names the time-window count", () => {
  const sheet = readFileSync(new URL("../_components/project-sessions.tsx", import.meta.url), "utf8");
  assert.match(sheet, /New records in this time window/);
  assert.match(sheet, /new records during each session/);
});

test("renders_summary_line", () => {
  assert.equal(summaryLine(0, 0, 0), "0 sessions, 0 with a handoff, 0 with saves");
  assert.equal(summaryLine(1, 0, 0), "1 sessions, 0 with a handoff, 0 with saves");
  assert.equal(summaryLine(5, 3, 2), "5 sessions, 3 with a handoff, 2 with saves");
});

test("only notes and agent saves count toward the summary", () => {
  const session = { notes_written: 0, agent_saves: 0, digest_written: true, handoff_outcome: "written" };
  assert.equal(hasSaves(session), false);
  assert.equal(hasSaves({ ...session, notes_written: 1 }), true);
  assert.equal(hasSaves({ ...session, agent_saves: 1 }), true);
});

test("hasHandoff is only a written handoff", () => {
  assert.equal(hasHandoff({ handoff_outcome: "written" }), true);
  assert.equal(hasHandoff({ handoff_outcome: "none" }), false);
  assert.equal(hasHandoff({ handoff_outcome: null }), false);
  assert.equal(hasHandoff({}), false);
});

test("renderOutcomeStatus handles open and not processed", () => {
  assert.equal(renderOutcomeStatus({ distilled_at: null, ended_at: null }), "open");
  assert.equal(renderOutcomeStatus({ distilled_at: null, ended_at: 12345 }), "not processed");
  assert.equal(renderOutcomeStatus({ distilled_at: 10000, ended_at: null }), "open");
  assert.equal(renderOutcomeStatus({ distilled_at: 10000, ended_at: 10050 }), null);
});

test("formatWhyNone formats fixed why-none codes", () => {
  assert.equal(formatWhyNone(["no_edits", "no_typed_lines"]), "no edits, no decision lines");
  assert.equal(formatWhyNone(["no_test_runs", "no_fixed_failures"]), "no test runs, no fixed failures");
  assert.equal(formatWhyNone(["all_duplicates", "automated"]), "all duplicates, automated");
  assert.equal(formatWhyNone(["all_forgotten"]), "all matched forgotten notes");
});
