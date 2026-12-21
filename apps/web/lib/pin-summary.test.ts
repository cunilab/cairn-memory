import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { pinFitText } from "./pin-summary.ts";

describe("pinFitText", () => {
  it("names the Always counts when no pins are shown", () => {
    assert.equal(pinFitText({ shown: 0, not_shown: 0 }), "Always · 0 shown, 0 omitted");
  });

  it("reports how many pins fit without overflow when all fit", () => {
    assert.equal(pinFitText({ shown: 4, not_shown: 0 }), "Always · 4 shown, 0 omitted");
  });

  it("reports omitted pins when they exceed capacity", () => {
    assert.equal(pinFitText({ shown: 4, not_shown: 3 }), "Always · 4 shown, 3 omitted");
  });
});
