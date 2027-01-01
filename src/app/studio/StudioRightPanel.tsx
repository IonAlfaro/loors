/** The right panel of the Studio: the inspector and the architect chat. */

import { Suspense } from "react";
import { Sliders, Sparkles } from "lucide-react";
import { useGraphStore } from "../../store/useGraphStore";
import { tr } from "../../translations/translate.ts";
import { ArchitectChat, Inspector } from "../appShared";
import { StudioPanelTabs } from "./StudioPanelTabs";
import type { StudioCtx } from "../useStudioState";

export function StudioRightPanel({ ctx, hidden = false }: { ctx: StudioCtx; hidden?: boolean }) {
  const {
    rightPanelCollapsed,
    rightPanelTab,
    setRightPanelTab,
    t,
    activeHarnessTabId,
    setInspectorEdgeId,
    setConsoleOpen,
    setLauncherOpen,
    importWorkflow,
    autoLayout,
    fitView,
    locale,
    setHarnessNotice,
    saveHarness,
    setBanner,
    saveFailure,
  } = ctx;
  return (
      <StudioPanelTabs hidden={hidden || rightPanelCollapsed} active={rightPanelTab} onChange={(id) => setRightPanelTab(id as typeof rightPanelTab)} tabs={[
        { id: "inspector", label: t("canvas.inspector"), icon: <Sliders size={14} />, content:
                  <Suspense fallback={<div style={{ flex: 1, minHeight: 0 }} />}>
          <Inspector key={activeHarnessTabId} onHighlightEdge={setInspectorEdgeId}
            onShowConsole={() => setConsoleOpen(true)} onStartHarness={() => setLauncherOpen(true)} />
        </Suspense> },
        { id: "architect", label: t("canvas.architect"), icon: <Sparkles size={14} className="u-accent-fg" />, content:
        <Suspense fallback={<div style={{ flex: 1, minHeight: 0 }} />}>
          <ArchitectChat
            open={true}
            onApplyGraph={(wf, opts) => {
            const state = useGraphStore.getState();
            const { savedLibraryName } = state;
            const restore = opts.restore;
            const libraryName = restore ? restore.libraryName : opts.isPatch ? savedLibraryName : null;
            const shouldSave = !restore || (opts.isPatch && Boolean(libraryName));
            importWorkflow(wf, libraryName, {
              preserveModels: true,
              preserveSelection: opts.isPatch || Boolean(restore),
              dirty: shouldSave || Boolean(restore?.dirty),
            });
            // Applying with nothing loaded opens a workflow, so read its id afterwards.
            const tabId = useGraphStore.getState().activeHarnessTabId;
            if (!opts.isPatch && !restore) {
              autoLayout();
              setRightPanelTab("inspector");
              setTimeout(() => {
                if (useGraphStore.getState().activeHarnessTabId === tabId) {
                  fitView({ padding: 0.16, duration: 250 });
                }
              }, 30);
            }
            const applied = opts.summary || (tr(locale, "Workflow applied: {name}", { name: wf.name }));
            setHarnessNotice({ tabId, text: applied });
            if (shouldSave) {
              void saveHarness(tabId, true).catch((error) => setBanner(saveFailure(error)));
            }
            }}
          />
        </Suspense> },
      ]} />
  );
}
