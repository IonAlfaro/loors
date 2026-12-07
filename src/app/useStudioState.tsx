import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { MarkerType, useNodesInitialized, useReactFlow, type Viewport } from "@xyflow/react";
import { checkHeadlessHealth, invoke, listen } from "../lib/bridge";
import { useTheme } from "../lib/theme";
import { getHarnessReadiness } from "../lib/harnessReadiness";
import { RefreshCw, Square, X } from "lucide-react";
import type { SettingsTab } from "../components/SettingsModal";
import { type UpdateCheckResult } from "../components/UpdateModal";
import { BOOT_REJECTED_DRAFTS, useGraphStore } from "../store/useGraphStore";
import { useI18n } from "../i18n";
import {
  isResourceKind,
  NODE_BLUEPRINTS,
  parseCloudModelPath,
  parseGgufMetadata,
  parseWorkflowJson,
  remoteCloudModelsInNodes,
  validateGraphBeforeRun,
  workflowRevision,
  type EngineEvent,
  type LoorsNodeKind,
  type ModelLoadProgressEvent,
  type RuntimeStatusSnapshot,
} from "../types/graph";

export function useStudioState() {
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
    const fitZoom = Math.min((width - pad * 2) / bounds.width, (height - pad * 2) / bounds.height);
    const zoom = Math.min(1, Math.max(0.85, fitZoom));
    const x = bounds.width * zoom <= width - pad * 2
      ? (width - bounds.width * zoom) / 2 - bounds.x * zoom
      : pad - bounds.x * zoom;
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
  const pendingGate = useGraphStore((s) => s.pendingGate);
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
  const [wideInspector, setWideInspector] = useState(false);
  const inspectorExpanded = wideInspector && rightPanelOpen && rightPanelTab === "inspector";
  const paletteHidden = sidebarCollapsed || inspectorExpanded;
  const [harnessLeftWidth, setHarnessLeftWidth] = useState<number>(() => {
    const saved = Number(localStorage.getItem("loors_harness_left_w"));
    return Number.isFinite(saved) && saved >= 190 && saved <= 440 ? saved : 256;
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
    setBanner(locale === "es"
      ? `El arnés «${first.name}» está mal formado y no se ha cargado: ${first.reason}`
      : `The harness "${first.name}" is malformed and was not loaded: ${first.reason}`);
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
  const [canvasZoom, setCanvasZoom] = useState(1);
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
    return (
      installed.find((rt) => rt.backend === "cuda") ??
      installed.find((rt) => rt.backend === "vulkan") ??
      installed.find((rt) => rt.backend === "metal") ??
      installed[0]
    );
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

  useEffect(() => {
    const onOpenModels = (ev: Event) => {
      const detail = (ev as CustomEvent<{ tab?: "local" | "discover" | "cloud" }>).detail;
      setSettingsTab(detail?.tab === "cloud" ? "cloud" : "models");
      setSettingsOpen(true);
    };
    const onOpenRuntime = () => {
      setSettingsTab("runtime");
      setSettingsOpen(true);
    };
    const onRunWorkflow = (ev: Event) => {
      const detail = (ev as CustomEvent<{ startNodeId?: string }>).detail;
      void handleRun(detail?.startNodeId);
    };
    window.addEventListener("loors:open-models-modal", onOpenModels);
    window.addEventListener("loors:open-runtime-modal", onOpenRuntime);
    window.addEventListener("loors:run-workflow", onRunWorkflow);
    return () => {
      window.removeEventListener("loors:open-models-modal", onOpenModels);
      window.removeEventListener("loors:open-runtime-modal", onOpenRuntime);
      window.removeEventListener("loors:run-workflow", onRunWorkflow);
    };
  });

  // Silent background check for app updates on startup
  useEffect(() => {
    invoke<UpdateCheckResult>("check_app_update", { repo: null })
      .then((res) => {
        if (res.updateAvailable) {
          setUpdateInfo(res);
        }
      })
      .catch(() => {});
  }, []);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    invoke<import("../types/graph").ModelDownloadEvent[]>("list_active_model_downloads")
      .then((list) => {
        if (cancelled || !Array.isArray(list)) return;
        for (const ev of list) {
          upsertModelDownload(ev);
        }
      })
      .catch(() => {});

    listen<import("../types/graph").ModelDownloadEvent>("loors://model-download", (ev) => {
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
      .catch(() => {});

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

  const showEdgeLabels = canvasZoom >= 0.7;
  const displayEdges = useMemo(() => {
    const kindById = new Map(nodes.map((node) => [node.id, node.data.kind]));
    return edges.map((edge) => {
      const sourceKind = kindById.get(edge.source);
      const resource = Boolean(edge.sourceHandle?.endsWith("_ref")
        || (sourceKind && isResourceKind(sourceKind) && edge.sourceHandle !== "exec"));
      const connected = edge.source === selectedNodeId || edge.target === selectedNodeId;
      const highlighted = connected && edge.id === inspectorEdgeId && rightPanelTab === "inspector" && !rightPanelCollapsed;
      const stroke = highlighted ? "var(--accent-fg)" : edge.style?.stroke ?? (resource ? "var(--muted)" : "var(--text)");
      const retryLabel = edge.sourceHandle === "retry" && (!edge.label || edge.label === "loop retry");
      return {
        ...edge,
        markerEnd: edge.markerEnd ?? (resource ? undefined : {
          type: MarkerType.ArrowClosed, color: stroke, width: 15, height: 15,
        }),
        label: retryLabel
          ? (connected || showEdgeLabels ? (locale === "es" ? "Reintentar" : "Retry") : undefined)
          : edge.label,
        className: connected
          ? [edge.className, "is-connected-to-selection"].filter(Boolean).join(" ")
          : edge.className,
        style: {
          ...edge.style,
          stroke,
          strokeDasharray: edge.style?.strokeDasharray ?? (resource ? "5 4" : undefined),
          opacity: connected ? 1 : dimResourceEdges && resource ? 0.35 : edge.style?.opacity ?? 1,
          strokeWidth: highlighted ? 4 : connected ? 3 : edge.style?.strokeWidth ?? (resource ? 1.4 : 2.4),
        },
      };
    });
  }, [edges, nodes, dimResourceEdges, selectedNodeId, showEdgeLabels, locale, inspectorEdgeId, rightPanelTab, rightPanelCollapsed]);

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

  const readiness = useMemo(() => getHarnessReadiness(nodes, edges, locale), [nodes, edges, locale]);

  const openSetupChecklist = () => {
    setRightPanelOpen(true);
    setRightPanelTab("inspector");
    setSelectedNodeId(null);
  };

  const harnessNameFrom = (text: string) =>
    text
      .normalize("NFD")
      .replace(/\p{Diacritic}/gu, "")
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, " ")
      .trim()
      .split(" ")
      .slice(0, 5)
      .join("-") || (locale === "es" ? "nuevo-arnes" : "new-harness");

  const launcherHandlers = {
    onBasic: () => {
      setLauncherOpen(false);
      createHarnessTab();
      openSetupChecklist();
    },
    onTemplate: (templateId: string, useDemo: boolean) => {
      setLauncherOpen(false);
      loadTemplate(templateId, useDemo);
      openSetupChecklist();
    },
    onDescribe: (description: string) => {
      setLauncherOpen(false);
      createHarnessTab();
      setWorkflowName(harnessNameFrom(description));
      setSelectedNodeId(null);
      setRightPanelOpen(true);
      setRightPanelTab("architect");
      setArchitectSeedPrompt(description, true);
    },
  };

  const handleRun = async (startNodeId?: string) => {
    setBanner(null);

    if (agentRunning) {
      const stopFirst = window.confirm(
        locale === "es"
          ? "El Modo Agente está respondiendo ahora mismo usando la GPU local.\n¿Detener al Agente para liberar la GPU y ejecutar este Arnés?"
          : "Agent Mode is responding right now on the local GPU.\nStop the agent to free the GPU and run this harness?"
      );
      if (!stopFirst) return;
      try {
        await invoke("stop_agent_turn");
      } catch {
        // ignore
      }
    }

    let graph = exportWorkflow();

    // A harness imported from outside may name cloud models: running it sends
    // prompts and workspace content to those providers on the user's own keys.
    // Ask once per imported harness, listing the models it uses now.
    const reviewTabId = useGraphStore.getState().activeHarnessTabId;
    if (useGraphStore.getState().cloudReviewByTab[reviewTabId]) {
      const models = remoteCloudModelsInNodes(graph.nodes);
      if (models.length > 0) {
        const list = models
          .map((m) => {
            const parsed = parseCloudModelPath(m);
            return `  • ${parsed ? `${parsed.providerId} · ${parsed.modelId}` : m}`;
          })
          .join("\n");
        const proceed = window.confirm(
          locale === "es"
            ? `Este arnés viene de fuera de Loors y usa modelos cloud:\n${list}\n\nAl ejecutarlo, sus prompts y el contenido del workspace que procese se enviarán a estos proveedores, y se gastará crédito de tus API keys.\n\n¿Ejecutarlo?`
            : `This harness came from outside Loors and uses cloud models:\n${list}\n\nRunning it sends its prompts and the workspace content it processes to these providers, and spends credit on your API keys.\n\nRun it?`
        );
        if (!proceed) return;
      }
      useGraphStore.getState().acknowledgeCloudReview(reviewTabId);
    }

    // Prevent accidentally running on "." (loors/src-tauri) — prompt user to pick a real project folder first
    const ti = graph.nodes.find((n) => n.data.kind === "task_input");
    const ws = String(ti?.data.config.workspace ?? "").trim();
    if (ti && (ws === "" || ws === ".")) {
      try {
        const picked = await invoke<string | null>("pick_folder", { initialDir: null });
        if (!picked) {
          setBanner(locale === "es" ? "Elige una carpeta de proyecto antes de ejecutar." : "Choose a project folder before running.");
          return;
        }
        updateNodeConfig(ti.id, { workspace: picked });
        graph = {
          ...graph,
          nodes: graph.nodes.map((n) =>
            n.id === ti.id
              ? { ...n, data: { ...n.data, config: { ...n.data.config, workspace: picked } } }
              : n
          ),
        };
      } catch {
        // fallback if picker unavailable
      }
    }

    const issues = validateGraphBeforeRun(graph.nodes, graph.edges, locale);
    if (issues.length > 0) {
      setBanner(`${issues[0].title}: ${issues[0].message}`);
      if (issues[0].nodeId) setSelectedNodeId(issues[0].nodeId);
      else setSelectedNodeId(null);
      setRightPanelOpen(true);
      setRightPanelTab("inspector");
      return;
    }

    try {
      const trigNode = graph.nodes.find((n) => n.data.kind === "trigger");
      if (trigNode) {
        const tType = String(trigNode.data.config.triggerType ?? "webhook");
        const port = Number(trigNode.data.config.webhookPort ?? 14290);
        const mins = Math.max(1, Number(trigNode.data.config.intervalMinutes ?? 30));
        if (tType === "telegram") {
          const botToken = String(trigNode.data.config.botToken ?? "").trim();
          const allowedChatId = String(trigNode.data.config.allowedChatId ?? "").trim();
          await invoke("start_telegram_trigger", {
            botToken,
            allowedChatId,
            graph,
            backend: selectedBackend,
          });
          setTriggerArmed(true);
          setConsoleOpen(true);
          setBanner(locale === "es"
            ? "Bot de Telegram escuchando mensajes. Envía un mensaje a tu bot para disparar el arnés."
            : "Telegram bot is listening. Send your bot a message to trigger the harness.");
          return;
        }
        if (tType === "cron") {
          const cronExpr = String(trigNode.data.config.cronExpr ?? "0 * * * *").trim();
          await invoke("start_cron_trigger", {
            cronExpr,
            graph,
            backend: selectedBackend,
          });
          setTriggerArmed(true);
          setConsoleOpen(true);
          setBanner(locale === "es"
            ? `Trigger Cron activo (${cronExpr} UTC). El arnés se disparará automáticamente en cada programación.`
            : `Cron trigger active (${cronExpr} UTC). The harness will fire automatically on schedule.`);
          return;
        }
        if (tType === "email") {
          await invoke("start_email_trigger", {
            graph,
            backend: selectedBackend,
          });
          setTriggerArmed(true);
          setConsoleOpen(true);
          setBanner(locale === "es"
            ? "Trigger de Email activo y escuchando nuevos correos."
            : "Email trigger active and listening for incoming emails.");
          return;
        }
        if (tType === "interval") {
          await invoke("start_interval_trigger", {
            minutes: mins,
            graph,
            backend: selectedBackend,
          });
          setTriggerArmed(true);
        } else {
          const authToken = String(trigNode.data.config.webhookToken ?? "").trim();
          await invoke("start_webhook_trigger", {
            port,
            graph,
            backend: selectedBackend,
            authToken,
          });
          setTriggerArmed(true);
        }
      }

      prepareRun();
      await invoke<string>("start_workflow", {
        graph,
        backend: selectedBackend,
        startNodeId: startNodeId ?? null,
        tabId: activeHarnessTabId,
      });
    } catch (err) {
      setBanner(
        typeof err === "string"
          ? err
          : locale === "es"
            ? "Ejecuta Loors con Tauri (`npm run tauri dev`) para lanzar el motor Rust."
            : "Run Loors with Tauri (`npm run tauri dev`) to start the Rust engine."
      );
      applyEngineEvent({
        type: "run_finished",
        tabId: activeHarnessTabId,
        run_id: "local",
        outcome: "failed",
        total_iterations: 0,
        summary: "Backend Tauri no disponible en modo navegador.",
      });
    }
  };

  const handleStop = async (targetTabId?: string) => {
    const tid = targetTabId ?? activeHarnessTabId;
    try {
      await invoke("stop_workflow", { tabId: tid });
      await invoke("stop_trigger_service");
      setTriggerArmed(false);
      return true;
    } catch {
      return false;
    }
  };

  const handleStopAgentFromTopbar = async () => {
    try {
      await invoke("stop_agent_turn");
    } catch {
      // ignore
    }
  };

  const handleUnloadModel = async () => {
    try {
      await invoke("unload_model");
      setBanner(locale === "es" ? "Modelo descargado de la VRAM." : "Model unloaded from VRAM.");
    } catch {
      // ignore
    }
  };

  const handleCanvasDrop = async (e: React.DragEvent) => {
    e.preventDefault();
    const droppedKind = e.dataTransfer.getData("application/loors-node-kind") as LoorsNodeKind;
    if (droppedKind && NODE_BLUEPRINTS[droppedKind]) {
      const flowPos = screenToFlowPosition({ x: e.clientX, y: e.clientY });
      addNode(droppedKind, flowPos);
      return;
    }

    const file = e.dataTransfer.files?.[0];
    if (!file) return;
    if (!file.name.endsWith(".json")) {
      setBanner(locale === "es" ? "Arrastra un archivo .loors.json válido." : "Drop a valid .loors.json file.");
      return;
    }
    try {
      const parsed = parseWorkflowJson(await file.text());
      importWorkflow(parsed, null, { external: true });
      setBanner(locale === "es" ? `Arnés importado: ${parsed.name}` : `Harness imported: ${parsed.name}`);
    } catch (err) {
      setBanner(err instanceof Error ? err.message : locale === "es" ? "JSON de arnés inválido." : "Invalid harness JSON.");
    }
  };

  const handlePaneDoubleClick = (e: React.MouseEvent) => {
    const target = e.target as HTMLElement;
    if (!target.classList.contains("react-flow__pane")) return;
    const flowPos = screenToFlowPosition({ x: e.clientX, y: e.clientY });
    setQuickAdd({
      screenX: e.clientX,
      screenY: e.clientY,
      flowPos,
      query: "",
    });
  };

  const isRunning = runStatus === "running";

  const [justSaved, setJustSaved] = useState(false);

  const getHarnessSnapshot = (tabId: string) => {
    const state = useGraphStore.getState();
    return tabId === state.activeHarnessTabId
      ? state
      : state.harnessTabs.find((tab) => tab.id === tabId);
  };

  const saveHarness = (tabId: string, fromArchitect = false) => {
    const revision = (snapshot: NonNullable<ReturnType<typeof getHarnessSnapshot>>) =>
      workflowRevision({ schemaVersion: 1, name: snapshot.workflowName, nodes: snapshot.nodes, edges: snapshot.edges });
    const applied = fromArchitect ? getHarnessSnapshot(tabId) : null;
    const save = saveQueue.current.then(async () => {
      const snapshot = getHarnessSnapshot(tabId);
      if (!snapshot) return false;
      if (applied && (revision(snapshot) !== revision(applied)
        || snapshot.savedLibraryName !== applied.savedLibraryName)) return false;
      const linkedName = snapshot.savedLibraryName;
      const workflowName = snapshot.workflowName.trim() || linkedName || "harness";
      const name = linkedName || workflowName;
      const path = await invoke<string>("save_workflow_to_library", {
        name,
        createOnly: !linkedName,
        content: JSON.stringify({
          schemaVersion: 1,
          name: workflowName,
          exportedAt: new Date().toISOString(),
          nodes: snapshot.nodes,
          edges: snapshot.edges,
        }, null, 2),
      });
      const current = getHarnessSnapshot(tabId);
      if (!current) return false;
      const unchanged = current.savedLibraryName === linkedName && (fromArchitect
        ? revision(current) === revision(snapshot)
        : current.nodes === snapshot.nodes && current.edges === snapshot.edges
          && current.workflowName === snapshot.workflowName);
      if (!unchanged) return false;
      const state = useGraphStore.getState();
      if (state.activeHarnessTabId === tabId) {
        state.markSaved(name);
      } else {
        useGraphStore.setState({
          harnessTabs: state.harnessTabs.map((tab) =>
            tab.id === tabId ? { ...tab, savedLibraryName: name, dirty: false } : tab
          ),
        });
      }
      return { name, path };
    });
    saveQueue.current = save.then(() => {}, () => {});
    return save;
  };

  const saveFailure = (error: unknown) =>
    typeof error === "string" ? error : error instanceof Error ? error.message
      : locale === "es" ? "No se pudo guardar el arnés." : "Could not save the harness.";

  const handleSaveWorkflow = async (silent = false) => {
    const tabId = activeHarnessTabId;
    try {
      const saved = await saveHarness(tabId);
      if (saved && !silent) {
        setJustSaved(true);
        window.setTimeout(() => setJustSaved(false), 1600);
      }
    } catch (error) {
      setBanner(saveFailure(error));
    }
  };

  const dismissHarnessClose = () => {
    setPendingHarnessClose(null);
    setCloseError(null);
  };

  const finishHarnessClose = async (tabId: string, save: boolean, discard = false) => {
    if (closeInProgress.current) return;
    closeInProgress.current = true;
    setClosingHarnessId(tabId);
    setCloseError(null);
    try {
      if (save && !(await saveHarness(tabId))) {
        throw new Error(locale === "es"
          ? "El arnés cambió mientras se guardaba. Vuelve a guardar antes de cerrar."
          : "The harness changed during saving. Save again before closing.");
      }
      if (getHarnessSnapshot(tabId)?.runStatus === "running" && !(await handleStop(tabId))) {
        throw new Error(locale === "es" ? "No se pudo detener la ejecución." : "Could not stop the run.");
      }
      if (!discard && getHarnessSnapshot(tabId)?.dirty) {
        throw new Error(locale === "es" ? "Hay cambios sin guardar." : "There are unsaved changes.");
      }
      closeHarnessTab(tabId);
      harnessViewports.current.delete(tabId);
      dismissHarnessClose();
    } catch (error) {
      setPendingHarnessClose(tabId);
      setCloseError(saveFailure(error));
    } finally {
      closeInProgress.current = false;
      setClosingHarnessId(null);
    }
  };

  const requestHarnessClose = (tabId: string) => {
    const tab = getHarnessSnapshot(tabId);
    if (!tab || closeInProgress.current) return;
    if (!tab.dirty || (autoSaveHarnesses && tab.savedLibraryName)) {
      void finishHarnessClose(tabId, tab.dirty);
    } else {
      setPendingHarnessClose(tabId);
    }
  };

  // Auto-save active library harness after 1.5s of inactivity when enabled in Settings
  useEffect(() => {
    if (!autoSaveHarnesses || !dirty || !savedLibraryName) return;
    const id = window.setTimeout(() => {
      void handleSaveWorkflow(true);
    }, 1500);
    return () => window.clearTimeout(id);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- the save handler changes every render; the timer must restart only when the edited document does
  }, [activeHarnessTabId, autoSaveHarnesses, dirty, savedLibraryName, nodes, edges, workflowName]);

  // Harness keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (appMode !== "harness" || !(e.ctrlKey || e.metaKey) || e.altKey) return;
      if (e.defaultPrevented || e.isComposing || document.querySelector("dialog.loors-dialog[open]")) return;
      const key = e.key.toLowerCase();
      if (key === "s") {
        e.preventDefault();
        void handleSaveWorkflow(false);
        return;
      }
      if (key !== "z" && key !== "y") return;
      if (e.target instanceof HTMLElement
        && (e.target.isContentEditable || e.target.closest("input, textarea, select, [role='textbox']"))) return;

      e.preventDefault();
      const store = useGraphStore.getState();
      if (key === "y" || e.shiftKey) store.redoGraphEdit();
      else store.undoGraphEdit();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  // eslint-disable-next-line react-hooks/exhaustive-deps -- the handler is read at key-press time; re-binding the listener on every render is not needed
  }, [activeHarnessTabId, appMode, locale]);

  const runningHarnessCount = harnessTabs.filter(
    (tab) => (tab.id === activeHarnessTabId ? runStatus : tab.runStatus) === "running"
  ).length;
  const anyHarnessRunning = runningHarnessCount > 0;

  const statusCluster = (
    <div className="header-status">
            {appMode === "agent" && anyHarnessRunning && (
              <div className="bg-run-pill is-harness">
                <span className="live-pulse" />
                <span>
                  {locale === "es"
                    ? runningHarnessCount > 1
                      ? `${runningHarnessCount} arneses ejecutándose`
                      : "Arnés ejecutándose"
                    : runningHarnessCount > 1
                      ? `${runningHarnessCount} harnesses running`
                      : "Harness running"}
                </span>
                <button
                  type="button"
                  className="bg-pill-link"
                  onClick={() => setAppMode("harness")}
                >
                  {locale === "es" ? "Ver" : "View"}
                </button>
                <button
                  type="button"
                  className="vram-unload"
                  title={locale === "es" ? "Detener todos los arneses" : "Stop all harnesses"}
                  onClick={() => void invoke("stop_workflow", { tabId: null }).catch(() => {})}
                >
                  <Square size={12} />
                </button>
              </div>
            )}
  
            {appMode === "harness" && agentRunning && (
              <div className="bg-run-pill is-agent">
                <span className="live-pulse" />
                <span className="truncate-text" style={{ maxWidth: 160 }}>
                  {locale === "es" ? "Agente" : "Agent"}: {agentActiveTitle || (locale === "es" ? "respondiendo" : "responding")}
                </span>
                <button
                  type="button"
                  className="bg-pill-link"
                  onClick={() => setAppMode("agent")}
                >
                  {locale === "es" ? "Ver" : "View"}
                </button>
                <button
                  type="button"
                  className="vram-unload"
                  title={locale === "es" ? "Detener agente" : "Stop agent"}
                  aria-label={locale === "es" ? "Detener agente" : "Stop agent"}
                  onClick={() => void handleStopAgentFromTopbar()}
                >
                  <Square size={12} />
                </button>
              </div>
            )}
            {modelLoadProgress &&
            (modelLoadProgress.stage === "unloading" ||
              modelLoadProgress.stage === "starting" ||
              modelLoadProgress.stage === "loading") ? (
              <div
                className="model-vram-pill is-loading-model"
                title={modelLoadProgress.message}
              >
                <RefreshCw size={12} className="spin u-info u-shrink-0" />
                <div className="topbar-load-col">
                  <div className="topbar-load-row">
                    <span className="model-vram-name truncate-text" style={{ maxWidth: 160 }}>
                      {modelLoadProgress.stage === "unloading"
                        ? locale === "es"
                          ? `Liberando ${parseGgufMetadata(modelLoadProgress.model_name).baseName}…`
                          : `Unloading ${parseGgufMetadata(modelLoadProgress.model_name).baseName}…`
                        : modelLoadProgress.message.startsWith("Restoring previous model")
                          ? locale === "es"
                            ? `No se pudo cargar el nuevo modelo; restaurando ${parseGgufMetadata(modelLoadProgress.model_name).baseName}`
                            : `The new model failed to load; restoring ${parseGgufMetadata(modelLoadProgress.model_name).baseName}`
                        : locale === "es"
                          ? `Cargando ${parseGgufMetadata(modelLoadProgress.model_name).baseName}`
                          : `Loading ${parseGgufMetadata(modelLoadProgress.model_name).baseName}`}
                    </span>
                    {modelLoadProgress.percent != null && (
                      <span className="topbar-load-pct tabular-nums">
                        {modelLoadProgress.percent}%
                      </span>
                    )}
                  </div>
                  <div className="topbar-load-track">
                    <div
                      className="topbar-load-fill"
                      style={{ width: `${Math.max(4, modelLoadProgress.percent ?? 10)}%` }}
                    />
                  </div>
                </div>
              </div>
            ) : loadedModelName ? (
              (() => {
                const meta = parseGgufMetadata(loadedModelName);
                const loadedLabel = locale === "es" ? "Cargado" : "Loaded";
                return (
                  <div
                    className="model-vram-pill"
                    title={`${loadedLabel}: ${loadedModelName} (${loadedContextSize ?? ""} ctx · ${activeRuntimeLabel})`}
                  >
                    <span className="model-vram-indicator" aria-hidden="true" />
                    <span className="model-vram-name">{loadedLabel}: {meta.baseName}</span>
                    <span className="runtime-mini-tag">{activeRuntimeLabel}</span>
                    <button
                      type="button"
                      className="vram-unload"
                      title={locale === "es" ? "Liberar modelo de la VRAM" : "Unload model from VRAM"}
                      onClick={handleUnloadModel}
                    >
                      <X size={12} />
                    </button>
                  </div>
                );
              })()
            ) : null}
    </div>
  );
  return { locale, t, resolvedTheme, screenToFlowPosition, fitView, setViewport, zoomIn, zoomOut, getNodes, getNodesBounds, launcherOpen, setLauncherOpen, studioWelcome, setStudioWelcome, settingsOpen, setSettingsOpen, inboxOpen, setInboxOpen, settingsTab, setSettingsTab, updateInfo, setUpdateInfo, ioOpen, setIoOpen, webAuthRequired, setWebAuthRequired, wideInspector, setWideInspector, harnessLeftWidth, setHarnessLeftWidth, harnessRightWidth, setHarnessRightWidth, banner, setBannerText, bannerSeq, setBannerSeq, bannerHovered, setBannerHovered, renamingHarness, setRenamingHarness, harnessNotice, setHarnessNotice, canvasZoom, setCanvasZoom, inspectorEdgeId, setInspectorEdgeId, pendingHarnessClose, setPendingHarnessClose, closeError, setCloseError, closingHarnessId, setClosingHarnessId, runtimeSnap, setRuntimeSnap, triggerArmed, setTriggerArmed, quickAdd, setQuickAdd, justSaved, setJustSaved, nodesInitialized, canvasRef, harnessViewports, fitReadable, appMode, draftPersistenceError, setAppMode, rightPanelTab, setRightPanelTab, dimResourceEdges, setDimResourceEdges, selectedNodeId, agentRunning, agentActiveTitle, workflowName, setWorkflowName, nodes, edges, onNodesChange, onEdgesChange, onConnect, addNode, autoLayout, harnessTabs, activeHarnessTabId, createHarnessTab, loadTemplate, setArchitectSeedPrompt, switchHarnessTab, closeHarnessTab, savedLibraryName, dirty, autoSaveHarnesses, pendingGate, setSelectedNodeId, exportWorkflow, importWorkflow, selectedBackend, runStatus, loadedModelName, loadedContextSize, modelLoadProgress, setModelLoadProgress, upsertModelDownload, prepareRun, applyEngineEvent, updateNodeConfig, consoleOpen, setConsoleOpen, leftPanelOpen, setLeftPanelOpen, rightPanelOpen, setRightPanelOpen, sidebarCollapsed, rightPanelCollapsed, inspectorExpanded, paletteHidden, setBanner, closeInProgress, saveQueue, addNodeConnected, activeRuntimeInfo, activeRuntimeLabel, focusHarnessNode, showEdgeLabels, displayEdges, readiness, openSetupChecklist, harnessNameFrom, launcherHandlers, handleRun, handleStop, handleStopAgentFromTopbar, handleUnloadModel, handleCanvasDrop, handlePaneDoubleClick, isRunning, getHarnessSnapshot, saveHarness, saveFailure, handleSaveWorkflow, dismissHarnessClose, finishHarnessClose, requestHarnessClose, runningHarnessCount, anyHarnessRunning, statusCluster };
}

export type StudioState = ReturnType<typeof useStudioState>;
export type StudioCtx = StudioState;
