import assert from "node:assert/strict";
import test from "node:test";
import { HARNESS_TEMPLATES } from "../src/templates/harnesses.ts";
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
    savedWorkflowNames: [],
    createHarnessTab: () => {},
  };
  const set = (patch) => {
    state = { ...state, ...(typeof patch === "function" ? patch(state) : patch) };
  };
  const get = () => state;
  const slice = createWorkflowLifecycleSlice(set, get, {});
  return { get, slice };
}

test("a template keeps the workspace and the model of the workflow it was opened from", () => {
  const { get, slice } = makeStore();
  slice.loadTemplate(HARNESS_TEMPLATES[0].id);
  assert.equal(get().nodes.find((node) => node.data.kind === "task_input").data.config.workspace, "C:/project");
  const model = get().nodes.find((node) => node.data.kind === "local_model").data;
  assert.equal(model.config.modelPath, "C:/models/coder.gguf");
  assert.equal(model.title, "coder");
});
