// Combines the hooks that power the agent workspace.

import { type ReactNode } from "react";
import { useAgentWorkspaceCore } from "./workspaceState/workspaceCore";
import { useAgentWorkspaceSessions } from "./workspaceState/workspaceSessions";
import { useAgentWorkspaceTurns } from "./workspaceState/workspaceTurns";
import { useAgentWorkspaceView } from "./workspaceState/workspaceView";

export function useAgentWorkspaceState() {
  const l1 = useAgentWorkspaceCore();
  const l2 = useAgentWorkspaceSessions({ ...l1 });
  const l3 = useAgentWorkspaceTurns({ ...l1, ...l2 });
  const l4 = useAgentWorkspaceView({ ...l1, ...l2, ...l3 });
  return { ...l1, ...l2, ...l3, ...l4 };
}

export type AgentWorkspaceState = ReturnType<typeof useAgentWorkspaceState>;
export type AgentWorkspaceCtx = AgentWorkspaceState & { headerExtras?: ReactNode };
