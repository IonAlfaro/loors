/** The Studio: the rail, the canvas and what opens over them. */

import { RecoveryNotice } from "./components/RecoveryNotice";
import { Suspense, useEffect } from "react";
import { ReactFlowProvider } from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { useStudioState, type StudioCtx } from "./app/useStudioState";
import { AppRail } from "./app/AppRail";
import { StudioWorkspace } from "./app/StudioWorkspace";
import { AppOverlays } from "./app/AppOverlays";
import { AgentWorkspaceView } from "./app/appShared";
import { useMiniApps } from "./app/miniapps/useMiniApps";
import { MiniAppScreen } from "./app/miniapps/MiniAppScreen";

function LoorsStudioInner() {
  const state = useStudioState();
  const ctx: StudioCtx = { ...state };
  const miniapps = useMiniApps();
  const setActiveMiniApp = miniapps.setActive;
  const { locale, appMode, statusCluster } = state;
  useEffect(() => {
    if (appMode === "agent") setActiveMiniApp(null);
  }, [appMode, setActiveMiniApp]);

  return (
    <div className="loors-shell">
      <AppRail ctx={ctx} miniapps={miniapps} />

      <div className="loors-main">

      <RecoveryNotice locale={locale} />

      <div
        className="agent-mode-shell"
        style={{ display: appMode === "agent" && !miniapps.active ? "flex" : "none" }}
      >
        <Suspense fallback={<div style={{ flex: 1, minHeight: 0 }} />}>
          <AgentWorkspaceView headerExtras={statusCluster} />
        </Suspense>
      </div>

      <StudioWorkspace ctx={ctx} miniapps={miniapps} />
      {miniapps.active && <MiniAppScreen key={miniapps.active.id} app={miniapps.active} ctx={ctx} miniapps={miniapps} />}

      </div>

      <AppOverlays ctx={ctx} miniapps={miniapps} />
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
