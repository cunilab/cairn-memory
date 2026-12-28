import assert from "node:assert/strict";
import test from "node:test";
import { ALLOWED, upstreamPath } from "./proxy.ts";
import {
  MAX_INSTRUCTION_BYTES, adoptInstructions, byteCounter, byteLength, changedFields, overLimit, sampleStart, sampleStop, shownVersions,
} from "./agent-instructions.ts";
import { readFileSync } from "node:fs";

const field = (own: string | null, version: number) =>
  ({ text: own ?? "inherited", source: "global" as const, own, inherited: "inherited", inherited_source: "default" as const, version });
const texts = (session: ReturnType<typeof field>, stop: ReturnType<typeof field>) =>
  ({ session_instruction: session, stop_nudge: stop, max_bytes: 600 });

test("a save sends the shown version of every field it changes", () => {
  const data = texts(field("a", 3), field(null, 2));
  assert.deepEqual(shownVersions(data, ["stop_nudge"]), { stop: 2 });
  assert.deepEqual(shownVersions(data, ["session_instruction", "stop_nudge", "chat_instruction"]), { session: 3, stop: 2 });
  const editor = readFileSync(new URL("../components/agent-instructions-editor.tsx", import.meta.url), "utf8");
  assert.match(editor, /versions: shownVersions\(form\.data, keys\)/);
  assert.match(editor, /cause\.code === "text_changed"/);
  assert.match(editor, /adoptInstructions\(current, next, saved\)/);
});

test("reading again keeps unsaved text and says which text changed under it", () => {
  const first = adoptInstructions(null, texts(field("a", 1), field("s", 1)));
  assert.deepEqual(first.draft, { session_instruction: "a", stop_nudge: "s", chat_instruction: "" });
  const typing = { ...first, draft: { ...first.draft, stop_nudge: "my stop" } };

  // A suggestion for the other field was accepted: the typed text stays, nothing overtook it.
  const other = adoptInstructions(typing, texts(field("accepted", 2), field("s", 1)));
  assert.equal(other.draft.session_instruction, "accepted");
  assert.equal(other.draft.stop_nudge, "my stop");
  assert.equal(other.moved.stop_nudge, false);

  // The same field was saved elsewhere: still kept, and marked.
  const overtaken = adoptInstructions(other, texts(field("accepted", 2), field("theirs", 2)));
  assert.equal(overtaken.draft.stop_nudge, "my stop");
  assert.equal(overtaken.moved.stop_nudge, true);
  assert.equal(adoptInstructions(overtaken, overtaken.data).moved.stop_nudge, true);

  // What this person just saved shows as the server kept it.
  const saved = adoptInstructions(overtaken, texts(field("accepted", 2), field("my stop.", 3)), ["stop_nudge"]);
  assert.equal(saved.draft.stop_nudge, "my stop.");
  assert.deepEqual(saved.moved, {});
});

test("bytes are counted as UTF-8 after trimming, as the server does", () => {
  assert.equal(byteLength("  abc \n"), 3);
  assert.equal(byteLength("é".repeat(300)), 600);
  assert.equal(overLimit("é".repeat(300)), false);
  assert.equal(overLimit("é".repeat(301)), true);
  assert.equal(byteCounter("hello"), "5 / 600 bytes");
  assert.equal(byteCounter("é".repeat(301)), "602 / 600 bytes (2 over)");
  assert.equal(MAX_INSTRUCTION_BYTES, 600);
});

test("the preview shows what the agent receives", () => {
  assert.equal(sampleStart("  Use Cairn.  "), "Cairn session brief …\nUse Cairn.");
  assert.equal(sampleStop("Edited {files} files; {files} total."), "Edited 3 files; 3 total.");
  assert.equal(sampleStop("Edited {files}", 12), "Edited 12");
});

test("only changed fields are sent, and clearing sends an empty text", () => {
  const saved = { session_instruction: "Old line.", stop_nudge: null };
  assert.deepEqual(changedFields({ session_instruction: "Old line. ", stop_nudge: "" }, saved), {});
  assert.deepEqual(changedFields({ session_instruction: "New.", stop_nudge: "" }, saved), { session_instruction: "New." });
  assert.deepEqual(changedFields({ session_instruction: "", stop_nudge: "Save {files}" }, saved), {
    session_instruction: "",
    stop_nudge: "Save {files}",
  });
});

test("the console may reach the agent instructions route", () => {
  assert.ok((ALLOWED as readonly string[]).includes("agent-instructions"));
  assert.equal(upstreamPath(["agent-instructions"]), "agent-instructions");
  assert.equal(upstreamPath(["projects", "proj_1", "agent-instructions"]), "projects/proj_1/agent-instructions");
});
