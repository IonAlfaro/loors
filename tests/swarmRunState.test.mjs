import assert from "node:assert/strict";
import test from "node:test";
import { appendSwarmMessage, beginSwarmRun, putSwarmAgent } from "../src/store/swarmRunState.ts";

test("interleaved runs on one tab keep messages and agents under their run IDs", () => {
  let runs = {};
  let latest = {};
  ({ runsByTab: runs, latestRunByTab: latest } = beginSwarmRun(runs, latest, "tab-1", "run-a"));
  let first = appendSwarmMessage(runs, latest, "tab-1", "run-a", { id: "a1", nodeId: "swarm", seq: 1, from: "A", mentions: [], content: "first", timestamp: "t1" });
  runs = first.runsByTab;
  latest = first.latestRunByTab;
  ({ runsByTab: runs, latestRunByTab: latest } = beginSwarmRun(runs, latest, "tab-1", "run-b"));
  const second = appendSwarmMessage(runs, latest, "tab-1", "run-b", { id: "b1", nodeId: "swarm", seq: 1, from: "B", mentions: [], content: "second", timestamp: "t2" });
  runs = second.runsByTab;
  latest = second.latestRunByTab;

  const lateFirst = putSwarmAgent(runs, latest, "tab-1", "run-a", { nodeId: "swarm", agentId: "worker-a", agentName: "Worker A", role: "review", status: "done", summary: "finished" });
  assert.equal(lateFirst.selected, false);
  assert.deepEqual(lateFirst.runsByTab["tab-1"]["run-a"].messages.map((message) => message.content), ["first"]);
  assert.deepEqual(lateFirst.runsByTab["tab-1"]["run-b"].messages.map((message) => message.content), ["second"]);
  assert.equal(lateFirst.runsByTab["tab-1"]["run-a"].agents["swarm::worker-a"].status, "done");
  assert.equal(lateFirst.latestRunByTab["tab-1"], "run-b");
});

test("runs on different tabs remain independent", () => {
  const first = beginSwarmRun({}, {}, "tab-a", "run-a");
  const second = beginSwarmRun(first.runsByTab, first.latestRunByTab, "tab-b", "run-b");
  assert.deepEqual(Object.keys(second.runsByTab), ["tab-a", "tab-b"]);
  assert.equal(second.latestRunByTab["tab-a"], "run-a");
  assert.equal(second.latestRunByTab["tab-b"], "run-b");
});
