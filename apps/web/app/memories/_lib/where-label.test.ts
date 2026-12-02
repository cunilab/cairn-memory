import assert from "node:assert/strict";
import test from "node:test";
import { whereLabel } from "./where-label.ts";

test("global memories are Global", () => {
  assert.equal(whereLabel({ scope: "global", project_name: null, applies_here: false }), "Global");
});

test("project memories use the project name", () => {
  assert.equal(whereLabel({ scope: "project", project_name: "Atlas Billing", applies_here: false }), "Atlas Billing");
  assert.equal(whereLabel({ scope: "project", project_name: null, applies_here: false }), "Project");
});

test("a personal memory that applies only here names the project", () => {
  assert.equal(
    whereLabel({ scope: "personal", project_name: "Atlas Billing", applies_here: true }),
    "Personal · only in Atlas Billing",
  );
});

test("a personal memory that applies everywhere is Personal", () => {
  assert.equal(whereLabel({ scope: "personal", project_name: "Atlas Billing", applies_here: false }), "Personal");
});

test("a personal memory that applies here without a project name is Personal", () => {
  assert.equal(whereLabel({ scope: "personal", project_name: null, applies_here: true }), "Personal");
});
