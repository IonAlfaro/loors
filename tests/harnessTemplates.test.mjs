import assert from "node:assert/strict";
import test from "node:test";
import { parseWorkflowJson } from "../src/types/graph.ts";
import { HARNESS_TEMPLATES } from "../src/templates/harnesses.ts";

const graphs = HARNESS_TEMPLATES.flatMap((template) => [
  [template.id, template],
  ...(template.demo ? [[`${template.id} (demo)`, template.demo]] : []),
]);

test("every built-in template passes the workflow contract", () => {
  for (const [id, graph] of graphs) {
    assert.doesNotThrow(
      () => parseWorkflowJson(JSON.stringify({ nodes: graph.nodes, edges: graph.edges })),
      `${id} does not match the node contract`,
    );
  }
});

test("template node and edge ids are unique and every edge joins existing nodes", () => {
  for (const [id, graph] of graphs) {
    const nodeIds = graph.nodes.map((node) => node.id);
    assert.equal(new Set(nodeIds).size, nodeIds.length, `${id}: duplicate node id`);
    const edgeIds = graph.edges.map((edge) => edge.id);
    assert.equal(new Set(edgeIds).size, edgeIds.length, `${id}: duplicate edge id`);
    for (const edge of graph.edges) {
      assert.ok(nodeIds.includes(edge.source), `${id}: edge from unknown node ${edge.source}`);
      assert.ok(nodeIds.includes(edge.target), `${id}: edge to unknown node ${edge.target}`);
    }
  }
});

const studio = HARNESS_TEMPLATES.find((template) => template.id === "software-studio");
const from = (source, handle) =>
  studio.edges.filter((edge) => edge.source === source && edge.sourceHandle === handle);

test("software studio: rejecting the design sends the comments back to the architect", () => {
  const [toGuard] = from("design", "rejected");
  assert.equal(toGuard.target, "redesign");
  const [retry] = from("redesign", "retry");
  assert.equal(retry.target, "architect");
  assert.equal(retry.targetHandle, "feedback");
  const guard = studio.nodes.find((node) => node.id === "redesign");
  assert.match(guard.data.config.feedbackTemplate, /\{\{gate_feedback\}\}/);
  assert.equal(from("redesign", "exhausted")[0].target, "stopped");
});

test("software studio: rejecting the delivery sends the comments back to the team", () => {
  assert.equal(from("review", "rejected")[0].target, "rework");
  const [retry] = from("rework", "retry");
  assert.equal(retry.target, "team");
  assert.equal(retry.targetHandle, "feedback");
  assert.equal(from("rework", "exhausted")[0].target, "changes");
});

test("software studio: a team that stops early is still checked by the tests", () => {
  assert.equal(from("team", "error")[0]?.target, "check");
  assert.equal(from("team", "exec")[0]?.target, "check");
});

test("software studio: the design loop goes back before the tests are written and locked", () => {
  // Going back past the lock re-locks the tests, so a design rejection goes back
  // before QA, and the delivery loop stays after the lock.
  const order = ["architect", "design", "qa", "baseline", "team"];
  const retryTarget = from("redesign", "retry")[0].target;
  assert.ok(order.indexOf(retryTarget) < order.indexOf("qa"));
  const reworkTarget = from("rework", "retry")[0].target;
  assert.ok(order.indexOf(reworkTarget) > order.indexOf("baseline"));
});

test("software studio: the tests run with the runner QA writes inside the locked folder", () => {
  const config = (id) => studio.nodes.find((node) => node.id === id).data.config;
  const command = config("check").command;
  assert.ok(command.trim(), "the check needs no command typed in by hand");
  const runner = command.match(/tests[\\/]run\.(sh|cmd)/)?.[0];
  assert.ok(runner, command);
  assert.ok(config("qa").systemPrompt.includes(runner.replace("\\", "/")));
  assert.equal(config("check").protectedPaths, "tests");
  assert.match(config("repair").feedbackTemplate, /\{\{stdout\}\}/);
  assert.ok(config("architect").systemPrompt.includes(command), "the architect names the same test command");
});

test("software studio: the tests are locked only once QA has written the runner", () => {
  const config = (id) => studio.nodes.find((node) => node.id === id).data.config;
  assert.deepEqual(from("qa", "exec").map((e) => e.target), ["runner"]);
  assert.match(config("runner").command, /run\.(sh|cmd)/);
  assert.equal(from("runner", "pass")[0].target, "baseline");
  assert.equal(from("runner", "fail")[0].target, "qaRounds");
  const retry = from("qaRounds", "retry")[0];
  assert.equal(retry.target, "qa");
  assert.equal(retry.targetHandle, "feedback");
  assert.ok(from("qaRounds", "exhausted")[0].target);
});

test("software studio: the team's lead can send a problem back to its owner", () => {
  const config = (id) => studio.nodes.find((node) => node.id === id).data.config;
  assert.equal(from("check", "fail")[0].target, "toArchitect");
  const routes = [
    ["toArchitect", "ESCALATE: ARCHITECTURE", "archFix", "architect"],
    ["toQa", "ESCALATE: TESTS", "qaFix", "qa"],
    ["toAnalyst", "ESCALATE: REQUIREMENTS", "specFix", "analyst"],
  ];
  for (const [condition, tag, guard, owner] of routes) {
    assert.ok(config(condition).expression.includes(tag), condition);
    assert.ok(config("team").coordinatorPrompt.includes(tag), tag);
    assert.equal(from(condition, "true")[0].target, guard);
    const [retry] = from(guard, "retry");
    assert.equal(retry.target, owner);
    assert.equal(retry.targetHandle, "feedback");
    assert.match(config(guard).feedbackTemplate, /\{\{swarm_output\}\}/);
    assert.equal(from(guard, "exhausted")[0].target, "repair");
  }
  assert.equal(from("toArchitect", "false")[0].target, "toQa");
  assert.equal(from("toQa", "false")[0].target, "toAnalyst");
  assert.equal(from("toAnalyst", "false")[0].target, "repair");
  // Corrected tests are locked again instead of being taken for tampering.
  assert.equal(config("baseline").relock, true);
});
