/** The Studio: the rail, the canvas and what opens over them. */

import { RecoveryNotice } from "./components/RecoveryNotice";
import { Suspense } from "react";
import { ReactFlowProvider } from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { useStudioState, type StudioCtx } from "./app/useStudioState";
import { AppRail } from "./app/AppRail";
import { StudioWorkspace } from "./app/StudioWorkspace";
import { AppOverlays } from "./app/AppOverlays";
import { AgentWorkspaceView } from "./app/appShared";

function LoorsStudioInner() {
  const state = useStudioState();
  const ctx: StudioCtx = { ...state };
  const { locale, appMode, statusCluster } = state;

  return (
    <div className="loors-shell">
      <AppRail ctx={ctx} />

      <div className="loors-main">

      <RecoveryNotice locale={locale} />

      <div
        className="agent-mode-shell"
        style={{ display: appMode === "agent" ? "flex" : "none" }}
      >
        <Suspense fallback={<div style={{ flex: 1, minHeight: 0 }} />}>
          <AgentWorkspaceView headerExtras={statusCluster} />
        </Suspense>
      </div>

      <StudioWorkspace ctx={ctx} />

      </div>

      <AppOverlays ctx={ctx} />
    </div>
  );
}

export function App() {
  return (
    <ReactFlowProvider>
      <LoorsStudioInner />
    </ReactFlowProvider>
  );
}
export default App;
