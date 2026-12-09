import assert from "node:assert/strict";
import test from "node:test";
import { validateGraphBeforeRun } from "../src/types/graph.ts";

const node = (id, kind, config = {}) => ({ id, data: { kind, title: id, config } });
const issuesFor = (verifierConfig) =>
  validateGraphBeforeRun(
    [node("in", "task_input", { workspace: "C:/work", prompt: "go" }), node("v", "verifier", verifierConfig)],
    [{ id: "e", source: "in", sourceHandle: "exec", target: "v", targetHandle: "exec" }],
  ).filter((issue) => issue.nodeId === "v");

test("a verifier that checks with a command needs one before the workflow can run", () => {
  assert.equal(issuesFor({ runner: "command", command: "" })[0]?.field, "command");
  assert.equal(issuesFor({ command: "  " })[0]?.field, "command", "the runner defaults to command");
  assert.equal(issuesFor({ runner: "rerun" })[0]?.field, "command");
});

test("a verifier that does not run a command is ready without one", () => {
  assert.deepEqual(issuesFor({ phase: "baseline", protectedPaths: "tests" }), []);
  assert.deepEqual(issuesFor({ runner: "citation" }), []);
  assert.deepEqual(issuesFor({ runner: "none" }), []);
  assert.deepEqual(issuesFor({ runner: "command", command: "pytest" }), []);
});
