/** The right panel of the Studio: the inspector and the architect chat. */

import { Suspense } from "react";
import { Sliders, Sparkles } from "lucide-react";
import { useGraphStore } from "../../store/useGraphStore";
import { tr } from "../../translations/translate.ts";
import { ArchitectChat, Inspector } from "../appShared";
import type { StudioCtx } from "../useStudioState";

export function StudioRightPanel({ ctx }: { ctx: StudioCtx }) {
  const {
    rightPanelCollapsed,
    rightPanelTab,
    setRightPanelTab,
    t,
    activeHarnessTabId,
    setInspectorEdgeId,
    setConsoleOpen,
    setStudioWelcome,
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
    <aside
      className="loors-right-panel"
      style={{ display: rightPanelCollapsed ? "none" : "flex" }}
    >
      <div className="right-panel-heading">
      <div className="right-panel-tabs" role="tablist">
        <button
          type="button"
          role="tab"
          aria-selected={rightPanelTab === "inspector"}
          className={`right-panel-tab ${rightPanelTab === "inspector" ? "active" : ""}`}
          onClick={() => setRightPanelTab("inspector")}
        >
          <Sliders size={14} />
          <span>{t("canvas.inspector")}</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={rightPanelTab === "architect"}
          className={`right-panel-tab ${rightPanelTab === "architect" ? "active" : ""}`}
          onClick={() => setRightPanelTab("architect")}
        >
          <Sparkles size={14} className="u-accent-fg" />
          <span>{t("canvas.architect")}</span>
        </button>
      </div>
      </div>

      <div
        className="right-panel-pane"
        style={{ display: rightPanelTab === "inspector" ? "flex" : "none" }}
      >
        <Suspense fallback={<div style={{ flex: 1, minHeight: 0 }} />}>
          <Inspector key={activeHarnessTabId} onHighlightEdge={setInspectorEdgeId}
            onShowConsole={() => setConsoleOpen(true)} onStartHarness={() => { setStudioWelcome(false); setLauncherOpen(true); }} />
        </Suspense>
      </div>
      <div
        className="right-panel-pane"
        style={{ display: rightPanelTab === "architect" ? "flex" : "none" }}
      >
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
        </Suspense>
      </div>
    </aside>
  );
}
