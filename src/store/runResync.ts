import type { EngineEvent } from "../types/graph";
import type { HarnessTabState } from "./harnessRunState";

interface StoredRun {
  status: string;
  summary: string;
  totalIterations: number;
}

type GateEvent = Extract<EngineEvent, { type: "human_gate_waiting" }>;
type FinishedEvent = Extract<EngineEvent, { type: "run_finished" }>;

const OUTCOMES: Record<string, FinishedEvent["outcome"]> = {
  completed: "completed",
  exhausted: "exhausted",
  failed: "failed",
  cancelled: "cancelled",
  // The server restarted halfway: this run will not send anything else.
  interrupted: "failed",
};

/**
 * The live events of a run may be lost while the web panel is disconnected. Asks the server how
 * the runs shown as going on really are, and applies what was missed: the end, an approval that
 * was requested or one that was answered elsewhere.
 */
export async function resyncRuns(
  tabs: () => HarnessTabState[],
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>,
  apply: (event: EngineEvent & { tabId?: string }) => void,
): Promise<void> {
  for (const { id: tabId, runStatus, activeRunId: runId, pendingGates: shown } of tabs()) {
    if (runStatus !== "running" || !runId) continue;
    const run = await invoke<StoredRun | null>("get_run", { runId });
    if (!run) continue;
    const outcome = OUTCOMES[run.status];
    // The end of a run already closes its approvals.
    const gates = outcome ? [] : await invoke<GateEvent[]>("list_pending_gates");
    // Events keep arriving while the server answers: the tab may have moved on.
    const tab = tabs().find((candidate) => candidate.id === tabId);
    if (tab?.activeRunId !== runId || tab.runStatus !== "running") continue;
    if (!outcome) {
      for (const { requestId } of shown) {
        if (gates.some((gate) => gate.request_id === requestId)) continue;
        apply({ type: "human_gate_resolved", tabId, run_id: runId, request_id: requestId });
      }
      for (const gate of gates) {
        // A branch or a sub-workflow has a run of its own, named after the one it belongs to.
        if (gate.run_id !== runId && !gate.run_id.startsWith(`${runId}-`)) continue;
        if (tab.pendingGates.some((known) => known.requestId === gate.request_id)) continue;
        apply({ ...gate, type: "human_gate_waiting", tabId });
      }
      continue;
    }
    for (const node of tab.nodes) {
      if (node.data.status !== "running") continue;
      apply({
        type: "node_status", tabId, run_id: runId, node_id: node.id,
        status: "idle", iteration: run.totalIterations, message: null,
      });
    }
    apply({
      type: "run_finished", tabId, run_id: runId, outcome,
      total_iterations: run.totalIterations, summary: run.summary,
    });
  }
}
