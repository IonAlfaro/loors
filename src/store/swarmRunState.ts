/** What each agent of a swarm has done, by tab and run. */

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

type SwarmRunUpdate = { runsByTab: SwarmRunsByTab; latestRunByTab: SwarmLatestRunByTab; selected: boolean };

function updateSwarmRun(
  runsByTab: SwarmRunsByTab,
  latestRunByTab: SwarmLatestRunByTab,
  tabId: string,
  runId: string,
  update: (previous: SwarmRunsByTab[string][string]) => SwarmRunsByTab[string][string],
): SwarmRunUpdate {
  const selectedRunId = latestRunByTab[tabId] ?? runId;
  const previous = runsByTab[tabId]?.[runId] ?? { agents: {}, messages: [] };
  return {
    runsByTab: { ...runsByTab, [tabId]: { ...runsByTab[tabId], [runId]: update(previous) } },
    latestRunByTab: { ...latestRunByTab, [tabId]: selectedRunId },
    selected: selectedRunId === runId,
  };
}

export function putSwarmAgent(
  runsByTab: SwarmRunsByTab,
  latestRunByTab: SwarmLatestRunByTab,
  tabId: string,
  runId: string,
  agent: SwarmAgentLiveStatus,
): SwarmRunUpdate {
  return updateSwarmRun(runsByTab, latestRunByTab, tabId, runId, (previous) => ({
    ...previous,
    agents: { ...previous.agents, [`${agent.nodeId}::${agent.agentId}`]: agent },
  }));
}

export function appendSwarmMessage(
  runsByTab: SwarmRunsByTab,
  latestRunByTab: SwarmLatestRunByTab,
  tabId: string,
  runId: string,
  message: SwarmBoardLiveMessage,
): SwarmRunUpdate {
  return updateSwarmRun(runsByTab, latestRunByTab, tabId, runId, (previous) => ({
    ...previous,
    messages: [...previous.messages.slice(-299), message],
  }));
}
