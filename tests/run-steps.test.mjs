import assert from "node:assert/strict";
import test from "node:test";
import { buildRunSteps, usageOutsideSteps } from "../src/lib/runSteps.ts";

const event = (seq, tsMs, kind, nodeId, body) => ({ seq, tsMs, kind, nodeId, event: body });

test("run steps carry duration, and a repeated node totals its usage on the last visit", () => {
  const steps = buildRunSteps([
    event(1, 100, "node_status", "a", { status: "running" }),
    event(2, 150, "node_status", "a", { status: "running" }),
    event(3, 400, "node_result", "a", { step: 1, status: "success", out_port: "exec", value_preview: "one" }),
    event(4, 500, "node_result", "a", { step: 2, status: "error" }),
  ], [{ nodeId: "a", promptTokens: 10, completionTokens: 5, costMicrousd: 2000 }]);
  assert.deepEqual(steps.map((s) => [s.step, s.durationMs, s.tokens, s.output]), [[1, 300, 0, "one"], [2, null, 15, ""]]);
  assert.equal(steps[1].costUsd, 0.002);
});

test("usage of nodes without steps is kept apart", () => {
  const rows = [{ nodeId: "inner", promptTokens: 1, completionTokens: 1, costMicrousd: 0 }];
  assert.deepEqual(usageOutsideSteps(buildRunSteps([], rows), rows), rows);
});
