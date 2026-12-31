import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { MarkerType, useNodesInitialized, useReactFlow, useStore, type Viewport } from "@xyflow/react";
import { checkHeadlessHealth, invoke, listen, ignoreFailure} from "../../lib/bridge";
import { useTheme } from "../../lib/theme";
import type { SettingsTab } from "../../components/SettingsModal";
import { type UpdateCheckResult } from "../../components/UpdateModal";
import { snapshotActiveTab } from "../../store/harnessRunState";
import { resyncRuns } from "../../store/runResync";
import { useTriggerProblems } from "./useTriggerProblems";
import { BOOT_REJECTED_DRAFTS, useGraphStore } from "../../store/useGraphStore";
import { useI18n } from "../../i18n";
import { isResourceKind, type EngineEvent, type ModelLoadProgressEvent, type RuntimeStatusSnapshot } from "../../types/graph";
import { tr } from "../../translations/translate.ts";

/** Workflows keep the colour their connections were created with: draw it with the current palette. */
const EDGE_STROKES: Record<string, string> = {
  "#a855f7": "var(--node-model)",
  "#22c55e": "var(--node-yes)",
  "#4ade80": "var(--node-yes)",
  "#ef4444": "var(--node-no)",
  "#2dd4bf": "var(--node-skill)",
  "#fb923c": "var(--node-mcp)",
  "#0ea5e9": "var(--node-technical)",
  "#06b6d4": "var(--node-read)",
};
const edgeStroke = (stroke: string | undefined) => (stroke ? EDGE_STROKES[stroke.toLowerCase()] ?? stroke : undefined);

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
  const [webAuthRequired, setWebAuthRequired] = useState(false);

  useEffect(() => {
    void checkHeadlessHealth().then((res) => {
      if (res.isHeadlessServer && res.authRequired && !res.authenticated) {
        setWebAuthRequired(true);
      }
    });
    const onAuthRequired = () => setWebAuthRequired(true);
    window.addEventListener("loors:auth-required", onAuthRequired);
    return () => window.removeEventListener("loors:auth-required", onAuthRequired);
  }, []);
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

  const [banner, setBannerText] = useState<string | null>(null);
  // Notices are transient: each call restarts the timer, even for a repeated
  // message, and hovering the toast keeps it on screen.
  const [bannerSeq, setBannerSeq] = useState(0);
  const [bannerHovered, setBannerHovered] = useState(false);
  const setBanner = useCallback((text: string | null) => {
    setBannerText(text);
    setBannerSeq((n) => n + 1);
  }, []);
  // A restored draft that is malformed was dropped at boot: say so once instead of starting silently.
  useEffect(() => {
    if (BOOT_REJECTED_DRAFTS.length === 0) return;
    const first = BOOT_REJECTED_DRAFTS[0];
    setBanner(tr(locale, "The workflow \"{name}\" is malformed and was not loaded: {reason}", { name: first.name, reason: first.reason }));
    BOOT_REJECTED_DRAFTS.length = 0;
  }, [locale, setBanner]);
  useEffect(() => {
    if (!banner || bannerHovered) return;
    const ms = Math.min(9000, 3500 + banner.length * 40);
    const timer = window.setTimeout(() => setBannerText(null), ms);
    return () => window.clearTimeout(timer);
  }, [banner, bannerSeq, bannerHovered]);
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
  const [runtimeSnap, setRuntimeSnap] = useState<RuntimeStatusSnapshot | null>(null);
  const [triggerArmed, setTriggerArmed] = useState(false);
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

  useTriggerProblems(triggerArmed, (workflowName, reason) => setBanner(tr(locale, "The trigger of \"{workflowName}\" is not receiving anything: {reason}", { workflowName, reason })));

  useEffect(() => {
    invoke<RuntimeStatusSnapshot>("get_runtime_status")
      .then(setRuntimeSnap)
      .catch(() => {});
    invoke<{
      webhook_running: boolean;
      interval_running: boolean;
      telegram_running?: boolean;
      services?: Array<{ running: boolean }>;
    }>("get_trigger_status")
      .then((st) =>
        setTriggerArmed(
          Boolean(st.services?.some((service) => service.running) ||
            st.webhook_running || st.interval_running || st.telegram_running)
        )
      )
      .catch(() => {});
  }, [settingsOpen, selectedBackend]);

  const activeRuntimeInfo = useMemo(() => {
    const installed = runtimeSnap?.installed ?? [];
    if (installed.length === 0) return null;
    if (selectedBackend !== "auto") {
      return (
        installed.find((rt) => rt.backend === selectedBackend) ?? installed[0]
      );
    }
    // The backend says which one Auto picks (the recommended one for this hardware when installed).
    return installed.find((rt) => rt.backend === runtimeSnap?.auto_backend) ?? installed[0];
  }, [runtimeSnap, selectedBackend]);

  const activeRuntimeLabel = activeRuntimeInfo
    ? `llama.cpp ${activeRuntimeInfo.backend}`
    : `llama.cpp ${selectedBackend}`;

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (document.querySelector("dialog.loors-dialog[open]")) return;
      if ((e.ctrlKey || e.metaKey) && e.key === "1") {
        e.preventDefault();
        setAppMode("agent");
      } else if ((e.ctrlKey || e.metaKey) && e.key === "2") {
        e.preventDefault();
        setAppMode("harness");
      } else if ((e.ctrlKey || e.metaKey) && e.shiftKey && (e.key === "b" || e.key === "B")) {
        e.preventDefault();
        setRightPanelOpen(!rightPanelOpen);
      } else if ((e.ctrlKey || e.metaKey) && (e.key === "b" || e.key === "B")) {
        e.preventDefault();
        setLeftPanelOpen(!leftPanelOpen);
      } else if ((e.ctrlKey || e.metaKey) && (e.key === "j" || e.key === "J")) {
        if (appMode === "harness") {
          e.preventDefault();
          setConsoleOpen(!consoleOpen);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [appMode, consoleOpen, leftPanelOpen, rightPanelOpen, setAppMode, setConsoleOpen, setLeftPanelOpen, setRightPanelOpen]);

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

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    invoke<import("../../types/graph").ModelDownloadEvent[]>("list_active_model_downloads")
      .then((list) => {
        if (cancelled || !Array.isArray(list)) return;
        for (const ev of list) {
          upsertModelDownload(ev);
        }
        return useGraphStore.getState().restoreModelDownloads();
      })
      .catch(() => {});

    listen<import("../../types/graph").ModelDownloadEvent>("loors://model-download", (ev) => {
      if (cancelled) return;
      upsertModelDownload(ev.payload);
      if (ev.payload.stage === "done") {
        window.dispatchEvent(new CustomEvent("loors:models-changed"));
      }
    })
      .then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, [upsertModelDownload]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    listen<EngineEvent>("loors://engine-event", (event) => {
      if (!cancelled) applyEngineEvent(event.payload);
    })
      .then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(() => {
        // Running outside Tauri (plain Vite browser preview)
      });

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, [applyEngineEvent]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    let again: number | undefined;
    const resync = () => {
      const tabs = () => {
        const state = useGraphStore.getState();
        return state.harnessTabs.map((tab) => tab.id === state.activeHarnessTabId ? snapshotActiveTab(state) : tab);
      };
      void resyncRuns(tabs, invoke, applyEngineEvent).catch(ignoreFailure("checking the runs after a reconnection"));
    };
    listen("loors://events-missed", () => {
      if (cancelled) return;
      resync();
      // The history is written a moment after the event: a run that has just ended may still say "running".
      window.clearTimeout(again);
      again = window.setTimeout(resync, 5000);
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      window.clearTimeout(again);
      unlisten?.();
    };
  }, [applyEngineEvent]);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    let clearTimer: ReturnType<typeof setTimeout> | undefined;
    listen<ModelLoadProgressEvent>("loors://model-load-progress", (event) => {
      if (cancelled) return;
      if (clearTimer) clearTimeout(clearTimer);
      const p = event.payload;
      if (p.stage === "ready" || p.stage === "unloaded") {
        setModelLoadProgress(p);
        clearTimer = setTimeout(() => {
          if (!cancelled) setModelLoadProgress(null);
        }, 1400);
      } else if (p.stage === "crashed") {
        applyEngineEvent({ type: "model_state", loaded: false, model_name: null, context_size: null });
        setModelLoadProgress(null);
      } else if (p.stage === "error" || p.stage === "cancelled") {
        setModelLoadProgress(null);
      } else {
        setModelLoadProgress(p);
      }
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(ignoreFailure("event listener (studio)"));

    return () => {
      cancelled = true;
      if (clearTimer) clearTimeout(clearTimer);
      if (unlisten) unlisten();
    };
  }, [setModelLoadProgress, applyEngineEvent]);

  const focusHarnessNode = (id: string) => {
    setSelectedNodeId(id);
    setRightPanelOpen(true);
    setRightPanelTab("inspector");
    void fitView({ nodes: [{ id }], minZoom: 0.75, maxZoom: 1.15, padding: 0.4, duration: 200 });
  };

  const showEdgeLabels = !canvasFar;
  // Selecting a node keeps it and the nodes wired to it at full strength and
  // fades everything else, so its neighbourhood reads at a glance.
  const focusIds = useMemo(() => {
    if (!selectedNodeId || !nodes.some((node) => node.id === selectedNodeId)) return null;
    const ids = new Set([selectedNodeId]);
    for (const edge of edges) {
      if (edge.source === selectedNodeId) ids.add(edge.target);
      else if (edge.target === selectedNodeId) ids.add(edge.source);
    }
    return ids;
  }, [nodes, edges, selectedNodeId]);
  const displayNodes = useMemo(() => {
    if (!focusIds) return nodes;
    return nodes.map((node) => focusIds.has(node.id)
      ? node
      : { ...node, className: [node.className, "is-faded"].filter(Boolean).join(" ") });
  }, [nodes, focusIds]);
  const nodeResults = useGraphStore((s) => s.nodeResults);
  const displayEdges = useMemo(() => {
    const kindById = new Map(nodes.map((node) => [node.id, node.data.kind]));
    const nodeById = new Map(nodes.map((node) => [node.id, node]));
    let loopbacks = 0;
    return edges.map((edge) => {
      const sourceKind = kindById.get(edge.source);
      const resource = Boolean(edge.sourceHandle?.endsWith("_ref")
        || (sourceKind && isResourceKind(sourceKind) && edge.sourceHandle !== "exec"));
      const connected = edge.source === selectedNodeId || edge.target === selectedNodeId;
      const highlighted = connected && edge.id === inspectorEdgeId && rightPanelTab === "inspector" && !rightPanelCollapsed;
      const source = nodeById.get(edge.source);
      const target = nodeById.get(edge.target);
      const loopback = !resource && source && target && target.position.x <= source.position.x;
      // Below every node between both ends; each further loop gets its own lane.
      const laneY = loopback
        ? Math.max(...nodes
          .filter((node) => node.position.x >= target.position.x - 240 && node.position.x <= source.position.x + 240)
          .map((node) => node.position.y + (node.measured?.height ?? 160))) + 28 + 16 * loopbacks++
        : 0;
      const taken = !resource && nodeResults[edge.source]?.out_port === (edge.sourceHandle ?? "exec");
      const stroke = highlighted ? "var(--accent-fg)"
        : taken ? "var(--success)"
        : edgeStroke(edge.style?.stroke) ?? (resource ? "var(--muted)" : "var(--text)");
      const retryLabel = edge.sourceHandle === "retry" && (!edge.label || edge.label === "loop retry");
      return {
        ...edge,
        ...(loopback ? { type: "loopback", data: { ...edge.data, laneY } } : {}),
        markerEnd: (taken ? undefined : edge.markerEnd) ?? (resource ? undefined : {
          type: MarkerType.ArrowClosed, color: stroke, width: 15, height: 15,
        }),
        label: retryLabel
          ? (connected || showEdgeLabels ? (tr(locale, "Retry")) : undefined)
          : edge.label,
        className: connected
          ? [edge.className, "is-connected-to-selection"].filter(Boolean).join(" ")
          : edge.className,
        style: {
          ...edge.style,
          stroke,
          strokeDasharray: edge.style?.strokeDasharray ?? (resource ? "5 4" : loopback && !taken ? "7 5" : undefined),
          opacity: connected ? 1 : focusIds ? 0.15 : dimResourceEdges && resource ? 0.35 : loopback && !taken ? 0.6 : edge.style?.opacity ?? 1,
          strokeWidth: highlighted ? 4 : connected || taken ? 3 : loopback ? 1.6 : edge.style?.strokeWidth ?? (resource ? 1.4 : 2.4),
        },
      };
    });
  }, [edges, nodes, focusIds, dimResourceEdges, selectedNodeId, showEdgeLabels, locale, inspectorEdgeId, rightPanelTab, rightPanelCollapsed, nodeResults]);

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
    displayNodes,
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
    webAuthRequired,
    setWebAuthRequired,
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
    banner,
    setBannerText,
    bannerSeq,
    setBannerSeq,
    bannerHovered,
    setBannerHovered,
    setBanner,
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
    runtimeSnap,
    setRuntimeSnap,
    triggerArmed,
    setTriggerArmed,
    quickAdd,
    setQuickAdd,
    addNodeConnected,
    activeRuntimeInfo,
    activeRuntimeLabel,
    focusHarnessNode,
    showEdgeLabels,
    displayEdges,
  };
}

export type StudioCore = ReturnType<typeof useStudioCore>;
