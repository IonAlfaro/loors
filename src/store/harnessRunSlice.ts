/** The state of a run, built from the events of the engine. */

import type { StateCreator } from "zustand";
import type { GraphStoreState } from "./useGraphStore";
import { applyEventToTabState, replaceRun, snapshotActiveTab, withoutGate } from "./harnessRunState.ts";
import { appendSwarmMessage, beginSwarmRun, putSwarmAgent } from "./swarmRunState.ts";
import { tr } from "../translations/translate.ts";

type HarnessRunActions = Pick<GraphStoreState, "applyEngineEvent" | "prepareRun" | "clearLogs" | "clearPendingGate">;

export const createHarnessRunSlice: StateCreator<GraphStoreState, [], [], HarnessRunActions> = (set, get) => ({
  applyEngineEvent: (event) => {
    if (event.type === "model_state") {
      // A cloud model takes no memory: what is loaded locally stays as it was (the cloud
      // models in use come from loors://model-uses).
      if (event.cloud) return;
      set({
        loadedModelName: event.loaded ? event.model_name : null,
        loadedContextSize: event.loaded ? event.context_size : null,
      });
      return;
    }

    if (event.type === "swarm_agent_status") {
      const targetTabId = event.tabId || get().activeHarnessTabId;
      set((state) => {
        const agent = {
          nodeId: event.node_id,
          agentId: event.agent_id,
          agentName: event.agent_name,
          role: event.role,
          status: event.status,
          summary: event.summary,
        };
        const result = putSwarmAgent(state.swarmByTab, state.swarmLatestRunByTab, targetTabId, event.run_id, agent);
        const selectedState = result.runsByTab[targetTabId]?.[event.run_id];
        return {
          swarmByTab: result.runsByTab,
          swarmLatestRunByTab: result.latestRunByTab,
          ...(targetTabId === state.activeHarnessTabId && result.selected
            ? { swarmAgents: selectedState?.agents ?? {} }
            : {}),
        };
      });
      return;
    }

    if (event.type === "swarm_board_message") {
      const targetTabId = event.tabId || get().activeHarnessTabId;
      const message = {
        id: `${event.run_id}-${event.node_id}-${event.seq}`,
        nodeId: event.node_id,
        seq: event.seq,
        from: event.from,
        mentions: event.mentions,
        content: event.content,
        timestamp: event.timestamp,
      };
      set((state) => {
        const result = appendSwarmMessage(state.swarmByTab, state.swarmLatestRunByTab, targetTabId, event.run_id, message);
        const selectedState = result.runsByTab[targetTabId]?.[event.run_id];
        return {
          swarmByTab: result.runsByTab,
          swarmLatestRunByTab: result.latestRunByTab,
          ...(targetTabId === state.activeHarnessTabId && result.selected
            ? { swarmMessages: selectedState?.messages ?? [] }
            : {}),
        };
      });
      return;
    }

    const state = get();
    const targetTabId = event.tabId || state.activeHarnessTabId;
    if (targetTabId === state.activeHarnessTabId) {
      const updated = applyEventToTabState(snapshotActiveTab(state), event);
      const newRunState = event.type === "run_started"
        ? beginSwarmRun(state.swarmByTab, state.swarmLatestRunByTab, targetTabId, event.run_id)
        : null;
      set({
        ...(newRunState ? {
          swarmAgents: {},
          swarmMessages: [],
          swarmByTab: newRunState.runsByTab,
          swarmLatestRunByTab: newRunState.latestRunByTab,
        } : {}),
        runStatus: updated.runStatus,
        activeRunId: updated.activeRunId,
        nodeResults: updated.nodeResults,
        currentIteration: updated.currentIteration,
        maxIterations: updated.maxIterations,
        runSummary: updated.runSummary,
        activeActivity: updated.activeActivity,
        nodes: updated.nodes,
        logs: updated.logs,
        pendingGates: updated.pendingGates,
        harnessTabs: state.harnessTabs.map((tab) => tab.id === targetTabId ? updated : tab),
      });
    } else {
      const newRunState = event.type === "run_started"
        ? beginSwarmRun(state.swarmByTab, state.swarmLatestRunByTab, targetTabId, event.run_id)
        : null;
      set({
        harnessTabs: state.harnessTabs.map((tab) =>
          tab.id === targetTabId ? applyEventToTabState(tab, event) : tab
        ),
        ...(newRunState ? {
          swarmByTab: newRunState.runsByTab,
          swarmLatestRunByTab: newRunState.latestRunByTab,
        } : {}),
      });
    }
  },
  clearLogs: () => set((s) => ({
    logs: [], runSummary: null, swarmAgents: {}, swarmMessages: [],
    swarmByTab: {
      ...s.swarmByTab,
      ...(s.swarmLatestRunByTab[s.activeHarnessTabId] ? {
        [s.activeHarnessTabId]: {
          ...s.swarmByTab[s.activeHarnessTabId],
          [s.swarmLatestRunByTab[s.activeHarnessTabId]]: { agents: {}, messages: [] },
        },
      } : {}),
    },
  })),
  clearPendingGate: (requestId) => set((state) => ({
    pendingGates: withoutGate(state.pendingGates, requestId),
  })),
  prepareRun: () => {
    const state = get();
    replaceRun(state.activeRunId);
    const resetNodes = state.nodes.map((node) => ({
      ...node,
      data: { ...node.data, status: "idle" as const, statusMessage: null },
    }));
    set({
      runStatus: "running",
      // The previous run's id would pass for the one that is starting.
      activeRunId: null,
      currentIteration: 1,
      maxIterations: null,
      runSummary: null,
      activeActivity: tr(state.locale, "Starting workflow…"),
      logs: [],
      consoleOpen: true,
      pendingGates: [],
      nodes: resetNodes,
      harnessTabs: state.harnessTabs.map((tab) =>
        tab.id === state.activeHarnessTabId
          ? {
              ...snapshotActiveTab(state),
              runStatus: "running",
              activeRunId: null,
              currentIteration: 1,
              maxIterations: null,
              runSummary: null,
              activeActivity: tr(state.locale, "Starting workflow…"),
              logs: [],
              pendingGates: [],
              nodes: resetNodes,
            }
          : tab
      ),
    });
  },
});