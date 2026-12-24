import { PanelResizer } from "../components/PanelResizer";
import { Suspense, useEffect, useState } from "react";
import { Background, MiniMap, Panel, ReactFlow, useStore } from "@xyflow/react";
import {
  AlertTriangle,
  CloudUpload,
  CircleAlert,
  Check,
  Copy,
  Crosshair,
  Eye,
  EyeOff,
  FolderOpen,
  LayoutGrid,
  Maximize,
  Map as MapIcon,
  Minus,
  Pencil,
  Play,
  Radio,
  Plus,
  Save,
  Sliders,
  Sparkles,
  Square,
  Trash2,
  X,
} from "lucide-react";
import { arePortsCompatible } from "../components/nodePorts";
import { Sidebar } from "../components/Sidebar";
import { ConsolePanel } from "../components/ConsolePanel";
import { useGraphStore } from "../store/useGraphStore";
import { NODE_BLUEPRINTS, isResourceKind, type LoorsNodeKind } from "../types/graph";
import { useContextMenu, type ContextMenuItem } from "../components/ContextMenu";
import { TabAddMenu } from "./TabAddMenu";
import { PublishModal } from "../components/PublishModal";
import { PanelToggle } from "../components/PanelToggle";
import { SimulateButton } from "../components/SimulateButton";
import { Inspector, ArchitectChat, edgeTypes, nodeTypes } from "./appShared";
import type { StudioCtx } from "./useStudioState";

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

/** Its own component so that zooming re-renders this number and nothing else. */
function CanvasZoom({ label }: { label: string }) {
  const percent = useStore((flow) => Math.round(flow.transform[2] * 100));
  return <output className="canvas-zoom tabular-nums" aria-label={label}>{percent}%</output>;
}

