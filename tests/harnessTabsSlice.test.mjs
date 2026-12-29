import assert from "node:assert/strict";
import test from "node:test";
import { createHarnessTabsSlice } from "../src/store/harnessTabsSlice.ts";

const makeTab = (id, runId = null) => ({
  id,
  workflowName: `workflow-${id}`,
  savedLibraryName: null,
  dirty: false,
  nodes: [{ id: `node-${id}`, position: { x: 0, y: 0 }, data: { kind: "agent", status: "idle", config: {} } }],
  edges: [],
  selectedNodeId: null,
  runStatus: runId ? "running" : "idle",
  activeRunId: runId,
  nodeResults: {},
  currentIteration: 0,
  maxIterations: null,
  runSummary: null,
  activeActivity: null,
  logs: [],
  pendingGate: null,
});

function makeSliceState() {
  const active = makeTab("active");
  const background = makeTab("background", "run-background");
  let state = {
    ...active,
    activeHarnessTabId: active.id,
    harnessTabs: [active, background],
    activeModelPath: "",
    savedWorkflowNames: [],
    cloudReviewByTab: { background: ["model"] },
    swarmAgents: {},
    swarmMessages: [],
    swarmByTab: {
      background: { "run-background": { agents: { worker: { status: "done" } }, messages: [{ id: "msg" }] } },
    },
    swarmLatestRunByTab: { background: "run-background" },
  };
  const set = (patch) => {
    state = { ...state, ...(typeof patch === "function" ? patch(state) : patch) };
  };
  const get = () => state;
  const slice = createHarnessTabsSlice(set, get, {});
  state = { ...state, ...slice };
  return { get: () => state, slice };
}

test("switching tabs restores their document, run and swarm projections", () => {
  const { get, slice } = makeSliceState();
  slice.switchHarnessTab("background");
  assert.equal(get().activeHarnessTabId, "background");
  assert.equal(get().workflowName, "workflow-background");
  assert.equal(get().activeRunId, "run-background");
  assert.deepEqual(get().swarmAgents, { worker: { status: "done" } });
  assert.deepEqual(get().swarmMessages, [{ id: "msg" }]);
  assert.equal(get().harnessTabs[0].id, "active");
});

test("closing a background tab removes its tab scoped review and swarm state", () => {
  const { get, slice } = makeSliceState();
  slice.closeHarnessTab("background");
  assert.equal(get().activeHarnessTabId, "active");
  assert.deepEqual(get().harnessTabs.map((tab) => tab.id), ["active"]);
  assert.equal("background" in get().cloudReviewByTab, false);
  assert.equal("background" in get().swarmByTab, false);
  assert.equal("background" in get().swarmLatestRunByTab, false);
});

test("closing the last tab leaves Studio with no harness loaded", () => {
  const { get, slice } = makeSliceState();
  slice.closeHarnessTab("background");
  slice.closeHarnessTab("active");
  assert.deepEqual(get().harnessTabs, []);
  assert.equal(get().activeHarnessTabId, "");
  assert.deepEqual(get().nodes, []);
  assert.equal(get().dirty, false);
  assert.equal(get().runStatus, "idle");
  // A new harness can be opened again afterwards.
  slice.createHarnessTab();
  assert.equal(get().harnessTabs.length, 1);
  assert.equal(get().activeHarnessTabId, get().harnessTabs[0].id);
  assert.ok(get().nodes.length > 0);
});
