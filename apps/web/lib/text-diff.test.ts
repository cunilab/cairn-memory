import assert from "node:assert/strict";
import test from "node:test";
import { byteSize, diffText, isLonger, sizeChange, tokenEstimate, type Part } from "./text-diff.ts";

/** One of the two texts, read back from the parts. */
const side = (parts: Part[], kind: "removed" | "added") =>
  parts.filter((part) => part.kind === "same" || part.kind === kind).map((part) => part.text).join("");

test("replaced words are shown old then new and never touch", () => {
  assert.deepEqual(diffText("Save", "Before"), [
    { kind: "removed", text: "Save" },
    { kind: "gap", text: " " },
    { kind: "added", text: "Before" },
  ]);
  // Word by word the two would alternate: "TagBack theup releasefirst."
  assert.deepEqual(diffText("Tag the release.", "Back up first."), [
    { kind: "removed", text: "Tag the release." },
    { kind: "gap", text: " " },
    { kind: "added", text: "Back up first." },
  ]);
  const lines = `${"keep this line\n".repeat(400)}old end`;
  assert.deepEqual(diffText(lines, lines.replace("old end", "new end")).slice(1).map((part) => part.text), ["old end", "\n", "new end"]);
  for (const [before, after] of [
    ["a x b y c", "a b c"],
    ["one two", "one and a half two"],
    ["Tag it.\nThen push.", "Back it up.\n\nThen tag."],
    ["x ", " y"],
  ]) {
    const parts = diffText(before, after);
    assert.equal(side(parts, "removed"), before);
    assert.equal(side(parts, "added"), after);
  }
});

test("a short text is compared word by word and nothing is lost", () => {
  const parts = diffText("Run the drill now.", "Run the backup drill.");
  assert.equal(side(parts, "removed"), "Run the drill now.");
  assert.equal(side(parts, "added"), "Run the backup drill.");
  assert.ok(parts.some((part) => part.kind === "added" && part.text.includes("backup")));
  assert.deepEqual(diffText("same", "same"), [{ kind: "same", text: "same" }]);
  assert.deepEqual(diffText("", "new"), [{ kind: "added", text: "new" }]);
});

test("a long text is compared line by line, and a huge one is shown whole", () => {
  const before = `${"keep this line\n".repeat(400)}old last line\n`;
  const after = `${"keep this line\n".repeat(400)}new last line\n`;
  assert.deepEqual(
    diffText(before, after).map((part) => part.kind),
    ["same", "removed", "added"],
  );
  const many = "a\n".repeat(3_000);
  assert.deepEqual(diffText(many, `${many}b`).map((part) => part.kind), ["removed", "added"]);
});

test("sizes are UTF-8 bytes with a token estimate", () => {
  assert.equal(byteSize("é"), 2);
  assert.equal(tokenEstimate(9), 3);
  assert.equal(sizeChange("abcd", "abcdefgh"), "4 → 8 bytes (about 1 → 2 tokens, +4 bytes)");
  assert.equal(sizeChange("abcd", "ab"), "4 → 2 bytes (about 1 → 1 tokens, −2 bytes)");
  assert.equal(isLonger("ab", "é"), false);
  assert.equal(isLonger("ab", "éa"), true);
});
