import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { isValidCondition } from "../src/types/graph/validation.ts";

const cases = JSON.parse(readFileSync(new URL("../src/types/condition-cases.json", import.meta.url)));

test("Studio accepts the same conditions as the engine", () => {
  for (const expr of cases.valid) assert.equal(isValidCondition(expr), true, expr);
  for (const expr of cases.invalid) assert.equal(isValidCondition(expr), false, expr);
});
