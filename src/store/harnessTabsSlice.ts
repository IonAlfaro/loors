import type { StateCreator } from "zustand";
import { NODE_BLUEPRINTS, type LoorsFlowEdge, type LoorsFlowNode } from "../types/graph.ts";
import { graphDocumentHistory } from "./graphCanvasSlice.ts";
import { FIRST_WORKFLOW_NAME, snapshotActiveTab, type HarnessTabState } from "./harnessRunState.ts";
import type { GraphStoreState } from "./useGraphStore";

/** The names a new workflow cannot take: those of the other open ones and of the files in the library. */
export function takenWorkflowNames(state: Pick<GraphStoreState, "harnessTabs" | "savedWorkflowNames">, ownTabId?: string): string[] {
  return [
    ...state.savedWorkflowNames,
    ...state.harnessTabs.filter((tab) => tab.id !== ownTabId)
      .flatMap((tab) => [tab.workflowName, tab.savedLibraryName ?? ""]),
  ];
}

type HarnessTabsActions = Pick<GraphStoreState, "createHarnessTab" | "switchHarnessTab" | "closeHarnessTab">;

function makeHarnessTabId(): string {
  return `tab-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 5)}`;
}

function withoutKey<T>(record: Record<string, T>, key: string): Record<string, T> {
  if (!(key in record)) return record;
  const { [key]: _removed, ...rest } = record;
  return rest;
}

