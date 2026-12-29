import assert from "node:assert/strict";
import test from "node:test";
import { createWorkflowLifecycleSlice } from "../src/store/workflowLifecycleSlice.ts";

function makeStore() {
  const active = {
    id: "tab-1",
    workflowName: "before",
    savedLibraryName: "saved",
    dirty: true,
    nodes: [
      { id: "task", data: { kind: "task_input", config: { workspace: "C:/project" } } },
      { id: "model", data: { kind: "local_model", title: "coder.gguf", config: { modelPath: "C:/models/coder.gguf" } } },
    ],
    edges: [],
    selectedNodeId: "task",
    runStatus: "running",
    activeRunId: "run-1",
    nodeResults: { task: { output: "old" } },
    currentIteration: 1,
    maxIterations: 4,
    runSummary: "old summary",
    activeActivity: "working",
    logs: [],
    pendingGates: [{ id: "gate" }],
  };
  let state = {
    ...active,
    harnessTabs: [active],
    activeHarnessTabId: active.id,
    activeModelPath: "",
    architectEpochByTab: {},
    bumpArchitectEpoch: (tabId) => {
      state = { ...state, architectEpochByTab: { ...state.architectEpochByTab, [tabId]: (state.architectEpochByTab[tabId] ?? 0) + 1 } };
    },
  };
  const set = (patch) => {
    state = { ...state, ...(typeof patch === "function" ? patch(state) : patch) };
  };
  const get = () => state;
  const slice = createWorkflowLifecycleSlice(set, get, {});
  return { get, slice };
}

test("new workflow preserves the workspace and selected model while clearing run state", () => {
  const { get, slice } = makeStore();
  slice.newWorkflow();
  assert.equal(get().workflowName, "nuevo-flujo");
  assert.equal(get().nodes.find((node) => node.data.kind === "task_input").data.config.workspace, "C:/project");
  assert.equal(get().nodes.find((node) => node.data.kind === "local_model").data.config.modelPath, "C:/models/coder.gguf");
  assert.equal(get().runStatus, "idle");
  assert.equal(get().runSummary, null);
  assert.deepEqual(get().pendingGates, []);
  assert.equal(get().harnessTabs[0].workflowName, "nuevo-flujo");
});

test("a new workflow in a tab drops the Workflow Designer conversation of the old one", () => {
  const { get, slice } = makeStore();
  slice.newWorkflow();
  assert.equal(get().architectEpochByTab["tab-1"], 1);
});
