/** The miniapp workbench combines the palette, live layout and connection inspector. */

import { useLayoutEffect, useRef, useState } from "react";
import { StudioPalette } from "../../components/StudioPalette";
import { PaletteTile } from "../../components/PaletteTile";
import { PaletteSection } from "../../components/PaletteSection";
import { StudioPanelTabs } from "../studio/StudioPanelTabs";
import { CanvasZoomControls } from "../studio/CanvasZoomControls";
import { StudioCanvasPattern, StudioCanvasSurface } from "../studio/StudioCanvasSurface";
import { createPortal } from "react-dom";
import { ExternalLink, Eye, EyeOff, PanelsTopLeft, Save, Sparkles, Sliders } from "lucide-react";
import { translator } from "../../translations/translate";
import type { StudioCtx } from "../useStudioState";
import { ComponentInspector } from "./ComponentInspector";
import { InterfacePorts } from "./InterfacePorts";
import { canvasWithinLimits } from "./canvasBounds";
import { PreviewOverflowNotice } from "./PreviewOverflowNotice";
import { PublishedCanvas } from "./PublishedCanvas";
import { MiniAppLayout } from "./MiniAppLayout";
import { componentGroups, componentIcons, previewData } from "./interfaceCatalog";
import { validPorts, widgetIssues, widgetLabels, type MiniApp } from "./model";
import { useInterfaceDesign } from "./useInterfaceDesign";
import { useCanvasViewport } from "./useCanvasViewport";
import { readAppIcon } from "./appIcons";
import { AppIconPicker } from "./AppIconPicker";
import { InterfaceDesignerDialog } from "./InterfaceDesignerDialog";
import { useArchitectModels } from "../../components/architectChat/useArchitectModels";
import { useGraphStore } from "../../store/useGraphStore";

