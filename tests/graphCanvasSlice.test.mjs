import assert from "node:assert/strict";
import test from "node:test";
import { createGraphCanvasSlice } from "../src/store/graphCanvasSlice.ts";

const visiblePorts = () => ({ inputs: [{ id: "exec" }], outputs: [{ id: "exec", kind: "exec" }] });

function makeSliceState(nodes = []) {
  let state = {
    activeHarnessTabId: `canvas-test-${Math.random()}`,
    nodes,
    edges: [],
    selectedNodeId: null,
    dirty: false,
  };
  const set = (patch) => {
    state = { ...state, ...(typeof patch === "function" ? patch(state) : patch) };
  };
  const get = () => state;
  const slice = createGraphCanvasSlice(visiblePorts)(set, get, {});
  state = { ...state, ...slice };
  return { get: () => state, slice };
}

test("canvas connections are document edits with per-tab undo and redo", () => {
  const { get, slice } = makeSliceState();
  slice.onConnect({ source: "agent", sourceHandle: "exec", target: "output", targetHandle: "exec" });
  assert.equal(get().edges.length, 1);
  assert.equal(get().dirty, true);

  slice.undoGraphEdit();
  assert.equal(get().edges.length, 0);
  slice.redoGraphEdit();
  assert.equal(get().edges.length, 1);
});

test("drag undo restores document position while preserving live node status", () => {
  const { get, slice } = makeSliceState([{
    id: "agent",
    type: "loorsNode",
    position: { x: 0, y: 0 },
    data: { kind: "agent", title: "Agent", status: "running", statusMessage: "Working", config: {} },
  }]);

  slice.onNodesChange([{ id: "agent", type: "position", position: { x: 30, y: 20 }, dragging: true }]);
  slice.onNodesChange([{ id: "agent", type: "position", position: { x: 30, y: 20 }, dragging: false }]);
  assert.deepEqual(get().nodes[0].position, { x: 30, y: 20 });
  slice.undoGraphEdit();
  assert.deepEqual(get().nodes[0].position, { x: 0, y: 0 });
  assert.equal(get().nodes[0].data.status, "running");
  assert.equal(get().nodes[0].data.statusMessage, "Working");
});

test("custom node and resource actions are graph edits with undoable state", () => {
  const { get, slice } = makeSliceState([{
    id: "agent",
    type: "loorsNode",
    position: { x: 400, y: 120 },
    data: { kind: "agent", title: "Agent", status: "idle", config: {} },
  }]);
  slice.addCustomNodeToCanvas({
    id: "review",
    label: "Review",
    category: "quality",
    accent: "violet",
    description: "Review text",
    runner: "shell",
    commandTemplate: "echo {{input}}",
    promptTemplate: "",
    httpMethod: "GET",
    httpUrl: "",
    httpHeaders: "",
    httpBody: "",
    branchOnExit: true,
    fields: [{ key: "limit", label: "Limit", fieldType: "number", defaultValue: "3" }],
  });
  const custom = get().nodes.find((node) => node.data.kind === "custom");
  assert.equal(custom.data.config.customNodeId, "review");
  assert.equal(custom.data.config.limit, 3);
  assert.equal(get().dirty, true);

  slice.attachResourceToNode("agent", "skill");
  assert.equal(get().nodes.some((node) => node.data.kind === "skill"), true);
  assert.equal(get().edges.at(-1).target, "agent");
  slice.undoGraphEdit();
  assert.equal(get().nodes.some((node) => node.data.kind === "skill"), false);
});

const agent = (config = {}) => ({
  id: "agent", type: "loorsNode", position: { x: 0, y: 0 },
  data: { kind: "agent", title: "Agent", status: "idle", config },
});

test("typing in a field is one step to undo, and each checkbox is its own", () => {
  const { get, slice } = makeSliceState([agent({ role: "" })]);
  for (const role of ["a", "ab", "abc"]) slice.updateNodeConfig("agent", { role });
  slice.updateNodeTitle("agent", "Writer");
  slice.updateNodeConfig("agent", { web: true });
  slice.updateNodeConfig("agent", { web: false });
  slice.undoGraphEdit();
  assert.equal(get().nodes[0].data.config.web, true);
  slice.undoGraphEdit();
  slice.undoGraphEdit();
  assert.equal(get().nodes[0].data.title, "Agent");
  assert.equal(get().nodes[0].data.config.role, "abc");
  slice.undoGraphEdit();
  assert.equal(get().nodes[0].data.config.role, "");
  slice.redoGraphEdit();
  slice.updateNodeConfig("agent", { role: "abcd" });
  slice.undoGraphEdit();
  assert.equal(get().nodes[0].data.config.role, "abc");
});

test("nodes added in the same instant have different ids", () => {
  const { get, slice } = makeSliceState();
  for (let index = 0; index < 20; index += 1) slice.addNode("agent");
  assert.equal(new Set(get().nodes.map((node) => node.id)).size, 20);
});

test("a copy is named in the language of the app", () => {
  const { get, slice } = makeSliceState([agent()]);
  slice.duplicateNode("agent");
  assert.equal(get().nodes.at(-1).data.title, "Agent (copy)");
});
