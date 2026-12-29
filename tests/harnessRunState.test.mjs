import assert from "node:assert/strict";
import test from "node:test";
import { applyEventToTabState, replaceRun } from "../src/store/harnessRunState.ts";

const tab = {
  id: "tab-1",
  workflowName: "Example",
  savedLibraryName: null,
  dirty: true,
  nodes: [{ id: "agent", data: { title: "Agent", status: "idle", statusMessage: null } }],
  edges: [],
  selectedNodeId: null,
  runStatus: "running",
  activeRunId: "run-1",
  nodeResults: {},
  currentIteration: 1,
  maxIterations: null,
  runSummary: null,
  activeActivity: null,
  logs: [],
  pendingGates: [],
};

test("execution events stay tied to the active run and reject older node steps", () => {
  const staleRun = applyEventToTabState(tab, {
    type: "node_result", run_id: "run-old", node_id: "agent", status: "success", iteration: 1,
    step: 4, out_port: "exec", value_port: null, value_preview: "old", value_truncated: false,
  });
  assert.equal(staleRun, tab);

  const current = applyEventToTabState(tab, {
    type: "node_result", run_id: "run-1", node_id: "agent", status: "success", iteration: 1,
    step: 2, out_port: "exec", value_port: null, value_preview: "current", value_truncated: false,
  });
  assert.equal(current.nodeResults.agent.value_preview, "current");
  const olderStep = applyEventToTabState(current, {
    type: "node_result", run_id: "run-1", node_id: "agent", status: "error", iteration: 1,
    step: 1, out_port: null, value_port: null, value_preview: "stale", value_truncated: false,
  });
  assert.equal(olderStep, current);
});

test("gate, status, and finish transitions update only the execution snapshot", () => {
  const running = applyEventToTabState(tab, {
    type: "node_status", run_id: "run-1", node_id: "agent", status: "running", iteration: 3, message: "thinking",
  });
  assert.equal(running.activeActivity, "Agent · thinking");
  assert.equal(running.nodes[0].data.statusMessage, "thinking");
  assert.equal(tab.nodes[0].data.status, "idle");

  const waiting = applyEventToTabState(running, {
    type: "human_gate_waiting", request_id: "gate-1", run_id: "run-1", node_id: "gate", node_title: "Review",
    iteration: 3, message: "Approve?", git_diff: "diff", four_eyes: true,
  });
  const escalated = applyEventToTabState(waiting, {
    type: "human_gate_sla", request_id: "gate-1", run_id: "run-1", node_id: "gate", node_title: "Review",
    stage: "escalated", message: "Escalated",
  });
  assert.equal(escalated.pendingGates[0].slaStage, "escalated");

  const answered = (request_id) => applyEventToTabState(escalated, { type: "human_gate_resolved", request_id, run_id: "run-1" });
  assert.equal(answered("another"), escalated);
  assert.deepEqual(answered("gate-1").pendingGates, []);
  assert.equal(answered("gate-1").runStatus, "running");

  const finished = applyEventToTabState(escalated, {
    type: "run_finished", run_id: "run-1", outcome: "completed", total_iterations: 3, summary: "done",
  });
  assert.equal(finished.runStatus, "completed");
  assert.equal(finished.runSummary, "done");
  assert.equal(finished.activeActivity, null);
  assert.deepEqual(finished.pendingGates, []);
});

test("starting a run clears old results and initializes its execution identity", () => {
  const previous = { ...tab, nodeResults: { stale: { step: 1 } }, runSummary: "old" };
  const next = applyEventToTabState(previous, { type: "run_started", run_id: "run-2", workflow_name: "Example" });
  assert.equal(next.activeRunId, "run-2");
  assert.equal(next.runStatus, "running");
  assert.deepEqual(next.nodeResults, {});
  assert.equal(next.currentIteration, 1);
  assert.equal(next.runSummary, null);
});

test("a tab that reloaded mid-run adopts the live run so it shows Stop, not Run", () => {
  const reloaded = { ...tab, runStatus: "idle", activeRunId: null, logs: [] };
  const adopted = applyEventToTabState(reloaded, {
    type: "node_log", run_id: "run-live", node_id: "agent", node_title: "Agent",
    iteration: 1, stream: "stdout", text: "working",
  });
  assert.equal(adopted.runStatus, "running");
  assert.equal(adopted.activeRunId, "run-live");

  const finished = applyEventToTabState(adopted, {
    type: "run_finished", run_id: "run-live", outcome: "success", total_iterations: 1, summary: "ok",
  });
  const stray = applyEventToTabState(finished, {
    type: "node_log", run_id: "run-live", node_id: "agent", node_title: "Agent",
    iteration: 1, stream: "stdout", text: "late",
  });
  assert.equal(stray.runStatus, "success");
});

test("approvals asked at once by parallel branches are kept and answered one by one", () => {
  const ask = (from, request_id) => applyEventToTabState(from, {
    type: "human_gate_waiting", request_id, run_id: `run-1-${request_id}`, node_id: "gate", node_title: "Review",
    iteration: 1, message: "Check", git_diff: "",
  });
  const ids = (at) => at.pendingGates.map((gate) => gate.requestId);
  const both = ask(ask(ask(tab, "m1"), "m2"), "m1");
  assert.deepEqual(ids(both), ["m1", "m2"]);
  const late = applyEventToTabState(both, { type: "human_gate_sla", request_id: "m2", run_id: "run-1-m2", node_id: "gate", node_title: "Review", stage: "reminder", message: "Check" });
  assert.deepEqual(late.pendingGates.map((gate) => gate.slaStage), [undefined, "reminder"]);
  assert.deepEqual(ids(applyEventToTabState(late, { type: "human_gate_resolved", request_id: "m1", run_id: "run-1-m1" })), ["m2"]);
});

test("what a stopped run still says does not touch the one started after it", () => {
  replaceRun("run-stopped");
  const starting = { ...tab, activeRunId: null };
  const late = [
    { type: "run_finished", run_id: "run-stopped", outcome: "cancelled", total_iterations: 1, summary: "Stopped" },
    { type: "node_status", run_id: "run-stopped-A", node_id: "agent", status: "running", iteration: 1, message: null },
  ];
  for (const event of late) assert.equal(applyEventToTabState(starting, event), starting);

  const failed = applyEventToTabState(starting, {
    type: "run_finished", run_id: "local", outcome: "failed", total_iterations: 0, summary: "No engine",
  });
  assert.equal(failed.runStatus, "failed");

  const resumed = applyEventToTabState({ ...tab, activeRunId: null, runStatus: "idle" }, {
    type: "run_resumed", run_id: "run-stopped", workflow_name: "Example", from_node: "agent", step: 1,
  });
  assert.equal(resumed.activeRunId, "run-stopped");
  assert.equal(resumed.runStatus, "running");
});