export const createHarnessTabsSlice: StateCreator<GraphStoreState, [], [], HarnessTabsActions> = (set, get) => ({  createHarnessTab: () => {
    const s = get();
    const savedActive = snapshotActiveTab(s);
    // The example that opens with the app is replaced, not left behind, if nothing touched it.
    const updatedTabs = s.harnessTabs
      .map((t) => (t.id === s.activeHarnessTabId ? savedActive : t))
      .filter((t) => !(t.id === "tab-1" && t.workflowName === FIRST_WORKFLOW_NAME
        && !t.dirty && !t.savedLibraryName && t.runStatus === "idle"));
    const activeModel = s.activeModelPath.trim();
    const shortModelTitle =
      activeModel.split(/[\\/]/).pop()?.replace(/\.gguf$/i, "") || "Model";
    const newId = makeHarnessTabId();
    const newNodes: LoorsFlowNode[] = [
      {
        id: "in-1",
        type: "loorsNode",
        position: { x: 40, y: 160 },
        data: {
          kind: "task_input",
          title: "Task Input",
          status: "idle",
          config: { ...NODE_BLUEPRINTS.task_input.defaultConfig },
        },
      },
      {
        id: "model-1",
        type: "loorsNode",
        position: { x: 40, y: 360 },
        data: {
          kind: "local_model",
          title: shortModelTitle,
          status: "idle",
          config: {
            ...NODE_BLUEPRINTS.local_model.defaultConfig,
            ...(activeModel ? { modelPath: activeModel } : {}),
          },
        },
      },
      {
        id: "agent-1",
        type: "loorsNode",
        position: { x: 360, y: 160 },
        data: {
          kind: "agent",
          title: "Agent",
          status: "idle",
          config: { ...NODE_BLUEPRINTS.agent.defaultConfig },
        },
      },
      {
        id: "out-1",
        type: "loorsNode",
        position: { x: 680, y: 160 },
        data: {
          kind: "output",
          title: "Output",
          status: "idle",
          config: { ...NODE_BLUEPRINTS.output.defaultConfig },
        },
      },
    ];
    const newEdges: LoorsFlowEdge[] = [
      { id: "e-1", source: "in-1", sourceHandle: "exec", target: "agent-1", targetHandle: "exec" },
      { id: "e-m", source: "model-1", sourceHandle: "model_ref", target: "agent-1", targetHandle: "model_ref", style: { stroke: "#a855f7", strokeDasharray: "5 4" } },
      { id: "e-2", source: "agent-1", sourceHandle: "exec", target: "out-1", targetHandle: "exec" },
    ];
    const taken = new Set(takenWorkflowNames({ ...s, harnessTabs: updatedTabs }).map((name) => name.toLowerCase()));
    let number = updatedTabs.length + 1;
    while (taken.has(`harness-${number}`)) number += 1;
    const newTab: HarnessTabState = {
      id: newId,
      workflowName: `harness-${number}`,
      savedLibraryName: null,
      dirty: false,
      nodes: newNodes,
      edges: newEdges,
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
    set({
      harnessTabs: [...updatedTabs, newTab],
      activeHarnessTabId: newId,
      savedLibraryName: null,
      dirty: false,
      workflowName: newTab.workflowName,
      nodes: newTab.nodes,
      edges: newTab.edges,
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
    });
  },

  switchHarnessTab: (tabId) => {
    const s = get();
    if (tabId === s.activeHarnessTabId) return;
    const savedActive = snapshotActiveTab(s);
    const syncedTabs = s.harnessTabs.map((t) =>
      t.id === s.activeHarnessTabId ? savedActive : t
    );
    const target = syncedTabs.find((t) => t.id === tabId);
    if (!target) return;
    const selectedSwarmRun = s.swarmLatestRunByTab[target.id] ?? target.activeRunId ?? "";
    const selectedSwarm = s.swarmByTab[target.id]?.[selectedSwarmRun];
    set({
      harnessTabs: syncedTabs,
      activeHarnessTabId: target.id,
      savedLibraryName: target.savedLibraryName,
      dirty: target.dirty,
      workflowName: target.workflowName,
      nodes: target.nodes,
      edges: target.edges,
      selectedNodeId: target.selectedNodeId,
      runStatus: target.runStatus,
      activeRunId: target.activeRunId,
      nodeResults: target.nodeResults,
      currentIteration: target.currentIteration,
      maxIterations: target.maxIterations,
      runSummary: target.runSummary,
      activeActivity: target.activeActivity,
      logs: target.logs,
      pendingGates: target.pendingGates,
      swarmAgents: selectedSwarm?.agents ?? {},
      swarmMessages: selectedSwarm?.messages ?? [],
    });
  },

  closeHarnessTab: (tabId) => {
    const s = get();
    const savedActive = snapshotActiveTab(s);
    const syncedTabs = s.harnessTabs.map((t) =>
      t.id === s.activeHarnessTabId ? savedActive : t
    );
    const idx = syncedTabs.findIndex((t) => t.id === tabId);
    if (idx === -1) return;
    graphDocumentHistory.delete(tabId);
    const remaining = syncedTabs.filter((t) => t.id !== tabId);
    const cloudReviewByTab = withoutKey(s.cloudReviewByTab, tabId);
    const swarmByTab = withoutKey(s.swarmByTab, tabId);
    const swarmLatestRunByTab = withoutKey(s.swarmLatestRunByTab, tabId);
    if (tabId !== s.activeHarnessTabId) {
      set({ harnessTabs: remaining, cloudReviewByTab, swarmByTab, swarmLatestRunByTab });
      return;
    }
    const next = remaining[Math.max(0, idx - 1)] ?? remaining[0];
    if (!next) {
      // Closing the last harness leaves Studio with nothing loaded.
      set({
        cloudReviewByTab,
        swarmByTab,
        swarmLatestRunByTab,
        harnessTabs: [],
        activeHarnessTabId: "",
        savedLibraryName: null,
        dirty: false,
        workflowName: "",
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
        swarmAgents: {},
        swarmMessages: [],
      });
      return;
    }
    const nextSwarmRun = swarmLatestRunByTab[next.id] ?? next.activeRunId ?? "";
    const nextSwarm = swarmByTab[next.id]?.[nextSwarmRun];
    set({
      cloudReviewByTab,
      swarmByTab,
      swarmLatestRunByTab,
      harnessTabs: remaining,
      activeHarnessTabId: next.id,
      savedLibraryName: next.savedLibraryName,
      dirty: next.dirty,
      workflowName: next.workflowName,
      nodes: next.nodes,
      edges: next.edges,
      selectedNodeId: next.selectedNodeId,
      runStatus: next.runStatus,
      activeRunId: next.activeRunId,
      nodeResults: next.nodeResults,
      currentIteration: next.currentIteration,
      maxIterations: next.maxIterations,
      runSummary: next.runSummary,
      activeActivity: next.activeActivity,
      logs: next.logs,
      pendingGates: next.pendingGates,
      swarmAgents: nextSwarm?.agents ?? {},
      swarmMessages: nextSwarm?.messages ?? [],
    });
  },
});
