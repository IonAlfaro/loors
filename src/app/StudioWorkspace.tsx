/** Workflow Studio on screen: tabs, palette, canvas, right panel and console. */

import { PanelResizer } from "../components/PanelResizer";
import { useEffect, useState } from "react";
import {
  AlertTriangle,
} from "lucide-react";
import { Sidebar } from "../components/Sidebar";
import { ConsolePanel } from "../components/ConsolePanel";
import { useGraphStore } from "../store/useGraphStore";
import { useContextMenu } from "../components/ContextMenu";
import { PanelToggle } from "../components/PanelToggle";
import type { StudioCtx } from "./useStudioState";
import { tr } from "../translations/translate.ts";
import { WorkflowTabs } from "./studio/WorkflowTabs";
import { WorkflowActions } from "./studio/WorkflowActions";
import { WorkflowCanvas } from "./studio/WorkflowCanvas";
import { StudioRightPanel } from "./studio/StudioRightPanel";

/** Below these widths the side panels float over the canvas instead of squeezing it. */
const NARROW_PALETTE_PX = 1200;
const NARROW_INSPECTOR_PX = 1000;

function useViewportWidth() {
  const [width, setWidth] = useState(() => window.innerWidth);
  useEffect(() => {
    const onResize = () => setWidth(window.innerWidth);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);
  return width;
}

export function StudioWorkspace({ ctx }: { ctx: StudioCtx }) {
  const { locale, harnessLeftWidth, setHarnessLeftWidth, harnessRightWidth, setHarnessRightWidth, harnessNotice, appMode, draftPersistenceError, harnessTabs, activeHarnessTabId, dirty, rightPanelCollapsed, paletteHidden, focusHarnessNode } = ctx;
  const contextMenu = useContextMenu();
  const noHarness = harnessTabs.length === 0;
  const viewportWidth = useViewportWidth();
  const paletteOverlay = viewportWidth < NARROW_PALETTE_PX;
  const inspectorOverlay = viewportWidth < NARROW_INSPECTOR_PX;
  const setLeftPanelOpen = useGraphStore((st) => st.setLeftPanelOpen);
  const setRightPanelOpen = useGraphStore((st) => st.setRightPanelOpen);
  // In a narrow window Studio starts with the canvas free (the panels float when reopened). The
  // panel state is stored per mode and restored on every mode switch, so re-apply it on entry.
  // Only Studio: Agent mode keeps its own sidebar as it was.
  useEffect(() => {
    if (appMode === "harness" && paletteOverlay) setLeftPanelOpen(false);
  }, [appMode, paletteOverlay, setLeftPanelOpen]);
  useEffect(() => {
    if (appMode === "harness" && inspectorOverlay && useGraphStore.getState().rightPanelTab !== "architect") {
      setRightPanelOpen(false);
    }
  }, [appMode, inspectorOverlay, setRightPanelOpen]);
  return (
    <>
      <div
        className={`loors-workspace${paletteOverlay ? " palette-overlay" : ""}${inspectorOverlay ? " inspector-overlay" : ""}`}
        style={{
          display: appMode === "harness" ? "grid" : "none",
          gridTemplateColumns: [
            paletteHidden || paletteOverlay ? null : `minmax(0, min(${harnessLeftWidth}px, 22vw))`,
            paletteHidden || paletteOverlay ? null : "4px",
            "minmax(0, 1fr)",
            rightPanelCollapsed || inspectorOverlay ? null : "4px",
            rightPanelCollapsed || inspectorOverlay ? null : `minmax(0, min(${harnessRightWidth}px, 34vw))`,
          ]
            .filter(Boolean)
            .join(" "),
        }}
      >
        <Sidebar collapsed={paletteHidden} />
        {!paletteHidden && !paletteOverlay && (
          <PanelResizer
            label={tr(locale, "Resize left panel")}
            side="left"
            width={harnessLeftWidth}
            min={190}
            max={440}
            defaultWidth={252}
            storageKey="loors_harness_left_w"
            onResize={setHarnessLeftWidth}
          />
        )}

        <div className="loors-center">
          {appMode === "harness" && dirty && draftPersistenceError && (
            <div role="alert" className="draft-persistence-warning" style={{
              display: "flex", alignItems: "center", gap: 8, padding: "8px 12px",
              color: "var(--color-warning, #fbbf24)", background: "rgba(120, 53, 15, 0.22)",
              borderBottom: "1px solid rgba(251, 191, 36, 0.28)", fontSize: 12,
            }}>
              <AlertTriangle size={15} aria-hidden="true" />
              {tr(locale, "A local draft copy could not be saved. Unsaved changes may be lost when Studio closes.")}
            </div>
          )}
          <div className="harness-tabbar harness-header" role="tablist" aria-label={tr(locale, "Workflow tabs")}>
            <PanelToggle side="left" locale={locale} />
            <WorkflowTabs ctx={ctx} contextMenu={contextMenu} />
            {harnessNotice?.tabId === activeHarnessTabId && (
              <span className="harness-tab-notice" role="status" title={harnessNotice.text}>{harnessNotice.text}</span>
            )}
            <WorkflowActions ctx={ctx} noHarness={noHarness} />
          </div>

          <WorkflowCanvas ctx={ctx} contextMenu={contextMenu} noHarness={noHarness} />

          <ConsolePanel onFocusNode={focusHarnessNode} />
        </div>

        {!rightPanelCollapsed && !inspectorOverlay && (
          <PanelResizer
            label={tr(locale, "Resize right panel")}
            side="right"
            width={harnessRightWidth}
            min={280}
            max={640}
            defaultWidth={360}
            storageKey="loors_harness_right_w"
            onResize={setHarnessRightWidth}
          />
        )}

        <StudioRightPanel ctx={ctx} />
      </div>
    </>
  );
}