export function StudioWorkspace({ ctx }: { ctx: StudioCtx }) {
  const { locale, t, resolvedTheme, fitView, zoomIn, zoomOut, setLauncherOpen, setStudioWelcome, setIoOpen, harnessLeftWidth, setHarnessLeftWidth, harnessRightWidth, setHarnessRightWidth, renamingHarness, setRenamingHarness, harnessNotice, setHarnessNotice, canvasFar, setInspectorEdgeId, closingHarnessId, triggerArmed, quickAdd, setQuickAdd, justSaved, canvasRef, harnessViewports, appMode, draftPersistenceError, rightPanelTab, setRightPanelTab, dimResourceEdges, setDimResourceEdges, selectedNodeId, workflowName, setWorkflowName, nodes, onNodesChange, onEdgesChange, onConnect, addNode, autoLayout, harnessTabs, activeHarnessTabId, switchHarnessTab, savedLibraryName, dirty, pendingGate, setSelectedNodeId, importWorkflow, runStatus, setConsoleOpen, sidebarCollapsed, rightPanelCollapsed, paletteHidden, setBanner, addNodeConnected, focusHarnessNode, displayNodes, displayEdges, readiness, openSetupChecklist, handleRun, handleStop, handleCanvasDrop, handlePaneDoubleClick, isRunning, saveHarness, saveFailure, handleSaveWorkflow, requestHarnessClose, statusCluster, screenToFlowPosition } = ctx;
  const contextMenu = useContextMenu();
  const [publishing, setPublishing] = useState(false);
  const es = locale === "es";
  const noHarness = harnessTabs.length === 0;

  // Right-click menus: a shortcut to actions that also live in the Inspector, the palette and the tab.
  const nodeMenu = (id: string): ContextMenuItem[] => {
    const node = nodes.find((candidate) => candidate.id === id);
    if (!node) return [];
    const store = useGraphStore.getState();
    const items: ContextMenuItem[] = [];
    if (!isResourceKind(node.data.kind)) {
      items.push({
        id: "run", label: es ? "Ejecutar desde aquí" : "Run from here", icon: <Play size={14} />, disabled: isRunning,
        onSelect: () => window.dispatchEvent(new CustomEvent("loors:run-workflow", { detail: { startNodeId: id } })),
      });
    }
    items.push(
      {
        id: "inspect", label: es ? "Abrir en el Inspector" : "Open in Inspector", icon: <Sliders size={14} />,
        onSelect: () => { setSelectedNodeId(id); setRightPanelTab("inspector"); },
      },
      { id: "duplicate", label: es ? "Duplicar" : "Duplicate", icon: <Copy size={14} />, onSelect: () => store.duplicateNode(id) },
      { id: "delete", label: es ? "Eliminar nodo" : "Delete node", icon: <Trash2 size={14} />, danger: true, separatorBefore: true, onSelect: () => store.deleteNode(id) },
    );
    return items;
  };
  const paneMenu = (x: number, y: number): ContextMenuItem[] => [
    {
      id: "add", label: es ? "Añadir nodo aquí…" : "Add node here…", icon: <Plus size={14} />,
      onSelect: () => setQuickAdd({ screenX: x, screenY: y, flowPos: screenToFlowPosition({ x, y }), query: "" }),
    },
    { id: "arrange", label: es ? "Organizar" : "Arrange", icon: <LayoutGrid size={14} />, separatorBefore: true, onSelect: () => autoLayout() },
    { id: "fit", label: es ? "Ajustar vista" : "Fit view", icon: <Maximize size={14} />, onSelect: () => void fitView({ padding: 0.2, duration: 200 }) },
  ];
  const edgeMenu = (id: string): ContextMenuItem[] => [
    {
      id: "delete", label: es ? "Eliminar conexión" : "Delete connection", icon: <Trash2 size={14} />, danger: true,
      onSelect: () => useGraphStore.getState().deleteGraphElements([], [id]),
    },
  ];
  const tabMenu = (tabId: string, isActive: boolean): ContextMenuItem[] => {
    const items: ContextMenuItem[] = [
      {
        id: "rename", label: es ? "Renombrar" : "Rename", icon: <Pencil size={14} />,
        onSelect: () => { if (!isActive) switchHarnessTab(tabId); setRenamingHarness(true); },
      },
    ];
    if (isActive) {
      items.push({
        id: "save", label: es ? "Guardar en la biblioteca" : "Save to library", icon: <Save size={14} />,
        onSelect: () => void handleSaveWorkflow(),
      });
    }
    items.push({
      id: "close", label: es ? "Cerrar pestaña" : "Close tab", icon: <X size={14} />, separatorBefore: true,
      onSelect: () => requestHarnessClose(tabId),
    });
    return items;
  };
  const viewportWidth = useViewportWidth();
  // The minimap is off by default: it is mostly noise on small graphs and collides with the dock.
  const [showMinimap, setShowMinimap] = useState(() => localStorage.getItem("loors_canvas_minimap") === "1");
  const toggleMinimap = () => setShowMinimap((on) => {
    localStorage.setItem("loors_canvas_minimap", on ? "0" : "1");
    return !on;
  });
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
    if (appMode === "harness" && inspectorOverlay) setRightPanelOpen(false);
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
            label={locale === "es" ? "Ajustar panel izquierdo" : "Resize left panel"}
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
              {locale === "es"
                ? "No se pudo guardar una copia local del borrador. Los cambios sin guardar podrían perderse al cerrar Studio."
                : "A local draft copy could not be saved. Unsaved changes may be lost when Studio closes."}
            </div>
          )}
          <div className="harness-tabbar harness-header" role="tablist" aria-label="Workflow tabs">
            <PanelToggle side="left" locale={locale} />
            <div className="harness-tabs-scroll">
              {harnessTabs.map((tab, tabIndex) => {
                const isActive = tab.id === activeHarnessTabId;
                const status = isActive ? runStatus : tab.runStatus;
                const title = isActive ? workflowName : tab.workflowName;
                const duplicateTitle = harnessTabs.some((other) => other.id !== tab.id && (
                  other.id === activeHarnessTabId ? workflowName : other.workflowName
                ) === title);
                const visibleTitle = duplicateTitle ? `${tabIndex + 1}. ${title}` : title;
                const tabDirty = isActive ? dirty : tab.dirty;
                const tabSavedName = isActive ? savedLibraryName : tab.savedLibraryName;
                const documentStatus = tabDirty
                  ? (locale === "es" ? "Cambios sin guardar" : "Unsaved changes")
                  : tabSavedName ? (locale === "es" ? "Guardado" : "Saved") : "";
                const hasGate = Boolean(isActive ? pendingGate : tab.pendingGate);
                return (
                  <div
                    key={tab.id}
                    role="tab"
                    aria-selected={isActive}
                    className={`harness-tab ${isActive ? "active" : ""} ${status === "running" ? "is-running" : ""}`}
                    tabIndex={0}
                    onContextMenu={(event) => contextMenu.open(event, tabMenu(tab.id, isActive))}
                    title={[visibleTitle, documentStatus].filter(Boolean).join(" · ")}
                    onKeyDown={(event) => {
                      if (event.target !== event.currentTarget || !["Enter", " "].includes(event.key)) return;
                      event.preventDefault();
                      if (!isActive) switchHarnessTab(tab.id);
                    }}
                    onClick={() => {
                      if (!isActive) {
                        switchHarnessTab(tab.id);
                      }
                    }}
                  >
                    <span
                      className={`harness-tab-dot ${
                        hasGate
                          ? "gate"
                          : status === "running"
                            ? "running"
                            : status === "completed"
                              ? "done"
                              : status === "failed"
                                ? "failed"
                                : ""
                      }`}
                    />
                    {isActive && renamingHarness ? (
                      <input
                        className="harness-tab-rename"
                        autoFocus
                        value={workflowName}
                        aria-label={locale === "es" ? "Nombre del flujo de trabajo" : "Workflow name"}
                        onClick={(e) => e.stopPropagation()}
                        onChange={(e) => setWorkflowName(e.target.value)}
                        onBlur={() => setRenamingHarness(false)}
                        onKeyDown={(e) => {
                          e.stopPropagation();
                          if (e.key === "Enter" || e.key === "Escape") setRenamingHarness(false);
                        }}
                      />
                    ) : (
                      <span
                        className="harness-tab-title truncate-text"
                        onDoubleClick={() => { if (isActive) setRenamingHarness(true); }}
                      >
                        {visibleTitle || (locale === "es" ? "Flujo de trabajo" : "Workflow")}
                      </span>
                    )}
                    {tabDirty && <span className="harness-tab-unsaved" aria-label={documentStatus} />}
                    <button
                      type="button"
                      className="harness-tab-close"
                      disabled={closingHarnessId === tab.id}
                      title={locale === "es" ? "Cerrar pestaña" : "Close tab"}
                      onClick={(e) => {
                        e.stopPropagation();
                        requestHarnessClose(tab.id);
                      }}
                    >
                      <X size={12} />
                    </button>
                  </div>
                );
              })}
              <TabAddMenu
                locale={locale}
                onNew={() => { setStudioWelcome(false); setLauncherOpen(true); }}
                onOpenLibrary={() => setIoOpen(true)}
              />
            </div>
            {harnessNotice?.tabId === activeHarnessTabId && (
              <span className="harness-tab-notice" role="status" title={harnessNotice.text}>{harnessNotice.text}</span>
            )}
            <div className="harness-header-actions">
              {statusCluster}
              {!noHarness && (
              <button
                  type="button"
                  className="icon-btn harness-save-btn"
                  title={justSaved ? (locale === "es" ? "Guardado" : "Saved") : (locale === "es" ? "Guardar flujo de trabajo (Ctrl+S)" : "Save workflow (Ctrl+S)")}
                  aria-label={locale === "es" ? "Guardar flujo de trabajo" : "Save workflow"}
                  onClick={() => void handleSaveWorkflow(false)}
                >
                  {justSaved ? <Check size={16} className="u-success" /> : <Save size={16} />}
                  {dirty && !justSaved && <span className="harness-save-dot" />}
                </button>
              )}
              {!noHarness && (
                <button
                  type="button"
                  className="icon-btn"
                  title={locale === "es" ? "Publicar en servidor" : "Publish to a server"}
                  aria-label={locale === "es" ? "Publicar en servidor" : "Publish to a server"}
                  onClick={() => setPublishing(true)}
                >
                  <CloudUpload size={16} />
                </button>
              )}
              {publishing && <PublishModal onClose={() => setPublishing(false)} />}
              {!noHarness && <span className="header-sep" aria-hidden="true" />}
              {noHarness ? null : isRunning || triggerArmed ? (
                <button type="button" className="btn-danger" onClick={() => void handleStop()}>
                  <Square size={14} />
                  <span>{t("nav.stop")}</span>
                </button>
              ) : !readiness.ready ? (
                <button
                  type="button"
                  className="btn-secondary run-needs-setup"
                  title={locale === "es" ? "Completa la configuración para poder ejecutar" : "Finish setup to run"}
                  onClick={openSetupChecklist}
                >
                  <CircleAlert size={16} />
                  <span>
                    {locale === "es"
                      ? readiness.missing === 1 ? "Falta 1 paso" : `Faltan ${readiness.missing} pasos`
                      : readiness.missing === 1 ? "1 step left" : `${readiness.missing} steps left`}
                  </span>
                </button>
              ) : nodes.some((node) => node.data.kind === "trigger") ? (
                <>
                  <button type="button" className="btn-secondary" onClick={() => handleRun(undefined, true)}>
                    <Play size={14} />
                    <span>{locale === "es" ? "Probar ahora" : "Test now"}</span>
                  </button>
                  <button type="button" className="btn-primary" onClick={() => handleRun()}>
                    <Radio size={14} />
                    <span>{locale === "es" ? "Activar" : "Activate"}</span>
                  </button>
                </>
              ) : (
                <button type="button" className="btn-primary" onClick={() => handleRun()}>
                  <Play size={14} />
                  <span>{t("nav.run")}</span>
                </button>
              )}
              {readiness.ready && <SimulateButton disabled={isRunning} />}
              <PanelToggle side="right" locale={locale} />
            </div>
          </div>

          <main
            ref={canvasRef}
            className="loors-canvas"
            onDragOver={(e) => e.preventDefault()}
            onDrop={handleCanvasDrop}
            onDoubleClick={handlePaneDoubleClick}
          >
            {noHarness && (
              <div
                className="harness-empty-state"
                role="status"
                style={{
                  position: "absolute", inset: 0, zIndex: 5, display: "flex", flexDirection: "column",
                  alignItems: "center", justifyContent: "center", gap: 12, background: "var(--bg)",
                  color: "var(--muted)", textAlign: "center", padding: 24,
                }}
              >
                <strong style={{ color: "var(--text)", fontSize: 15 }}>
                  {locale === "es" ? "No hay ningún flujo de trabajo cargado" : "No workflow loaded"}
                </strong>
                <span style={{ fontSize: 13 }}>
                  {locale === "es"
                    ? "Crea uno nuevo o abre uno guardado de la biblioteca."
                    : "Create a new one or open a saved one from the library."}
                </span>
                <div style={{ display: "flex", gap: 8 }}>
                  <button type="button" className="btn-primary" onClick={() => { setStudioWelcome(false); setLauncherOpen(true); }}>
                    <Plus size={14} />
                    <span>{locale === "es" ? "Nuevo flujo de trabajo" : "New workflow"}</span>
                  </button>
                  <button type="button" className="btn-secondary" onClick={() => setIoOpen(true)}>
                    <FolderOpen size={14} />
                    <span>{locale === "es" ? "Abrir de la biblioteca" : "Open from library"}</span>
                  </button>
                </div>
              </div>
            )}
            <ReactFlow
              className={canvasFar ? "canvas-overview" : undefined}
              nodes={displayNodes}
              edges={displayEdges}
              nodeTypes={nodeTypes}
              edgeTypes={edgeTypes}
              onNodesChange={onNodesChange}
              onEdgesChange={onEdgesChange}
              onConnect={onConnect}
              isValidConnection={(connection) => {
                const source = connection.sourceHandle ?? "exec";
                return arePortsCompatible(connection.sourceHandle, connection.targetHandle)
                  && (source.endsWith("_ref") || !displayEdges.some((edge) =>
                    edge.source === connection.source && (edge.sourceHandle ?? "exec") === source
                  ));
              }}
              onConnectEnd={(_, connection) => {
                if (connection.isValid || !connection.fromHandle || !connection.toHandle) return;
                if (!arePortsCompatible(connection.fromHandle.id, connection.toHandle.id)) {
                  setBanner(locale === "es"
                    ? "Los puertos de recursos deben ser del mismo tipo."
                    : "Resource ports must have the same type.");
                } else {
                  const source = connection.fromHandle.type === "source" ? connection.fromHandle : connection.toHandle;
                  const port = source.id ?? "exec";
                  if (!port.endsWith("_ref") && displayEdges.some((edge) =>
                    edge.source === source.nodeId && (edge.sourceHandle ?? "exec") === port
                  )) {
                    setBanner(locale === "es"
                      ? "Este puerto ya tiene una salida de flujo."
                      : "This port already has an outgoing flow connection.");
                  }
                }
              }}
              onNodeContextMenu={(event, node) => {
                setSelectedNodeId(node.id);
                contextMenu.open(event, nodeMenu(node.id));
              }}
              onPaneContextMenu={(event) => contextMenu.open(event, paneMenu(event.clientX, event.clientY))}
              onEdgeContextMenu={(event, edge) => contextMenu.open(event, edgeMenu(edge.id))}
              onNodeClick={(_, node) => {
                setSelectedNodeId(node.id);
                setRightPanelTab("inspector");
                setQuickAdd(null);
              }}
              onPaneClick={() => {
                setSelectedNodeId(null);
                setQuickAdd(null);
              }}
              deleteKeyCode={["Backspace", "Delete"]}
              onBeforeDelete={async ({ nodes, edges }) => {
                useGraphStore.getState().deleteGraphElements(
                  nodes.map((node) => node.id),
                  edges.map((edge) => edge.id),
                );
                return false;
              }}
              onMoveEnd={(_, viewport) => {
                if (appMode === "harness" && canvasRef.current?.clientWidth) {
                  harnessViewports.current.set(activeHarnessTabId, viewport);
                }
              }}
              minZoom={0.2}
              colorMode={resolvedTheme}
            >
              <Background gap={22} size={1} color="var(--line)" />
              {showMinimap && (
                <MiniMap
                  nodeColor="var(--muted)"
                  nodeStrokeWidth={0}
                  nodeBorderRadius={3}
                  maskColor="color-mix(in srgb, var(--scrim) 70%, transparent)"
                  pannable
                  zoomable
                />
              )}
              <Panel position="bottom-left" className="canvas-toolbar">
                <div className="canvas-toolbar-group">
                  <button type="button" className="canvas-tool-btn" title={locale === "es" ? "Alejar" : "Zoom out"} aria-label={locale === "es" ? "Alejar" : "Zoom out"} onClick={() => zoomOut({ duration: 160 })}>
                    <Minus size={16} />
                  </button>
                  <CanvasZoom label={locale === "es" ? "Zoom del lienzo" : "Canvas zoom"} />
                  <button type="button" className="canvas-tool-btn" title={locale === "es" ? "Acercar" : "Zoom in"} aria-label={locale === "es" ? "Acercar" : "Zoom in"} onClick={() => zoomIn({ duration: 160 })}>
                    <Plus size={16} />
                  </button>
                  <button type="button" className="canvas-tool-btn" title={locale === "es" ? "Ajustar a la vista" : "Fit to view"} aria-label={locale === "es" ? "Ajustar a la vista" : "Fit to view"} onClick={() => fitView({ padding: 0.16, duration: 250 })}>
                    <Maximize size={16} />
                  </button>
                </div>
                <span className="canvas-toolbar-sep" aria-hidden="true" />
                <div className="canvas-toolbar-group">
                  <button
                    type="button"
                    className="canvas-tool-btn has-label"
                    title={t("canvas.arrange")}
                    onClick={() => {
                      autoLayout();
                      setTimeout(() => fitView({ padding: 0.16, duration: 250 }), 30);
                    }}
                  >
                    <LayoutGrid size={16} />
                    <span>{t("canvas.arrange")}</span>
                  </button>
                  <button
                    type="button"
                    className={`canvas-tool-btn ${dimResourceEdges ? "active" : ""}`}
                    aria-pressed={dimResourceEdges}
                    aria-label={locale === "es" ? "Atenuar conexiones de recursos" : "Dim resource connections"}
                    title={locale === "es" ? "Atenuar conexiones de recursos" : "Dim resource connections"}
                    onClick={() => setDimResourceEdges(!dimResourceEdges)}
                  >
                    {dimResourceEdges ? <EyeOff size={16} /> : <Eye size={16} />}
                  </button>
                  <button
                    type="button"
                    className={`canvas-tool-btn ${showMinimap ? "active" : ""}`}
                    aria-pressed={showMinimap}
                    aria-label={locale === "es" ? "Minimapa" : "Minimap"}
                    title={locale === "es" ? "Minimapa" : "Minimap"}
                    onClick={toggleMinimap}
                  >
                    <MapIcon size={16} />
                  </button>
                  {selectedNodeId && (
                    <button
                      type="button"
                      className="canvas-tool-btn"
                      title={locale === "es" ? "Centrar selección" : "Center selection"}
                      aria-label={locale === "es" ? "Centrar selección" : "Center selection"}
                      onClick={() => focusHarnessNode(selectedNodeId)}
                    >
                      <Crosshair size={16} />
                    </button>
                  )}
                </div>
              </Panel>
            </ReactFlow>

            {contextMenu.menu}
            {quickAdd && (
              <div
                className="quick-add-menu"
                style={{
                  left: Math.min(
                    Math.max(16, quickAdd.screenX - (sidebarCollapsed ? 24 : 268)),
                    window.innerWidth - 580
                  ),
                  top: Math.min(quickAdd.screenY - 52, window.innerHeight - 360),
                }}
              >
                <input
                  type="text"
                  autoFocus
                  placeholder={quickAdd.fromNodeId
                    ? (locale === "es" ? "Añadir el siguiente paso…" : "Add the next step…")
                    : (locale === "es" ? "Añadir nodo aquí…" : "Add a node here…")}
                  value={quickAdd.query}
                  onChange={(e) =>
                    setQuickAdd({ ...quickAdd, query: e.target.value })
                  }
                  onKeyDown={(e) => {
                    if (e.key === "Escape") setQuickAdd(null);
                  }}
                />
                <div className="quick-add-list">
                  {(Object.keys(NODE_BLUEPRINTS) as LoorsNodeKind[])
                    .filter((k) => k !== "custom")
                    .filter((k) => {
                      const q = quickAdd.query.trim().toLowerCase();
                      if (!q) return true;
                      const bp = NODE_BLUEPRINTS[k];
                      return (
                        bp.label.toLowerCase().includes(q) ||
                        bp.description.toLowerCase().includes(q)
                      );
                    })
                    .slice(0, 8)
                    .map((k) => {
                      const bp = NODE_BLUEPRINTS[k];
                      return (
                        <button
                          key={k}
                          type="button"
                          className="quick-add-item"
                          onClick={() => {
                            if (quickAdd.fromNodeId) addNodeConnected(k, quickAdd.fromNodeId);
                            else addNode(k, quickAdd.flowPos);
                            setRightPanelTab("inspector");
                            setQuickAdd(null);
                          }}
                        >
                          <span
                            className="loors-node-dot"
                            style={{ background: bp.accent }}
                          />
                          <span>{bp.label}</span>
                        </button>
                      );
                    })}
                </div>
              </div>
            )}
          </main>

          <ConsolePanel onFocusNode={focusHarnessNode} />
        </div>

        {!rightPanelCollapsed && !inspectorOverlay && (
          <PanelResizer
            label={locale === "es" ? "Ajustar panel derecho" : "Resize right panel"}
            side="right"
            width={harnessRightWidth}
            min={280}
            max={640}
            defaultWidth={360}
            storageKey="loors_harness_right_w"
            onResize={setHarnessRightWidth}
          />
        )}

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
                const applied = opts.summary || (locale === "es" ? `Flujo de trabajo aplicado: ${wf.name}` : `Workflow applied: ${wf.name}`);
                setHarnessNotice({ tabId, text: applied });
                if (shouldSave) {
                  void saveHarness(tabId, true).catch((error) => setBanner(saveFailure(error)));
                }
                }}
              />
            </Suspense>
          </div>
        </aside>
      </div>
    </>
  );
}
