import assert from "node:assert/strict";
import test from "node:test";
import { byteSize, diffText, isLonger, sizeChange, tokenEstimate } from "./text-diff.ts";

test("a short text is compared word by word and nothing is lost", () => {
  const parts = diffText("Run the drill now.", "Run the backup drill.");
  assert.equal(parts.filter((part) => part.kind !== "added").map((part) => part.text).join(""), "Run the drill now.");
  assert.equal(parts.filter((part) => part.kind !== "removed").map((part) => part.text).join(""), "Run the backup drill.");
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
