import assert from "node:assert/strict";
import test from "node:test";
import { parseWorkflowJson } from "../src/types/graph.ts";

const node = (id, kind, config = {}) => ({ id, data: { kind, title: id, config } });
const flow = (sourceHandle = "exec", targetHandle = "exec") => ({
  id: "edge-1", source: "source", sourceHandle, target: "target", targetHandle,
});

test("legacy workflows without a version remain accepted", () => {
  const parsed = parseWorkflowJson(JSON.stringify({ nodes: [node("source", "task_input")], edges: [] }));
  assert.equal(parsed.schemaVersion, 1);
  assert.equal(parsed.nodes[0].type, "loorsNode");
});

test("future versions and unknown node kinds fail with the affected node", () => {
  assert.throws(() => parseWorkflowJson(JSON.stringify({ schemaVersion: 2, nodes: [], edges: [] })), /Unsupported workflow version/);
  assert.throws(() => parseWorkflowJson(JSON.stringify({ nodes: [node("mystery", "not_a_node")], edges: [] })), /mystery.*not_a_node/);
});

test("connections reject nonexistent or incompatible resource ports", () => {
  const base = { nodes: [node("source", "task_input"), node("target", "agent")], edges: [flow()] };
  assert.throws(() => parseWorkflowJson(JSON.stringify({ ...base, edges: [flow("typo")] })), /port 'typo'.*source/);
  assert.throws(() => parseWorkflowJson(JSON.stringify({ nodes: [node("source", "local_model"), node("target", "agent")], edges: [flow("model_ref", "skill_ref")] })), /Incompatible resource ports/);
});

test("dispatcher route outputs are checked against the node's dynamic routes", () => {
  const nodes = [node("source", "llm_dispatcher", { routes: [{ id: "billing", label: "Billing" }] }), node("target", "output")];
  assert.doesNotThrow(() => parseWorkflowJson(JSON.stringify({ nodes, edges: [flow("billing")] })));
  assert.throws(() => parseWorkflowJson(JSON.stringify({ nodes, edges: [flow("unknown_route")] })), /unknown_route/);
});
