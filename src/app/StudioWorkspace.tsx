/** The workflow editor and the optional interface designer. */

import { PanelResizer } from "../components/PanelResizer";
import { useEffect, useState } from "react";
import {
  AlertTriangle,
  PanelsTopLeft,
  Workflow,
} from "lucide-react";
import { Sidebar } from "../components/Sidebar";
import { ConsolePanel } from "../components/ConsolePanel";
import { useGraphStore } from "../store/useGraphStore";
import { useContextMenu } from "../components/ContextMenu";
import { SegmentedControl } from "../components/SegmentedControl";
import { PanelToggle } from "../components/PanelToggle";
import type { StudioCtx } from "./useStudioState";
import { tr } from "../translations/translate.ts";
import { CurrentWorkflow } from "./studio/CurrentWorkflow";
import { WorkflowActions } from "./studio/WorkflowActions";
import { WorkflowCanvas } from "./studio/WorkflowCanvas";
import { StudioRightPanel } from "./studio/StudioRightPanel";
import type { MiniApps } from "./miniapps/useMiniApps";
import { MiniAppDesigner } from "./miniapps/MiniAppDesigner";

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

export function StudioWorkspace({ ctx, miniapps }: { ctx: StudioCtx; miniapps: MiniApps }) {
  const { locale, harnessLeftWidth, setHarnessLeftWidth, harnessRightWidth, setHarnessRightWidth, harnessNotice, appMode, draftPersistenceError, harnessTabs, activeHarnessTabId, dirty, rightPanelCollapsed, paletteHidden, focusHarnessNode } = ctx;
  const contextMenu = useContextMenu();
  const noHarness = harnessTabs.length === 0;
  const designer = miniapps.designer?.tabId === activeHarnessTabId && !noHarness ? miniapps.designer : null;
  const designing = Boolean(designer?.visible);
  const [interfacePreview, setInterfacePreview] = useState(false);
  useEffect(() => { if (!designing) setInterfacePreview(false); }, [designing]);
  const [interfaceLeft, setInterfaceLeft] = useState<HTMLDivElement | null>(null);
  const [interfaceRight, setInterfaceRight] = useState<HTMLDivElement | null>(null);
  const [interfaceActions, setInterfaceActions] = useState<HTMLDivElement | null>(null);
  const [interfaceIdentity, setInterfaceIdentity] = useState<HTMLDivElement | null>(null);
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
          display: appMode === "harness" && !miniapps.active ? "grid" : "none",
          gridTemplateColumns: interfacePreview && designing ? "minmax(0, 1fr)" : [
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
        <Sidebar collapsed={paletteHidden || designing} />
        {designing && !interfacePreview && !paletteHidden && <div ref={setInterfaceLeft} className="interface-panel-slot" />}
        {!interfacePreview && !paletteHidden && !paletteOverlay && (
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
          <div className="harness-header" role="group" aria-label={tr(locale, "Workflow editor")}>
            <div className="workflow-header-tools">
              <PanelToggle side="left" locale={locale} />
              {!noHarness && <SegmentedControl
                label={tr(locale, "Editor views")} value={designing ? "interface" : "workflow"}
                options={[
                  { value: "workflow", label: tr(locale, "Workflow"), icon: Workflow },
                  { value: "interface", label: tr(locale, "Interface"), icon: PanelsTopLeft },
                ]}
                onChange={(view) => view === "interface" ? miniapps.openDesigner() : miniapps.closeDesigner()}
              />}
              {designing && <div ref={setInterfaceActions} className="harness-header-actions workflow-interface-actions" />}
              {!designing && <WorkflowActions ctx={ctx} noHarness={noHarness} />}
              <PanelToggle side="right" locale={locale} />
            </div>
            <div className="workflow-header-document">
              <CurrentWorkflow key={activeHarnessTabId} ctx={ctx} contextMenu={contextMenu} />
              {designing && <div ref={setInterfaceIdentity} className="workflow-interface-identity" />}
              {harnessNotice?.tabId === activeHarnessTabId && (
                <span className="harness-tab-notice" role="status" title={harnessNotice.text}>{harnessNotice.text}</span>
              )}
            </div>
          </div>

          <div className="workflow-graph-pane" hidden={designing}>
            <WorkflowCanvas ctx={ctx} contextMenu={contextMenu} noHarness={noHarness} onConnectInterface={miniapps.openDesigner} />
            <ConsolePanel onFocusNode={focusHarnessNode} />
          </div>
          {designing && miniapps.loading && (
            <p className="interface-loading" role="status">{tr(locale, "Loading interface…")}</p>
          )}
          {designer && !miniapps.loading && (
            <MiniAppDesigner preview={interfacePreview} setPreview={setInterfacePreview} actionsHost={interfaceActions} identityHost={interfaceIdentity} leftPanel={interfaceLeft} rightPanel={interfaceRight} key={activeHarnessTabId} ctx={ctx} onSave={miniapps.save}
              onOpenApp={miniapps.setActive}
              onHideApp={(app) => miniapps.save({ ...app, hidden: true })}
              visible={designing} nodeId={designer.nodeId}
              existing={miniapps.apps.find((app) => app.workflowName === ctx.savedLibraryName)} />
          )}
        </div>

        {!interfacePreview && !rightPanelCollapsed && !inspectorOverlay && (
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

        {designing && !interfacePreview && !rightPanelCollapsed && <div ref={setInterfaceRight} className="interface-panel-slot" />}
        <StudioRightPanel ctx={ctx} hidden={designing} />
      </div>
    </>
  );
}
