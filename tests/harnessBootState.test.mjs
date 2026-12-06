import assert from "node:assert/strict";
import test from "node:test";
import { CLOUD_REVIEW_STORAGE_KEY, TABS_STORAGE_KEY } from "../src/store/harnessPersistence.ts";
import { loadCloudReview, loadInitialTabsState } from "../src/store/harnessBootState.ts";

const fallback = {
  id: "tab-fallback",
  workflowName: "default",
  savedLibraryName: null,
  dirty: false,
  nodes: [],
  edges: [],
  selectedNodeId: null,
  runStatus: "idle",
  activeRunId: null,
  nodeResults: {},
  currentIteration: 0,
  maxIterations: null,
  runSummary: null,
  activeActivity: null,
  logs: [],
  pendingGate: null,
};

function storageWith(values) {
  return { getItem: (key) => values.get(key) ?? null };
}

test("tab hydration restores documents but discards transient run and selection state", () => {
  const storage = storageWith(new Map([[TABS_STORAGE_KEY, JSON.stringify({
    activeId: "tab-1",
    tabs: [{
      id: "tab-1",
      workflowName: "saved",
      savedLibraryName: "library",
      dirty: true,
      nodes: [{ id: "n1", data: { kind: "agent", status: "running", statusMessage: "old" } }],
      edges: [{ id: "e1" }],
    }],
  })]]));
  const loaded = loadInitialTabsState(fallback, () => storage);
  assert.equal(loaded.activeId, "tab-1");
  assert.equal(loaded.tabs[0].workflowName, "saved");
  assert.equal(loaded.tabs[0].dirty, true);
  assert.equal(loaded.tabs[0].runStatus, "idle");
  assert.equal(loaded.tabs[0].activeRunId, null);
  assert.equal(loaded.tabs[0].selectedNodeId, null);
  assert.equal(loaded.tabs[0].nodes[0].data.status, "idle");
  assert.equal(loaded.tabs[0].nodes[0].data.statusMessage, null);
});

test("invalid storage falls back to the starter tab without throwing", () => {
  const storage = storageWith(new Map([[TABS_STORAGE_KEY, "{" ]]));
  assert.deepEqual(loadInitialTabsState(fallback, () => storage), { tabs: [fallback], activeId: fallback.id });
  assert.deepEqual(loadInitialTabsState(fallback, () => { throw new Error("storage unavailable"); }), { tabs: [fallback], activeId: fallback.id });
});

test("cloud review hydration keeps only known tabs and string model paths", () => {
  const storage = storageWith(new Map([[CLOUD_REVIEW_STORAGE_KEY, JSON.stringify({
    "tab-1": ["cloud::openai::model", 42],
    removed: ["cloud::old::model"],
    empty: [],
  })]]));
  assert.deepEqual(loadCloudReview(["tab-1", "empty"], () => storage), { "tab-1": ["cloud::openai::model"] });
});