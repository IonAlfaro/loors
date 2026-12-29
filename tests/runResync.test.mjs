import assert from "node:assert/strict";
import test from "node:test";
import { resyncRuns } from "../src/store/runResync.ts";

const tab = (id, extra = {}) => ({
  id, runStatus: "running", activeRunId: `run-${id}`, pendingGates: [],
  nodes: [{ id: "n1", data: { status: "running" } }, { id: "n2", data: { status: "success" } }],
  ...extra,
});
const row = (status) => ({ status, summary: "the end", totalIterations: 4 });

async function resync(tabs, answers) {
  const events = [];
  const asked = [];
  await resyncRuns(() => tabs, async (cmd, args) => {
    asked.push(args?.runId ?? cmd);
    return cmd === "get_run" ? answers[args.runId] ?? null : answers.gates ?? [];
  }, (event) => events.push(event));
  return { events, asked };
}

test("a run that ended while disconnected is shown as ended, without steps left running", async () => {
  const { events } = await resync([tab("a")], { "run-a": row("completed") });
  assert.deepEqual(events.map((e) => [e.type, e.tabId, e.node_id ?? e.outcome]), [
    ["node_status", "a", "n1"],
    ["run_finished", "a", "completed"],
  ]);
  assert.equal(events[1].summary, "the end");
  assert.equal(events[1].total_iterations, 4);
});

test("a run cut by a server restart does not stay running", async () => {
  const { events } = await resync([tab("a")], { "run-a": row("interrupted") });
  assert.equal(events.at(-1).outcome, "failed");
});

test("runs still going, unknown or already ended are left alone", async () => {
  const { events, asked } = await resync(
    [tab("a"), tab("b"), tab("c", { runStatus: "completed" }), tab("d", { activeRunId: null })],
    { "run-a": row("running") },
  );
  assert.deepEqual(events, []);
  assert.deepEqual(asked, ["run-a", "list_pending_gates", "run-b"]);
});

test("an approval requested while disconnected appears", async () => {
  const gates = [{ run_id: "other", request_id: "x" }, { run_id: "run-a", request_id: "r1" }];
  const { events } = await resync([tab("a")], { "run-a": row("waiting_human"), gates });
  assert.deepEqual(events, [{ type: "human_gate_waiting", tabId: "a", run_id: "run-a", request_id: "r1" }]);
});

test("an approval answered elsewhere while disconnected closes, one still open in a branch stays", async () => {
  const waiting = tab("a", { pendingGates: [{ requestId: "r1" }] });
  const answered = await resync([waiting], { "run-a": row("running"), gates: [] });
  assert.deepEqual(answered.events, [{ type: "human_gate_resolved", tabId: "a", run_id: "run-a", request_id: "r1" }]);

  const inBranch = [{ run_id: "run-a-m1", request_id: "r1" }];
  assert.deepEqual((await resync([waiting], { "run-a": row("running"), gates: inBranch })).events, []);

  const next = [{ run_id: "run-a", request_id: "r2" }];
  const { events } = await resync([waiting], { "run-a": row("waiting_human"), gates: next });
  assert.deepEqual(events.map((e) => [e.type, e.request_id]), [["human_gate_resolved", "r1"], ["human_gate_waiting", "r2"]]);
});

test("approvals that several branches asked for while disconnected all appear, once each", async () => {
  const gates = [
    { run_id: "run-a-m1", request_id: "r1" },
    { run_id: "run-a-m2", request_id: "r2" },
    { run_id: "run-ab", request_id: "another run" },
  ];
  const shown = tab("a", { pendingGates: [{ requestId: "r1" }] });
  const { events } = await resync([shown], { "run-a": row("running"), gates });
  assert.deepEqual(events.map((e) => [e.type, e.request_id]), [["human_gate_waiting", "r2"]]);
});

test("an old answer does not end the run that started in the meantime", async () => {
  let current = [tab("a")];
  const events = [];
  await resyncRuns(() => current, async () => {
    current = [tab("a", { activeRunId: "run-new" })];
    return row("completed");
  }, (event) => events.push(event));
  assert.deepEqual(events, []);
});
