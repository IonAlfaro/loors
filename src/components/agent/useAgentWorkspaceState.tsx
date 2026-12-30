/** Everything Agent Mode knows, put together from one hook per subject. Each takes what the earlier ones give. */

import { type ReactNode } from "react";
import { useAgentWorkspaceCore } from "./workspaceState/workspaceCore";
import { useAgentFiles } from "./workspaceState/workspaceFiles";
import { useAgentModels } from "./workspaceState/workspaceModels";
import { useAgentWorkspaceSessions } from "./workspaceState/workspaceSessions";
import { useAgentSetup } from "./workspaceState/workspaceSetup";
import { useAgentWorkspaceTurns } from "./workspaceState/workspaceTurns";
import { useAgentWorkspaceView } from "./workspaceState/workspaceView";

export function useAgentWorkspaceState() {
  const core = useAgentWorkspaceCore();
  const models = useAgentModels(core);
  const setup = useAgentSetup(core);
  const sessions = useAgentWorkspaceSessions({ ...core, ...models });
  const files = useAgentFiles({ ...core, ...sessions });
  const turns = useAgentWorkspaceTurns({ ...core, ...models, ...sessions, ...files });
  const view = useAgentWorkspaceView({ ...core, ...models, ...setup, ...sessions, ...files, ...turns });
  return { ...core, ...models, ...setup, ...sessions, ...files, ...turns, ...view };
}

export type AgentWorkspaceState = ReturnType<typeof useAgentWorkspaceState>;
export type AgentWorkspaceCtx = AgentWorkspaceState & { headerExtras?: ReactNode };
