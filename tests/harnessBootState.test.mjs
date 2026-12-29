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
  pendingGates: [],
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
      nodes: [{ id: "n1", position: { x: 0, y: 0 }, data: { kind: "agent", title: "Agent", status: "running", statusMessage: "old" } }],
      edges: [],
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
  assert.deepEqual(loadInitialTabsState(fallback, () => storage), { tabs: [fallback], activeId: fallback.id, rejected: [] });
  assert.deepEqual(loadInitialTabsState(fallback, () => { throw new Error("storage unavailable"); }), { tabs: [fallback], activeId: fallback.id, rejected: [] });
});

test("a draft using an unknown node kind is dropped with a reason instead of being restored", () => {
  const storage = storageWith(new Map([[TABS_STORAGE_KEY, JSON.stringify({
    activeId: "tab-bad",
    tabs: [
      { id: "tab-bad", workflowName: "from-a-newer-version", savedLibraryName: null, nodes: [{ id: "n1", position: { x: 0, y: 0 }, data: { kind: "node_from_the_future", title: "X" } }], edges: [] },
      { id: "tab-ok", workflowName: "fine", savedLibraryName: null, nodes: [{ id: "n1", position: { x: 0, y: 0 }, data: { kind: "agent", title: "Agent" } }], edges: [] },
    ],
  })]]));
  const loaded = loadInitialTabsState(fallback, () => storage);
  assert.deepEqual(loaded.tabs.map((tab) => tab.id), ["tab-ok"]);
  assert.equal(loaded.activeId, "tab-ok");
  assert.equal(loaded.rejected.length, 1);
  assert.equal(loaded.rejected[0].name, "from-a-newer-version");
  assert.match(loaded.rejected[0].reason, /node_from_the_future/);
});

test("cloud review hydration keeps only known tabs and string model paths", () => {
  const storage = storageWith(new Map([[CLOUD_REVIEW_STORAGE_KEY, JSON.stringify({
    "tab-1": ["cloud::openai::model", 42],
    removed: ["cloud::old::model"],
    empty: [],
  })]]));
  assert.deepEqual(loadCloudReview(["tab-1", "empty"], () => storage), { "tab-1": ["cloud::openai::model"] });
});
test("an empty saved tab list with no active tab restores to nothing loaded", () => {
  const empty = loadInitialTabsState(fallback, () => storageWith(new Map([
    [TABS_STORAGE_KEY, JSON.stringify({ activeId: "", tabs: [] })],
  ])));
  assert.deepEqual(empty.tabs, []);
  assert.equal(empty.activeId, "");
  const legacy = loadInitialTabsState(fallback, () => storageWith(new Map([
    [TABS_STORAGE_KEY, JSON.stringify({ activeId: "x", tabs: [] })],
  ])));
  assert.equal(legacy.tabs[0].id, "tab-fallback");
});

test("a draft whose node has no place or settings opens with both", () => {
  const storage = storageWith(new Map([[TABS_STORAGE_KEY, JSON.stringify({
    activeId: "tab-1",
    tabs: [{ id: "tab-1", workflowName: "w", nodes: [{ id: "n1", data: { kind: "agent", title: "Agent" } }] }],
  })]]));
  const [node] = loadInitialTabsState(fallback, () => storage).tabs[0].nodes;
  assert.ok(Number.isFinite(node.position.x) && Number.isFinite(node.position.y));
  assert.deepEqual(node.data.config, {});
});
