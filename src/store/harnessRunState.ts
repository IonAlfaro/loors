import type {
  EngineEvent,
  HumanGatePrompt,
  LoorsFlowEdge,
  LoorsFlowNode,
  NodeExecutionResult,
  RunLogEntry,
  RunStatus,
} from "../types/graph";

/** Name of the canvas that opens with the app, a basic workflow. */
export const FIRST_WORKFLOW_NAME = "first-workflow";

/** Execution state attached to one open Studio document. */
export interface HarnessTabState {
  id: string;
  workflowName: string;
  savedLibraryName: string | null;
  dirty: boolean;
  nodes: LoorsFlowNode[];
  edges: LoorsFlowEdge[];
  selectedNodeId: string | null;
  runStatus: RunStatus;
  activeRunId: string | null;
  nodeResults: Record<string, NodeExecutionResult>;
  currentIteration: number;
  maxIterations: number | null;
  runSummary: string | null;
  activeActivity: string | null;
  logs: RunLogEntry[];
  /** Approvals waiting for an answer, oldest first: parallel branches can ask at once. */
  pendingGates: HumanGatePrompt[];
}

type ActiveTabSource = Omit<HarnessTabState, "id"> & { activeHarnessTabId: string };

export function snapshotActiveTab(state: ActiveTabSource): HarnessTabState {
  const {
    activeHarnessTabId: id,
    workflowName,
    savedLibraryName,
    dirty,
    nodes,
    edges,
    selectedNodeId,
    runStatus,
    activeRunId,
    nodeResults,
    currentIteration,
    maxIterations,
    runSummary,
    activeActivity,
    logs,
    pendingGates,
  } = state;
  return {
    id, workflowName, savedLibraryName, dirty, nodes, edges, selectedNodeId,
    runStatus, activeRunId, nodeResults, currentIteration, maxIterations,
    runSummary, activeActivity, logs, pendingGates,
  };
}

/**
 * After the window reloads (a crash, a dev reload) a run keeps going in the engine, but this tab
 * never saw its `run_started` and would show Run instead of Stop. A live event from a run the
 * tab has never known about means that run is still going: adopt it. A finished run keeps its
 * `activeRunId`, so stray events after the end never re-open it.
 */
function adoptRunInProgress(tab: HarnessTabState, event: EngineEvent): HarnessTabState {
  if (tab.activeRunId !== null || tab.runStatus === "running") return tab;
  const live = event.type === "node_log" || event.type === "iteration_changed"
    || event.type === "human_gate_waiting"
    || (event.type === "node_status" && event.status === "running");
  return live ? { ...tab, activeRunId: event.run_id, runStatus: "running" } : tab;
}

const hasGate = (tab: HarnessTabState, requestId: string) =>
  tab.pendingGates.some((gate) => gate.requestId === requestId);

export function withoutGate(gates: HumanGatePrompt[], requestId: string): HumanGatePrompt[] {
  return gates.filter((gate) => gate.requestId !== requestId);
}

/** Runs that a newer one in the same tab took the place of. */
const replacedRuns = new Set<string>();

/** From now on, what `runId` still has to say is no longer about its tab. */
export function replaceRun(runId: string | null): void {
  if (runId) replacedRuns.add(runId);
}

/** Branches and sub-workflows add a suffix to the id of their run. */
const isPartOf = (runId: string, whole: string) => runId === whole || runId.startsWith(`${whole}-`);

const isReplaced = (runId: string) => [...replacedRuns].some((old) => isPartOf(runId, old));

/** When each node of a live run started, keyed by run and node. */
const nodeStartedAt = new Map<string, number>();

export function applyEventToTabState(initial: HarnessTabState, event: EngineEvent): HarnessTabState {
  // The end of a run that was stopped to start another arrives when the new one is already going.
  // A run that is resumed keeps its id, so it is current again.
  if (event.type === "run_resumed") replacedRuns.delete(event.run_id);
  if ("run_id" in event && isReplaced(event.run_id)) return initial;
  const tab = adoptRunInProgress(initial, event);
  switch (event.type) {
    case "run_started":
    case "run_resumed":
      return {
        ...tab,
        activeRunId: event.run_id,
        nodeResults: {},
        runStatus: "running",
        currentIteration: 1,
        runSummary: null,
      };
    case "node_result": {
      if (tab.activeRunId !== event.run_id || !tab.nodes.some((node) => node.id === event.node_id)
        || (tab.nodeResults[event.node_id]?.step ?? 0) >= event.step) return tab;
      const started = nodeStartedAt.get(`${event.run_id}/${event.node_id}`);
      const result = started === undefined ? event : { ...event, durationMs: Date.now() - started };
      return { ...tab, nodeResults: { ...tab.nodeResults, [event.node_id]: result } };
    }
    case "node_status": {
      if (event.status === "running") {
        const key = `${event.run_id}/${event.node_id}`;
        // Repeated "running" events report progress; only the first one starts the clock.
        if (tab.nodes.find((node) => node.id === event.node_id)?.data.status !== "running") {
          nodeStartedAt.set(key, Date.now());
        }
      }
      const targetNode = tab.nodes.find((node) => node.id === event.node_id);
      const activity = event.status === "running"
        ? `${targetNode?.data.title ?? event.node_id}${event.message ? ` · ${event.message}` : ""}`
        : tab.activeActivity;
      return {
        ...tab,
        currentIteration: event.iteration,
        activeActivity: activity,
        nodes: tab.nodes.map((node) => node.id === event.node_id
          ? {
              ...node,
              data: {
                ...node.data,
                status: event.status,
                statusMessage: event.status === "running" ? event.message : null,
              },
            }
          : node),
      };
    }
    case "node_log": {
      const entry: RunLogEntry = {
        id: `${event.run_id}-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
        timestamp: new Date().toTimeString().slice(0, 8),
        nodeId: event.node_id,
        nodeTitle: event.node_title,
        iteration: event.iteration,
        stream: event.stream,
        text: event.text,
      };
      return { ...tab, logs: [...tab.logs.slice(-500), entry] };
    }
    case "iteration_changed":
      return { ...tab, currentIteration: event.iteration, maxIterations: event.max_iterations };
    case "human_gate_waiting":
      if (hasGate(tab, event.request_id)) return tab;
      return {
        ...tab,
        pendingGates: [...tab.pendingGates, {
          requestId: event.request_id,
          runId: event.run_id,
          nodeId: event.node_id,
          nodeTitle: event.node_title,
          iteration: event.iteration,
          message: event.message,
          gitDiff: event.git_diff,
          formSchema: event.form_schema ?? null,
          formInitial: event.form_initial ?? null,
          fourEyes: event.four_eyes ?? false,
        }],
      };
    case "human_gate_sla":
      if (!hasGate(tab, event.request_id)) return tab;
      return {
        ...tab,
        pendingGates: tab.pendingGates.map((gate) => (
          gate.requestId === event.request_id ? { ...gate, slaStage: event.stage } : gate
        )),
      };
    case "human_gate_resolved":
      if (!hasGate(tab, event.request_id)) return tab;
      return { ...tab, pendingGates: withoutGate(tab.pendingGates, event.request_id) };
    case "run_finished":
      for (const key of nodeStartedAt.keys()) {
        if (key.startsWith(`${event.run_id}/`)) nodeStartedAt.delete(key);
      }
      return {
        ...tab,
        runStatus: event.outcome,
        currentIteration: event.total_iterations,
        runSummary: event.summary,
        activeActivity: null,
        pendingGates: [],
      };
    default:
      return tab;
  }
}
