import type { SwarmAgentLiveStatus, SwarmBoardLiveMessage } from "../types/graph";

export interface SwarmRunState {
  agents: Record<string, SwarmAgentLiveStatus>;
  messages: SwarmBoardLiveMessage[];
}

export type SwarmRunsByTab = Record<string, Record<string, SwarmRunState>>;
export type SwarmLatestRunByTab = Record<string, string>;

export function beginSwarmRun(
  runsByTab: SwarmRunsByTab,
  latestRunByTab: SwarmLatestRunByTab,
  tabId: string,
  runId: string,
): { runsByTab: SwarmRunsByTab; latestRunByTab: SwarmLatestRunByTab } {
  return {
    runsByTab: {
      ...runsByTab,
      [tabId]: { ...runsByTab[tabId], [runId]: { agents: {}, messages: [] } },
    },
    latestRunByTab: { ...latestRunByTab, [tabId]: runId },
  };
}

export function putSwarmAgent(
  runsByTab: SwarmRunsByTab,
  latestRunByTab: SwarmLatestRunByTab,
  tabId: string,
  runId: string,
  agent: SwarmAgentLiveStatus,
): { runsByTab: SwarmRunsByTab; latestRunByTab: SwarmLatestRunByTab; selected: boolean } {
  const selectedRunId = latestRunByTab[tabId] ?? runId;
  const previous = runsByTab[tabId]?.[runId] ?? { agents: {}, messages: [] };
  return {
    runsByTab: {
      ...runsByTab,
      [tabId]: {
        ...runsByTab[tabId],
        [runId]: { ...previous, agents: { ...previous.agents, [`${agent.nodeId}::${agent.agentId}`]: agent } },
      },
    },
    latestRunByTab: { ...latestRunByTab, [tabId]: selectedRunId },
    selected: selectedRunId === runId,
  };
}

export function appendSwarmMessage(
  runsByTab: SwarmRunsByTab,
  latestRunByTab: SwarmLatestRunByTab,
  tabId: string,
  runId: string,
  message: SwarmBoardLiveMessage,
): { runsByTab: SwarmRunsByTab; latestRunByTab: SwarmLatestRunByTab; selected: boolean } {
  const selectedRunId = latestRunByTab[tabId] ?? runId;
  const previous = runsByTab[tabId]?.[runId] ?? { agents: {}, messages: [] };
  return {
    runsByTab: {
      ...runsByTab,
      [tabId]: {
        ...runsByTab[tabId],
        [runId]: { ...previous, messages: [...previous.messages.slice(-299), message] },
      },
    },
    latestRunByTab: { ...latestRunByTab, [tabId]: selectedRunId },
    selected: selectedRunId === runId,
  };
}