export function MiniAppDesigner({ ctx, existing, visible, nodeId, onSave, onOpenApp, onHideApp, leftPanel, rightPanel, actionsHost, identityHost, preview, setPreview }: {
  ctx: StudioCtx;
  preview: boolean;
  setPreview: (preview: boolean) => void;
  leftPanel: HTMLDivElement | null;
  rightPanel: HTMLDivElement | null;
  actionsHost: HTMLDivElement | null;
  identityHost: HTMLDivElement | null;
  existing?: MiniApp;
  visible: boolean;
  nodeId?: string;
  onSave: (app: MiniApp) => Promise<void>;
  onOpenApp: (app: MiniApp) => void;
  onHideApp: (app: MiniApp) => Promise<void>;
}) {
  const L = translator(ctx.locale);
  const [managementError, setManagementError] = useState("");
  const [hiding, setHiding] = useState(false);
  const stageRef = useRef<HTMLElement>(null);
  const previewRef = useRef<HTMLDivElement>(null);
  const { view, panning, panBy, zoomBy, fit } = useCanvasViewport(stageRef, visible && !preview);
  const revealAdded = useRef(false);
  const editor = useInterfaceDesign(ctx, existing, nodeId, onSave, visible, onOpenApp);
  const [filter, setFilter] = useState("");
  const query = filter.trim().toLocaleLowerCase();
  const [panelTab, setPanelTab] = useState<"inspector" | "designer">("inspector");
  const designerOpen = panelTab === "designer";
  const globalActiveModelPath = useGraphStore((state) => state.activeModelPath);
  const models = useArchitectModels({ open: visible && designerOpen, nodes: ctx.nodes, globalActiveModelPath });
  const { design, draft, modified, selected, working } = editor;
  useLayoutEffect(() => {
    if (!revealAdded.current) return;
    revealAdded.current = false;
    const stage = stageRef.current;
    const last = design.widgets[design.widgets.length - 1];
    const cell = last && Array.from(stage?.querySelectorAll<HTMLElement>("[data-widget-id]") ?? [])
      .find((element) => element.dataset.widgetId === last.id);
    if (!stage || !cell) return;
    const viewport = stage.getBoundingClientRect();
    const box = cell.getBoundingClientRect();
    const x = box.left < viewport.left ? viewport.left + 16 - box.left
      : box.left > viewport.right - 80 ? viewport.right - 80 - box.left : 0;
    const y = box.top < viewport.top ? viewport.top + 16 - box.top
      : box.top > viewport.bottom - 100 ? viewport.bottom - 100 - box.top : 0;
    panBy(x, y);
  }, [design.widgets, panBy]);
  const visualDraft = {
    ...draft,
    design: { ...design, widgets: design.widgets.map((widget) => ({
      ...widget, output: widget.kind === "text" && !widget.output && widget.content ? "" : widget.id,
    })) },
  };
  const incomplete = design.widgets.find((widget) => Object.values(widgetIssues(widget, design)).some(Boolean));
  const publishHint = !editor.name.trim() ? L("Give your application a name.")
    : design.widgets.length === 0 ? L("Add a component to publish this application.")
    : incomplete ? L("Review the settings and connections for {name}.", { name: incomplete.label || L(widgetLabels[incomplete.kind]) })
    : !canvasWithinLimits(design.widgets) ? editor.canvasLimitMessage
    : !validPorts(design, ctx.nodes) ? L("Review the workflow inputs and outputs.")
    : "";

  const layout = design.widgets.length === 0 ? <div className="interface-blank">
    <PanelsTopLeft size={30} aria-hidden="true" />
    <p>{L("Choose a component to start designing your application.")}</p>
  </div> : <MiniAppLayout authoring={!preview} app={visualDraft} outputs={previewData(design.widgets, L)}
    send={async () => true} busy={false} sample L={L}
    editing={preview || working ? undefined : { selected: selected?.id ?? null, select: editor.setSelectedId, setBounds: editor.setBounds, panBy }} />;

  return (
    <section className="interface-designer" aria-label={L("Interface designer")} hidden={!visible}>
      {visible && identityHost && createPortal(<>
        <AppIconPicker icon={readAppIcon(design.icon)} disabled={working} onSelect={editor.setIcon} L={L} />
        <label className="interface-name">
          <span>{L("Application name")}</span>
          <input value={editor.name} maxLength={100} disabled={working} onChange={(event) => editor.setName(event.target.value)} />
        </label>
      </>, identityHost)}
      {visible && actionsHost && createPortal(<>
          <button type="button" className="icon-btn" disabled={working}
            title={L("Save interface draft")} aria-label={L("Save interface draft")} onClick={editor.saveDraft}>
            <Save size={16} aria-hidden="true" />
          </button>
          <span className="header-sep" aria-hidden="true" />
          <button type="button" className="btn-secondary" aria-pressed={preview} onClick={() => setPreview(!preview)}>
            <Eye size={15} aria-hidden="true" />{L("Preview")}
          </button>
          {existing && !existing.hidden && <button type="button" className="icon-btn"
            title={L("Open published application")} aria-label={L("Open published application")} onClick={() => onOpenApp(existing)}>
            <ExternalLink size={16} aria-hidden="true" />
          </button>}
          {existing && !existing.hidden && <button type="button" className="icon-btn" disabled={hiding || working}
            title={L("Remove from sidebar")} aria-label={L("Remove from sidebar")} onClick={async () => {
              setHiding(true);
              setManagementError("");
              try { await onHideApp(existing); }
              catch (error) { setManagementError(error instanceof Error ? error.message : String(error)); }
              finally { setHiding(false); }
            }}><EyeOff size={16} aria-hidden="true" /></button>}
          <button type="button" className="btn-primary" disabled={!editor.complete || working || Boolean(existing && !existing.hidden && !modified)}
            title={publishHint || undefined} onClick={() => void editor.publish()}>
            {editor.busy ? L("Saving…") : existing && !existing.hidden ? L("Publish changes") : L("Publish application")}
          </button>
      </>, actionsHost)}
      {!editor.storageOk && <p role="alert" className="hw-error interface-error">
        {L("A local draft copy could not be saved. Unsaved changes may be lost when Studio closes.")}
      </p>}
      {!designerOpen && editor.error && <p role="alert" className="hw-error interface-error">{editor.error}</p>}
      {(editor.canvasError || !canvasWithinLimits(design.widgets)) && <p role="alert" className="hw-error interface-error">
        {editor.canvasError || editor.canvasLimitMessage}
      </p>}
      {managementError && <p role="alert" className="hw-error interface-error">{managementError}</p>}
      {leftPanel && !preview && createPortal(<StudioPalette aria-label={L("Components")} filter={filter} onFilter={setFilter}
          placeholder={L("Search components")}>
          {componentGroups.map(({ label, kinds }) => ({ label, kinds: kinds.filter((kind) =>
            L(widgetLabels[kind]).toLocaleLowerCase().includes(query)) })).filter(({ kinds }) => kinds.length > 0)
          .map(({ label, kinds }) => <PaletteSection key={label} title={L(label)} count={kinds.length} forceOpen={Boolean(query)}>
            {kinds.map((kind) => {
              const Icon = componentIcons[kind];
              return <PaletteTile key={kind} icon={<Icon size={16} />} label={L(widgetLabels[kind])}
                disabled={working || design.widgets.length >= 24} onClick={() => { revealAdded.current = true; editor.add(kind); }} />;
            })}
          </PaletteSection>)}
        </StudioPalette>, leftPanel)}
      {visible && preview && <PreviewOverflowNotice viewportRef={previewRef} L={L} />}
      <div className="interface-workbench">
        <StudioCanvasSurface ref={stageRef} className={`interface-stage${preview ? " interface-stage-preview" : ""}${panning ? " interface-stage-panning" : ""}`} role="region" aria-label={L("Interface canvas")}>
          {!preview && <StudioCanvasPattern {...view} />}
          {preview ? <PublishedCanvas ref={previewRef}>{layout}</PublishedCanvas> : <div className="interface-screen" style={{ transform: `translate(${view.x}px, ${view.y}px) scale(${view.zoom})` }}>{layout}</div>}
        </StudioCanvasSurface>
        {!preview && <div className="canvas-toolbar interface-canvas-toolbar">
          <CanvasZoomControls locale={ctx.locale} percent={view.zoom >= 0.01 ? Math.round(view.zoom * 100) : Number((view.zoom * 100).toPrecision(2))}
            zoomIn={() => zoomBy(1.2)} zoomOut={() => zoomBy(1 / 1.2)} fit={fit} />
        </div>}

      </div>
      {rightPanel && !preview && createPortal(
        <StudioPanelTabs label={L("Connections")} active={panelTab} onChange={(id) => setPanelTab(id as typeof panelTab)} tabs={[
          { id: "inspector", label: ctx.t("canvas.inspector"), icon: <Sliders size={14} />, content:
            <fieldset className="miniapp-designer" disabled={working}>
              <ComponentInspector editor={editor} L={L} />
              <InterfacePorts design={design} entries={editor.entries} exits={editor.exits} addPort={editor.addPort}
                setInputs={(inputs) => editor.replace("inputs", inputs)} setOutputs={(outputs) => editor.replace("outputs", outputs)} L={L} />
            </fieldset> },
          { id: "designer", label: L("Interface designer"), icon: <Sparkles size={14} />, content:
            visible && <InterfaceDesignerDialog editor={editor} models={models} locale={ctx.locale} L={L}
              onGenerated={() => setPreview(false)} /> },
        ]} />, rightPanel)}
    </section>
  );
}
