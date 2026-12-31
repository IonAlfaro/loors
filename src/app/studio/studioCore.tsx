/** The state of the Studio: what is open, what is running and the canvas. */

import { useCallback, useEffect, useRef, useState } from "react";
import { useNodesInitialized, useReactFlow, useStore, type Viewport } from "@xyflow/react";
import { invoke, ignoreFailure} from "../../lib/bridge";
import { useTheme } from "../../lib/theme";
import type { SettingsTab } from "../../components/SettingsModal";
import { type UpdateCheckResult } from "../../components/UpdateModal";
import { useGraphStore } from "../../store/useGraphStore";
import { useI18n } from "../../i18n";
import { useWebAccess } from "./useWebAccess";
import { useBanner } from "./useBanner";
import { useEngineSummary } from "./useEngineSummary";
import { useStudioShortcuts } from "./useStudioShortcuts";
import { useBackendEvents } from "./useBackendEvents";
import { useDisplayGraph } from "./useDisplayGraph";

export function useStudioCore() {
  const { locale, t } = useI18n();
  const { resolved: resolvedTheme } = useTheme();
  const { screenToFlowPosition, fitView, setViewport, zoomIn, zoomOut, getNodes, getNodesBounds } = useReactFlow();
  const nodesInitialized = useNodesInitialized();
  const canvasRef = useRef<HTMLElement>(null);
  const harnessViewports = useRef(new Map<string, Viewport>());
  const fitReadable = useCallback((width: number, height: number) => {
    const graphNodes = getNodes();
    if (!graphNodes.length) return;
    const bounds = getNodesBounds(graphNodes);
    const pad = 56;
    // Narrower at the sides, where nothing covers the canvas: the text of the steps opens larger.
    const side = 32;
    const fitZoom = Math.min((width - side * 2) / bounds.width, (height - pad * 2) / bounds.height);
    const zoom = Math.min(1, Math.max(0.55, fitZoom));
    const x = bounds.width * zoom <= width - side * 2
      ? (width - bounds.width * zoom) / 2 - bounds.x * zoom
      : side - bounds.x * zoom;
    const y = bounds.height * zoom <= height - pad * 2
      ? (height - bounds.height * zoom) / 2 - bounds.y * zoom
      : pad - bounds.y * zoom;
    void setViewport({ x, y, zoom });
  }, [getNodes, getNodesBounds, setViewport]);
  const appMode = useGraphStore((s) => s.appMode);
  const draftPersistenceError = useGraphStore((s) => s.draftPersistenceError);
  const setAppMode = useGraphStore((s) => s.setAppMode);
  const rightPanelTab = useGraphStore((s) => s.rightPanelTab);
  const setRightPanelTab = useGraphStore((s) => s.setRightPanelTab);
  const dimResourceEdges = useGraphStore((s) => s.dimResourceEdges);
  const setDimResourceEdges = useGraphStore((s) => s.setDimResourceEdges);
  const selectedNodeId = useGraphStore((s) => s.selectedNodeId);
  const agentRunning = useGraphStore((s) => s.agentRunning);
  const agentActiveTitle = useGraphStore((s) => s.agentActiveTitle);

  const workflowName = useGraphStore((s) => s.workflowName);
  const setWorkflowName = useGraphStore((s) => s.setWorkflowName);
  const nodes = useGraphStore((s) => s.nodes);
  const edges = useGraphStore((s) => s.edges);
  const onNodesChange = useGraphStore((s) => s.onNodesChange);
  const onEdgesChange = useGraphStore((s) => s.onEdgesChange);
  const onConnect = useGraphStore((s) => s.onConnect);
  const addNode = useGraphStore((s) => s.addNode);
  const autoLayout = useGraphStore((s) => s.autoLayout);
  const harnessTabs = useGraphStore((s) => s.harnessTabs);
  const activeHarnessTabId = useGraphStore((s) => s.activeHarnessTabId);
  const createHarnessTab = useGraphStore((s) => s.createHarnessTab);
  const loadTemplate = useGraphStore((s) => s.loadTemplate);
  const setArchitectSeedPrompt = useGraphStore((s) => s.setArchitectSeedPrompt);
  const [launcherOpen, setLauncherOpen] = useState(false);
  const [studioWelcome, setStudioWelcome] = useState(false);
  useEffect(() => {
    if (appMode !== "harness" || localStorage.getItem("loors_studio_visited")) return;
    localStorage.setItem("loors_studio_visited", "1");
    const studio = useGraphStore.getState();
    if (!studio.dirty && !studio.savedLibraryName && studio.runStatus === "idle") {
      setStudioWelcome(true);
      setLauncherOpen(true);
    }
  }, [appMode]);
  const switchHarnessTab = useGraphStore((s) => s.switchHarnessTab);
  const closeHarnessTab = useGraphStore((s) => s.closeHarnessTab);
  const savedLibraryName = useGraphStore((s) => s.savedLibraryName);
  const dirty = useGraphStore((s) => s.dirty);
  const autoSaveHarnesses = useGraphStore((s) => s.autoSaveHarnesses);
  const pendingGates = useGraphStore((s) => s.pendingGates);
  const setSelectedNodeId = useGraphStore((s) => s.setSelectedNodeId);
  const exportWorkflow = useGraphStore((s) => s.exportWorkflow);
  const importWorkflow = useGraphStore((s) => s.importWorkflow);
  const selectedBackend = useGraphStore((s) => s.selectedBackend);
  const runStatus = useGraphStore((s) => s.runStatus);
  const loadedModelName = useGraphStore((s) => s.loadedModelName);
  const loadedContextSize = useGraphStore((s) => s.loadedContextSize);
  const modelLoadProgress = useGraphStore((s) => s.modelLoadProgress);
  const setModelLoadProgress = useGraphStore((s) => s.setModelLoadProgress);
  const upsertModelDownload = useGraphStore((s) => s.upsertModelDownload);
  const prepareRun = useGraphStore((s) => s.prepareRun);
  const applyEngineEvent = useGraphStore((s) => s.applyEngineEvent);
  const updateNodeConfig = useGraphStore((s) => s.updateNodeConfig);
  const consoleOpen = useGraphStore((s) => s.consoleOpen);
  const setConsoleOpen = useGraphStore((s) => s.setConsoleOpen);

  const [settingsOpen, setSettingsOpen] = useState(false);
  const [inboxOpen, setInboxOpen] = useState(false);
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("general");
  const [updateInfo, setUpdateInfo] = useState<UpdateCheckResult | null>(null);
  const [ioOpen, setIoOpen] = useState(false);
  const webAccess = useWebAccess();
  const leftPanelOpen = useGraphStore((s) => s.leftPanelOpen);
  const setLeftPanelOpen = useGraphStore((s) => s.setLeftPanelOpen);
  const rightPanelOpen = useGraphStore((s) => s.rightPanelOpen);
  const setRightPanelOpen = useGraphStore((s) => s.setRightPanelOpen);
  const sidebarCollapsed = !leftPanelOpen;
  const rightPanelCollapsed = !rightPanelOpen;
  const paletteHidden = sidebarCollapsed;
  const [harnessLeftWidth, setHarnessLeftWidth] = useState<number>(() => {
    const saved = Number(localStorage.getItem("loors_harness_left_w"));
    return Number.isFinite(saved) && saved >= 190 && saved <= 440 ? saved : 252;
  });
  const [harnessRightWidth, setHarnessRightWidth] = useState<number>(() => {
    const saved = Number(localStorage.getItem("loors_harness_right_w"));
    return Number.isFinite(saved) && saved >= 280 && saved <= 640 ? saved : 360;
  });

  const notices = useBanner({ locale });
  const { setBanner } = notices;
  const [renamingHarness, setRenamingHarness] = useState(false);
  const [harnessNotice, setHarnessNotice] = useState<{ tabId: string; text: string } | null>(null);
  // Only whether the canvas is far away: the exact zoom changes on every wheel step, and state
  // kept here re-renders the whole app.
  const canvasFar = useStore((flow) => flow.transform[2] < 0.7);
  const [inspectorEdgeId, setInspectorEdgeId] = useState<string | null>(null);
  const [pendingHarnessClose, setPendingHarnessClose] = useState<string | null>(null);
  const [closeError, setCloseError] = useState<string | null>(null);
  const [closingHarnessId, setClosingHarnessId] = useState<string | null>(null);
  const closeInProgress = useRef(false);
  const saveQueue = useRef(Promise.resolve());
  const [quickAdd, setQuickAdd] = useState<{
    screenX: number;
    screenY: number;
    flowPos: { x: number; y: number };
    query: string;
    /** When set, the picked node is added after this node and connected to it. */
    fromNodeId?: string;
  } | null>(null);
  const addNodeConnected = useGraphStore((s) => s.addNodeConnected);

  // "+" button on a node: open the quick-add menu next to it.
  useEffect(() => {
    const onQuickAddAfter = (event: Event) => {
      const { nodeId, x, y } = (event as CustomEvent<{ nodeId: string; x: number; y: number }>).detail;
      setQuickAdd({ screenX: x, screenY: y, flowPos: screenToFlowPosition({ x, y }), query: "", fromNodeId: nodeId });
    };
    window.addEventListener("loors:quick-add-after", onQuickAddAfter);
    return () => window.removeEventListener("loors:quick-add-after", onQuickAddAfter);
  }, [screenToFlowPosition]);

  // Something to know about a workflow that another view has just opened here.
  useEffect(() => {
    const onNotice = (event: Event) => setBanner((event as CustomEvent<string>).detail);
    window.addEventListener("loors:studio-notice", onNotice);
    return () => window.removeEventListener("loors:studio-notice", onNotice);
  }, [setBanner]);

  // Read again when a new workflow may be about to start and when one is saved.
  useEffect(() => {
    invoke<{ name: string }[]>("list_saved_workflows")
      .then((saved) => useGraphStore.setState({ savedWorkflowNames: saved.map((entry) => entry.name) }))
      .catch(() => {});
  }, [launcherOpen, ioOpen, savedLibraryName]);

  const engine = useEngineSummary({ locale, selectedBackend, settingsOpen, setBanner });

  useStudioShortcuts({
    appMode,
    setAppMode,
    consoleOpen,
    setConsoleOpen,
    leftPanelOpen,
    setLeftPanelOpen,
    rightPanelOpen,
    setRightPanelOpen,
  });

  // Silent background check for app updates on startup
  useEffect(() => {
    invoke<UpdateCheckResult>("check_app_update", { repo: null })
      .then((res) => {
        if (res.updateAvailable) {
          setUpdateInfo(res);
        }
      })
      .catch(ignoreFailure("update check"));
  }, []);

  useBackendEvents({ setModelLoadProgress, upsertModelDownload, applyEngineEvent });

  const focusHarnessNode = (id: string) => {
    setSelectedNodeId(id);
    setRightPanelOpen(true);
    setRightPanelTab("inspector");
    void fitView({ nodes: [{ id }], minZoom: 0.75, maxZoom: 1.15, padding: 0.4, duration: 200 });
  };

  const display = useDisplayGraph({
    locale,
    rightPanelTab,
    dimResourceEdges,
    selectedNodeId,
    nodes,
    edges,
    rightPanelCollapsed,
    canvasFar,
    inspectorEdgeId,
  });

  useEffect(() => {
    const canvas = canvasRef.current;
    if (appMode !== "harness" || !nodesInitialized || !canvas) return;
    const observer = new ResizeObserver(([entry]) => {
      if (!entry.contentRect.width || !entry.contentRect.height) return;
      observer.disconnect();
      const savedViewport = harnessViewports.current.get(activeHarnessTabId);
      if (savedViewport) void setViewport(savedViewport);
      else fitReadable(entry.contentRect.width, entry.contentRect.height);
    });
    observer.observe(canvas);
    return () => observer.disconnect();
  }, [appMode, activeHarnessTabId, nodesInitialized, fitReadable, setViewport]);
  return {
    locale,
    t,
    resolvedTheme,
    screenToFlowPosition,
    fitView,
    setViewport,
    zoomIn,
    zoomOut,
    getNodes,
    getNodesBounds,
    nodesInitialized,
    canvasRef,
    harnessViewports,
    fitReadable,
    appMode,
    draftPersistenceError,
    setAppMode,
    rightPanelTab,
    setRightPanelTab,
    dimResourceEdges,
    setDimResourceEdges,
    selectedNodeId,
    agentRunning,
    agentActiveTitle,
    workflowName,
    setWorkflowName,
    nodes,
    ...display,
    edges,
    onNodesChange,
    onEdgesChange,
    onConnect,
    addNode,
    autoLayout,
    harnessTabs,
    activeHarnessTabId,
    createHarnessTab,
    loadTemplate,
    setArchitectSeedPrompt,
    launcherOpen,
    setLauncherOpen,
    studioWelcome,
    setStudioWelcome,
    switchHarnessTab,
    closeHarnessTab,
    savedLibraryName,
    dirty,
    autoSaveHarnesses,
    pendingGates,
    setSelectedNodeId,
    exportWorkflow,
    importWorkflow,
    selectedBackend,
    runStatus,
    loadedModelName,
    loadedContextSize,
    modelLoadProgress,
    setModelLoadProgress,
    upsertModelDownload,
    prepareRun,
    applyEngineEvent,
    updateNodeConfig,
    consoleOpen,
    setConsoleOpen,
    settingsOpen,
    setSettingsOpen,
    inboxOpen,
    setInboxOpen,
    settingsTab,
    setSettingsTab,
    updateInfo,
    setUpdateInfo,
    ioOpen,
    setIoOpen,
    ...webAccess,
    leftPanelOpen,
    setLeftPanelOpen,
    rightPanelOpen,
    setRightPanelOpen,
    sidebarCollapsed,
    rightPanelCollapsed,
    paletteHidden,
    harnessLeftWidth,
    setHarnessLeftWidth,
    harnessRightWidth,
    setHarnessRightWidth,
    ...notices,
    renamingHarness,
    setRenamingHarness,
    harnessNotice,
    setHarnessNotice,
    canvasFar,
    inspectorEdgeId,
    setInspectorEdgeId,
    pendingHarnessClose,
    setPendingHarnessClose,
    closeError,
    setCloseError,
    closingHarnessId,
    setClosingHarnessId,
    closeInProgress,
    saveQueue,
    ...engine,
    quickAdd,
    setQuickAdd,
    addNodeConnected,
    focusHarnessNode,
  };
}

export type StudioCore = ReturnType<typeof useStudioCore>;
