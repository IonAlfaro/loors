/** Agent Mode: the conversations, the open one and the panel on the right. */

import { type ReactNode } from "react";
import { useAgentWorkspaceState, type AgentWorkspaceCtx } from "./agent/useAgentWorkspaceState";
import { WorkspaceSidebar } from "./agent/WorkspaceSidebar";
import { WorkspaceHeader } from "./agent/WorkspaceHeader";
import { WorkspaceFeed } from "./agent/WorkspaceFeed";
import { WorkspaceComposer } from "./agent/WorkspaceComposer";
import { WorkspaceRightPanel } from "./agent/WorkspaceRightPanel";
import { WorkspaceOnboarding } from "./agent/WorkspaceOnboarding";

export function AgentWorkspaceView({ headerExtras }: { headerExtras?: ReactNode } = {}) {
  const state = useAgentWorkspaceState();
  const ctx: AgentWorkspaceCtx = { ...state, headerExtras };
  const { isDraggingOver, setIsDraggingOver, stageExternalFiles } = state;

  return (
    <div className="agent-workspace-root">
      <WorkspaceSidebar ctx={ctx} />

      <div
        className={`agent-main-col ${isDraggingOver ? "drop-overlay-active" : ""}`}
        onDragOver={(e) => {
          if (e.dataTransfer?.types?.includes("Files")) {
            e.preventDefault();
            setIsDraggingOver(true);
          }
        }}
        onDragLeave={(e) => {
          if (e.currentTarget === e.target) {
            setIsDraggingOver(false);
          }
        }}
        onDrop={(e) => {
          e.preventDefault();
          setIsDraggingOver(false);
          if (e.dataTransfer?.files && e.dataTransfer.files.length > 0) {
            void stageExternalFiles(e.dataTransfer.files);
          }
        }}
      >
        <div className="agent-body-split">
          <div className="agent-chat-column">
      <WorkspaceHeader ctx={ctx} />
      <WorkspaceFeed ctx={ctx} />
      <WorkspaceComposer ctx={ctx} />
          </div>

      <WorkspaceRightPanel ctx={ctx} />
        </div>
      </div>

      <WorkspaceOnboarding ctx={ctx} />
    </div>
  );
}
