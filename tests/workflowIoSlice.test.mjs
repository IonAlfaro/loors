import assert from "node:assert/strict";
import test from "node:test";
import { createWorkflowIoSlice } from "../src/store/workflowIoSlice.ts";

const initialTab = {
  id: "tab-1",
  workflowName: "before",
  savedLibraryName: "library",
  dirty: false,
  nodes: [],
  edges: [],
  selectedNodeId: "keep-me",
  runStatus: "running",
  activeRunId: "run-1",
  nodeResults: { old: { output: "stale" } },
  currentIteration: 2,
  maxIterations: 4,
  runSummary: null,
  activeActivity: "working",
  logs: [],
  pendingGate: { id: "gate" },
};

function makeStore() {
  let state = {
    ...initialTab,
    harnessTabs: [initialTab],
    activeHarnessTabId: initialTab.id,
    activeModelPath: "C:/models/coder.gguf",
    cloudReviewByTab: { "tab-1": ["cloud::openai::old"] },
    architectEpochByTab: {},
    bumpArchitectEpoch: (tabId) => {
      state = { ...state, architectEpochByTab: { ...state.architectEpochByTab, [tabId]: (state.architectEpochByTab[tabId] ?? 0) + 1 } };
    },
  };
  const set = (patch) => {
    state = { ...state, ...(typeof patch === "function" ? patch(state) : patch) };
  };
  const get = () => state;
  const slice = createWorkflowIoSlice(set, get, {});
  return { get, slice };
}

test("workflow export emits the current versioned document", () => {
  const { get, slice } = makeStore();
  get().nodes.push({ id: "node-1" });
  get().edges.push({ id: "edge-1" });
  assert.deepEqual(slice.exportWorkflow(), {
    schemaVersion: 1,
    name: "before",
    nodes: [{ id: "node-1" }],
    edges: [{ id: "edge-1" }],
  });
});

test("workflow import resets execution and records external cloud review", () => {
  const { get, slice } = makeStore();
  const importedNode = {
    id: "model-1",
    data: {
      kind: "local_model",
      title: "Local Model",
      config: { modelPath: "models/qwen2.5-coder-7b-instruct-q4_k_m.gguf" },
      status: "done",
    },
  };
  slice.importWorkflow(
    {
      name: "imported",
      nodes: [importedNode, { id: "agent-1", data: { kind: "agent", config: { modelPath: "cloud::openai::gpt-4.1" } } }],
      edges: [],
    },
    null,
    { external: true },
  );
  assert.equal(get().workflowName, "imported");
  assert.equal(get().savedLibraryName, null);
  assert.equal(get().dirty, false);
  assert.equal(get().nodes[0].data.config.modelPath, "C:/models/coder.gguf");
  assert.equal(get().nodes[0].data.status, "idle");
  assert.deepEqual(get().cloudReviewByTab["tab-1"], ["cloud::openai::gpt-4.1"]);
  assert.equal(get().activeRunId, null);
  assert.deepEqual(get().nodeResults, {});
  assert.equal(get().selectedNodeId, null);
  assert.equal(get().harnessTabs[0].workflowName, "imported");
});

test("opening or importing a workflow resets the Designer conversation, but its own proposals do not", () => {
  const { get, slice } = makeStore();
  const file = { schemaVersion: 1, name: "other", nodes: [], edges: [] };
  slice.importWorkflow(file, "other");
  assert.equal(get().architectEpochByTab["tab-1"], 1);
  slice.importWorkflow(file, null, { preserveModels: true, preserveSelection: true });
  assert.equal(get().architectEpochByTab["tab-1"], 1);
});
