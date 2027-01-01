/** The miniapp workbench combines the palette, live layout and connection inspector. */

import { useLayoutEffect, useRef, useState } from "react";
import { StudioPalette } from "../../components/StudioPalette";
import { PaletteTile } from "../../components/PaletteTile";
import { PaletteSection } from "../../components/PaletteSection";
import { StudioPanelTabs } from "../studio/StudioPanelTabs";
import { CanvasZoomControls } from "../studio/CanvasZoomControls";
import { StudioCanvasSurface } from "../studio/StudioCanvasSurface";
import { createPortal } from "react-dom";
import { ExternalLink, Eye, EyeOff, PanelsTopLeft, Sparkles, Sliders } from "lucide-react";
import { translator } from "../../translations/translate";
import type { StudioCtx } from "../useStudioState";
import { ComponentInspector } from "./ComponentInspector";
import { InterfacePorts } from "./InterfacePorts";
import { PublishedCanvas } from "./PublishedCanvas";
import { MiniAppLayout } from "./MiniAppLayout";
import { componentGroups, componentIcons, previewData } from "./interfaceCatalog";
import { validPorts, widgetIssues, widgetLabels, type MiniApp } from "./model";
import { useInterfaceDesign } from "./useInterfaceDesign";
import { useCanvasZoom } from "./useCanvasZoom";
import { useCanvasPan } from "./useCanvasPan";
import { readAppIcon } from "./appIcons";
import { AppIconPicker } from "./AppIconPicker";
import { InterfaceDesignerDialog } from "./InterfaceDesignerDialog";
import { useArchitectModels } from "../../components/architectChat/useArchitectModels";
import { useGraphStore } from "../../store/useGraphStore";

export function MiniAppDesigner({ ctx, existing, visible, nodeId, onSave, onOpenApp, onHideApp, leftPanel, rightPanel, preview, setPreview }: {
  ctx: StudioCtx;
  preview: boolean;
  setPreview: (preview: boolean) => void;
  leftPanel: HTMLDivElement | null;
  rightPanel: HTMLDivElement | null;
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
  const { zoom, setZoom, MIN_ZOOM, MAX_ZOOM } = useCanvasZoom(stageRef, visible && !preview);
  const { pan, panning, reset: resetPan } = useCanvasPan(stageRef, visible && !preview);
  const revealAdded = useRef(false);
  const editorScroll = useRef({ left: 0, top: 0 });
  useLayoutEffect(() => {
    stageRef.current?.scrollTo(preview ? { left: 0, top: 0 } : editorScroll.current);
  }, [preview]);
  const togglePreview = () => {
    const stage = stageRef.current;
    if (!preview && stage) editorScroll.current = { left: stage.scrollLeft, top: stage.scrollTop };
    setPreview(!preview);
  };
  const editor = useInterfaceDesign(ctx, existing, nodeId, onSave, visible);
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
    if (box.bottom > viewport.bottom - 16) stage.scrollTop += box.bottom - viewport.bottom + 16;
    if (box.top < viewport.top + 16) stage.scrollTop += box.top - viewport.top - 16;
    if (box.right > viewport.right - 16) stage.scrollLeft += box.right - viewport.right + 16;
  }, [design.widgets]);
  const fitCanvas = () => {
    const stage = stageRef.current;
    const layout = stage?.querySelector<HTMLElement>(".miniapp-layout");
    if (!stage || !layout) return;
    resetPan();
    const width = Math.max(layout.scrollWidth, layout.offsetWidth);
    const height = Math.max(layout.scrollHeight, layout.offsetHeight);
    setZoom(Math.max(MIN_ZOOM, Math.min(1, (stage.clientWidth - 36) / width, (stage.clientHeight - 72) / height)));
    stage.scrollTo(0, 0);
  };
  const visualDraft = {
    ...draft,
    design: { ...design, widgets: design.widgets.map((widget) => ({
      ...widget, output: widget.kind === "text" && !widget.output && widget.content ? "" : widget.id,
    })) },
  };
  const incomplete = design.widgets.find((widget) => Object.values(widgetIssues(widget, design)).some(Boolean));
  const publishHint = !editor.name.trim() ? L("Give your miniapp a name.")
    : design.widgets.length === 0 ? L("Add a component to publish this miniapp.")
    : incomplete ? L("Review the settings and connections for {name}.", { name: incomplete.label || L(widgetLabels[incomplete.kind]) })
    : !validPorts(design, ctx.nodes) ? L("Review the workflow inputs and outputs.")
    : "";

  const layout = design.widgets.length === 0 ? <div className="interface-blank">
    <PanelsTopLeft size={30} aria-hidden="true" />
    <p>{L("Choose a component to start designing your miniapp.")}</p>
  </div> : <MiniAppLayout app={visualDraft} outputs={previewData(design.widgets, L)}
    send={async () => true} busy={false} sample L={L}
    editing={preview || working ? undefined : { selected: selected?.id ?? null, select: editor.setSelectedId, place: editor.place, setBounds: editor.setBounds }} />;

  return (
    <section className="interface-designer" aria-label={L("Interface designer")} hidden={!visible}>
      <header className="interface-toolbar">
        <AppIconPicker icon={readAppIcon(design.icon)} disabled={working} onSelect={editor.setIcon} L={L} />
        <label className="interface-name">
          <span>{L("Application name")}</span>
          <input value={editor.name} maxLength={100} disabled={working} onChange={(event) => editor.setName(event.target.value)} />
        </label>
        <div className="harness-header-actions interface-toolbar-actions">
          <button type="button" className="btn-secondary" aria-pressed={preview} onClick={togglePreview}>
            <Eye size={15} aria-hidden="true" />{L("Preview")}
          </button>
          {existing && !existing.hidden && <button type="button" className="icon-btn"
            title={L("Open published miniapp")} aria-label={L("Open published miniapp")} onClick={() => onOpenApp(existing)}>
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
            {editor.busy ? L("Saving…") : existing && !existing.hidden ? L("Publish changes") : L("Publish miniapp")}
          </button>
        </div>
      </header>
      {!designerOpen && editor.error && <p role="alert" className="hw-error interface-error">{editor.error}</p>}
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
      <div className="interface-workbench">
        <StudioCanvasSurface ref={stageRef} className={`interface-stage${preview ? " interface-stage-preview" : ""}${panning ? " interface-stage-panning" : ""}`} role="region" aria-label={L("Interface canvas")}
          style={preview ? undefined : { backgroundPosition: `${pan.x}px ${pan.y}px` }}>
          {preview ? <PublishedCanvas>{layout}</PublishedCanvas> : <div className="interface-screen" style={{ zoom, position: "relative", left: pan.x / zoom, top: pan.y / zoom }}>{layout}</div>}
        </StudioCanvasSurface>
        {!preview && <div className="canvas-toolbar interface-canvas-toolbar">
          <CanvasZoomControls locale={ctx.locale} percent={Math.round(zoom * 100)}
            zoomIn={() => setZoom((value) => Math.min(MAX_ZOOM, value * 1.2))}
            zoomOut={() => setZoom((value) => Math.max(MIN_ZOOM, value / 1.2))} fit={fitCanvas} />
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
              onGenerated={() => { setPreview(false); setPanelTab("inspector"); }} /> },
        ]} />, rightPanel)}
    </section>
  );
}
