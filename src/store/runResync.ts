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
 * the runs shown as going on really are, and applies the end or the approval that was missed.
 */
export async function resyncRuns(
  tabs: () => HarnessTabState[],
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>,
  apply: (event: EngineEvent & { tabId?: string }) => void,
): Promise<void> {
  for (const { id: tabId, runStatus, activeRunId: runId } of tabs()) {
    if (runStatus !== "running" || !runId) continue;
    const run = await invoke<StoredRun | null>("get_run", { runId });
    if (!run) continue;
    const gate = run.status === "waiting_human"
      ? (await invoke<GateEvent[]>("list_pending_gates")).find((pending) => pending.run_id === runId)
      : undefined;
    // Events keep arriving while the server answers: the tab may have moved on.
    const tab = tabs().find((candidate) => candidate.id === tabId);
    if (tab?.activeRunId !== runId || tab.runStatus !== "running") continue;
    if (gate && !tab.pendingGate) apply({ ...gate, type: "human_gate_waiting", tabId });
    const outcome = OUTCOMES[run.status];
    if (!outcome) continue;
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
