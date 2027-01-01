/** The canvas of the open workflow and what floats over it. */

import { useState } from "react";
import { Background, MiniMap, ReactFlow } from "@xyflow/react";
import { StudioCanvasSurface, studioCanvasDots } from "./StudioCanvasSurface";
import {
  Copy,
  FolderOpen,
  LayoutGrid,
  Maximize,
  PanelsTopLeft,
  Play,
  Plus,
  Sliders,
  Trash2,
} from "lucide-react";
import type { ContextMenuControl, ContextMenuItem } from "../../components/ContextMenu";
import { arePortsCompatible } from "../../components/nodePorts";
import { useGraphStore } from "../../store/useGraphStore";
import { tr } from "../../translations/translate.ts";
import { isResourceKind } from "../../types/graph";
import { edgeTypes, nodeTypes } from "../appShared";
import type { StudioCtx } from "../useStudioState";
import { CanvasToolbar } from "./CanvasToolbar";
import { QuickAddMenu } from "./QuickAddMenu";
import { WorkflowOpeningStatus } from "./WorkflowOpeningStatus";
import { useWorkflowOpening } from "./workflowOpening";

export function WorkflowCanvas({
  ctx,
  contextMenu,
  noHarness,
  onConnectInterface,
}: {
  ctx: StudioCtx;
  contextMenu: ContextMenuControl;
  noHarness: boolean;
  onConnectInterface: (nodeId: string) => void;
}) {
  const {
    quickAdd,
    locale,
    setRightPanelTab,
    setQuickAdd,
    nodes,
    isRunning,
    setSelectedNodeId,
    screenToFlowPosition,
    autoLayout,
    fitView,
    canvasRef,
    handleCanvasDrop,
    handlePaneDoubleClick,
    setLauncherOpen,
    setIoOpen,
    canvasFar,
    displayNodes,
    displayEdges,
    renderingWorkflow,
    onNodesChange,
    onEdgesChange,
    onConnect,
    setBanner,
    appMode,
    harnessViewports,
    activeHarnessTabId,
    resolvedTheme,
  } = ctx;

  // Right-click menus: a shortcut to actions that also live in the Inspector, the palette and the tab.
  const nodeMenu = (id: string): ContextMenuItem[] => {
    const node = nodes.find((candidate) => candidate.id === id);
    if (!node) return [];
    const store = useGraphStore.getState();
    const items: ContextMenuItem[] = [];
    if (!isResourceKind(node.data.kind)) {
      items.push({
        id: "run", label: tr(locale, "Run from here"), icon: <Play size={14} />, disabled: isRunning,
        onSelect: () => window.dispatchEvent(new CustomEvent("loors:run-workflow", { detail: { startNodeId: id } })),
      });
    }
    if (["task_input", "trigger", "output"].includes(node.data.kind)) {
      items.push({
        id: "interface", label: tr(locale, "Connect to an interface"), icon: <PanelsTopLeft size={14} />,
        onSelect: () => onConnectInterface(id),
      });
    }
    items.push(
      {
        id: "inspect", label: tr(locale, "Open in Inspector"), icon: <Sliders size={14} />,
        onSelect: () => { setSelectedNodeId(id); setRightPanelTab("inspector"); },
      },
      { id: "duplicate", label: tr(locale, "Duplicate"), icon: <Copy size={14} />, onSelect: () => store.duplicateNode(id) },
      { id: "delete", label: tr(locale, "Delete node"), icon: <Trash2 size={14} />, danger: true, separatorBefore: true, onSelect: () => store.deleteNode(id) },
    );
    return items;
  };
  const paneMenu = (x: number, y: number): ContextMenuItem[] => [
    {
      id: "add", label: tr(locale, "Add node here…"), icon: <Plus size={14} />,
      onSelect: () => setQuickAdd({ screenX: x, screenY: y, flowPos: screenToFlowPosition({ x, y }), query: "" }),
    },
    { id: "arrange", label: tr(locale, "Arrange"), icon: <LayoutGrid size={14} />, separatorBefore: true, onSelect: () => autoLayout() },
    { id: "fit", label: tr(locale, "Fit view"), icon: <Maximize size={14} />, onSelect: () => void fitView({ padding: 0.2, duration: 200 }) },
  ];
  const edgeMenu = (id: string): ContextMenuItem[] => [
    {
      id: "delete", label: tr(locale, "Delete connection"), icon: <Trash2 size={14} />, danger: true,
      onSelect: () => useGraphStore.getState().deleteGraphElements([], [id]),
    },
  ];
  // The minimap is off by default: it is mostly noise on small graphs and collides with the dock.
  const [showMinimap, setShowMinimap] = useState(() => localStorage.getItem("loors_canvas_minimap") === "1");
  const opening = useWorkflowOpening((state) => state.opening);
  const toggleMinimap = () => setShowMinimap((on) => {
    localStorage.setItem("loors_canvas_minimap", on ? "0" : "1");
    return !on;
  });
  return (
    <StudioCanvasSurface
      ref={canvasRef}
      className="loors-canvas"
      onDragOver={(e) => e.preventDefault()}
      onDrop={handleCanvasDrop}
      onDoubleClick={handlePaneDoubleClick}
    >
      {(opening || renderingWorkflow) && (
        <div className="workflow-opening-overlay" onDoubleClick={(event) => event.stopPropagation()}>
          <WorkflowOpeningStatus locale={locale} />
        </div>
      )}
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
            {tr(locale, "No workflow loaded")}
          </strong>
          <span style={{ fontSize: 13 }}>
            {tr(locale, "Create a new one or open a saved one from the library.")}
          </span>
          <div style={{ display: "flex", gap: 8 }}>
            <button type="button" className="btn-primary" onClick={() => setLauncherOpen(true)}>
              <Plus size={14} />
              <span>{tr(locale, "New workflow")}</span>
            </button>
            <button type="button" className="btn-secondary" onClick={() => setIoOpen(true)}>
              <FolderOpen size={14} />
              <span>{tr(locale, "Open from library")}</span>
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
            setBanner(tr(locale, "Resource ports must have the same type."));
          } else {
            const source = connection.fromHandle.type === "source" ? connection.fromHandle : connection.toHandle;
            const port = source.id ?? "exec";
            if (!port.endsWith("_ref") && displayEdges.some((edge) =>
              edge.source === source.nodeId && (edge.sourceHandle ?? "exec") === port
            )) {
              setBanner(tr(locale, "This port already has an outgoing flow connection."));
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
        <Background {...studioCanvasDots} />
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
        <CanvasToolbar ctx={ctx} showMinimap={showMinimap} toggleMinimap={toggleMinimap} />
      </ReactFlow>

      {contextMenu.menu}
      {quickAdd && (
        <QuickAddMenu ctx={ctx} quickAdd={quickAdd} />
      )}
    </StudioCanvasSurface>
  );
}
