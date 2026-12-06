import assert from "node:assert/strict";
import test from "node:test";
import { createHarnessRunSlice } from "../src/store/harnessRunSlice.ts";

const makeTab = (id) => ({
  id,
  workflowName: id,
  savedLibraryName: null,
  dirty: false,
  nodes: [{ id: `${id}-agent`, data: { title: "Agent", kind: "agent", status: "idle", statusMessage: null, config: {} } }],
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
});

function makeSliceState() {
  let state = {
    ...makeTab("tab-a"),
    activeHarnessTabId: "tab-a",
    harnessTabs: [makeTab("tab-a"), makeTab("tab-b")],
    loadedModelName: null,
    loadedContextSize: null,
    swarmAgents: {},
    swarmMessages: [],
    swarmByTab: {},
    swarmLatestRunByTab: {},
  };
  const set = (patch) => {
    state = { ...state, ...(typeof patch === "function" ? patch(state) : patch) };
  };
  const get = () => state;
  const slice = createHarnessRunSlice(set, get, {});
  state = { ...state, ...slice };
  return { get: () => state, slice };
}

test("background run events update only their tab and preserve the active canvas", () => {
  const { get, slice } = makeSliceState();
  const activeNodes = get().nodes;
  slice.applyEngineEvent({ type: "run_started", run_id: "run-b", workflow_name: "tab-b", tabId: "tab-b" });
  assert.equal(get().harnessTabs[1].activeRunId, "run-b");
  assert.equal(get().harnessTabs[1].runStatus, "running");
  assert.equal(get().activeHarnessTabId, "tab-a");
  assert.equal(get().nodes, activeNodes);

  slice.applyEngineEvent({
    type: "swarm_agent_status", run_id: "run-b", node_id: "swarm", agent_id: "worker", agent_name: "Worker",
    role: "review", status: "done", summary: "checked", tabId: "tab-b",
  });
  assert.equal(get().swarmByTab["tab-b"]["run-b"].agents["swarm::worker"].status, "done");
  assert.deepEqual(get().swarmAgents, {});
});

test("active run start selects a fresh swarm history for its run", () => {
  const { get, slice } = makeSliceState();
  slice.applyEngineEvent({ type: "run_started", run_id: "run-a", workflow_name: "tab-a" });
  assert.equal(get().activeRunId, "run-a");
  assert.equal(get().swarmLatestRunByTab["tab-a"], "run-a");
  assert.deepEqual(get().swarmAgents, {});
  assert.deepEqual(get().swarmMessages, []);
});
