import { useAgentModelGroups } from "../useAgentModelGroups";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Boxes, ListChecks, MessageSquare } from "lucide-react";
import { invoke } from "../../lib/bridge";
import { listen } from "../../lib/bridge";
import { useGraphStore } from "../../store/useGraphStore";
import { useI18n } from "../../i18n";
import { type QueuedMessageItem } from "../ChatActivity";
import {
  isCloudModelPath,
  isLocalApiModelPath,
  parseGgufMetadata,
  type AgentArtifactPreview,
  type AgentChatEvent,
  type AgentChatMessage,
  type AgentSession,
  type AgentSessionSummary,
  type AgentTodoItem,
  type PendingAgentQuestion,
  type BrowserFrameEvent,
  type CloudProviderConfig,
  type HardwareProfile,
  type LocalModelFile,
  type ModelTuningProfile,
  type RuntimeBackendKind,
  type RuntimeDownloadEvent,
  type RuntimeStatusSnapshot,
  type SkillSummary,
} from "../../types/graph";
import {
  loadAgentAuxMap,
  saveAgentAuxMap,
  makeSessionId,
  normWs,
  summarizeSession,
  displaySessionTitle,
  loadStoredProjects,
  saveStoredProjects,
} from "./agentHelpers";

export function useAgentWorkspaceState() {
  const { locale, t } = useI18n();
  const nodes = useGraphStore((s) => s.nodes);
  const selectedBackend = useGraphStore((s) => s.selectedBackend);
  const setSelectedBackend = useGraphStore((s) => s.setSelectedBackend);
  const openTuningModal = useGraphStore((s) => s.openTuningModal);
  const activeModelPath = useGraphStore((s) => s.activeModelPath);
  const setActiveModelPath = useGraphStore((s) => s.setActiveModelPath);
  const modelLoadProgress = useGraphStore((s) => s.modelLoadProgress);
  const setAgentStatus = useGraphStore((s) => s.setAgentStatus);

  const defaultHarnessWorkspace = String(
    nodes.find((n) => n.data.kind === "task_input")?.data.config.workspace ?? "."
  );
  const rawHarnessModel = String(
    nodes.find((n) => n.data.kind === "local_model")?.data.config.modelPath ?? ""
  ).trim();
  const defaultHarnessModel =
    rawHarnessModel === "models/qwen2.5-coder-7b-instruct-q4_k_m.gguf"
      ? ""
      : rawHarnessModel;

  const sidebarOpen = useGraphStore((s) => s.leftPanelOpen);
  const rightPanelOpen = useGraphStore((s) => s.appMode === "agent" && s.rightPanelOpen);
  const setRightPanelOpen = useGraphStore((s) => s.setRightPanelOpen);
  const [sidebarWidth, setSidebarWidth] = useState<number>(() => {
    const saved = Number(localStorage.getItem("loors_agent_left_w"));
    return Number.isFinite(saved) && saved >= 190 && saved <= 420 ? saved : 252;
  });
  const [rightPanelWidth, setRightPanelWidth] = useState<number>(() => {
    const saved = Number(localStorage.getItem("loors_agent_right_w"));
    return Number.isFinite(saved) && saved >= 260 && saved <= 680 ? saved : 290;
  });
  const [diffPanelWidth, setDiffPanelWidth] = useState<number>(() => {
    const saved = Number(localStorage.getItem("loors_agent_diff_w"));
    return Number.isFinite(saved) && saved >= 320 && saved <= 680 ? saved : 420;
  });
  const [browserPanelWidth, setBrowserPanelWidth] = useState<number>(() => {
    const saved = Number(localStorage.getItem("loors_agent_browser_w"));
    return Number.isFinite(saved) && saved >= 420 && saved <= 980 ? saved : 580;
  });

  const [projects, setProjects] = useState<string[]>(() => loadStoredProjects());
  const [collapsedProjects, setCollapsedProjects] = useState<Record<string, boolean>>({});
  const [sessions, setSessions] = useState<AgentSessionSummary[]>([]);
  const [localModels, setLocalModels] = useState<LocalModelFile[]>([]);
  const [modelPickerOpen, setModelPickerOpen] = useState(false);
  const [modelPickerQuery, setModelPickerQuery] = useState("");
  const [pendingAttachments, setPendingAttachments] = useState<string[]>([]);
  const [attachMenuOpen, setAttachMenuOpen] = useState(false);
  const [compactPopoverOpen, setCompactPopoverOpen] = useState(false);
  const [compactDraft, setCompactDraft] = useState<{ key: string; tokens: number } | null>(null);
  const [wsMenuOpen, setWsMenuOpen] = useState(false);
  const [permMenuOpen, setPermMenuOpen] = useState(false);
  const [todoItems, setTodoItems] = useState<AgentTodoItem[]>([]);
  const [initialTodos] = useState(() => loadAgentAuxMap<AgentTodoItem[]>("loors_agent_todos_v1"));
  const todosBySession = useRef(initialTodos);
  const [initialArtifacts] = useState(() => loadAgentAuxMap<AgentArtifactPreview>("loors_agent_artifacts_v1"));
  const artifactsBySession = useRef(initialArtifacts);
  const [todoCollapsed, setTodoCollapsed] = useState(false);
  const [questions, setQuestions] = useState<Record<string, PendingAgentQuestion>>({});
  const setPendingQuestion = (question: PendingAgentQuestion | null, id = activeSessionIdRef.current) => {
    setQuestions((prev) => {
      if (question) return { ...prev, [id]: question };
      if (!prev[id]) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
  };
  const [selectedQuestionOpts, setSelectedQuestionOpts] = useState<string[]>([]);
  const [customQuestionAnswer, setCustomQuestionAnswer] = useState("");
  const [activeArtifact, setActiveArtifact] = useState<AgentArtifactPreview | null>(null);
  const [artifactExpanded, setArtifactExpanded] = useState(false);
  const [confirmRemoveProj, setConfirmRemoveProj] = useState<string | null>(null);
  const [isDraggingOver, setIsDraggingOver] = useState(false);
  const [stagingBySession, setStagingBySession] = useState<Record<string, number>>({});
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [session, setSession] = useState<AgentSession>(() => ({
    id: makeSessionId(),
    title: locale === "es" ? "Nueva sesión" : "New session",
    workspace:
      defaultHarnessWorkspace && defaultHarnessWorkspace !== "."
        ? defaultHarnessWorkspace
        : loadStoredProjects()[0] ?? ".",
    modelPath: activeModelPath || defaultHarnessModel,
    permissionMode: "ask",
    useRag: true,
    compactAtTokens: 0,
    reasoningEffort: "medium",
    enabledSkills: [],
    pinnedFiles: [],
    allowedSessionTools: [],
    messages: [],
    updatedAt: Math.floor(Date.now() / 1000),
  }));

  const stagingFiles = (stagingBySession[session.id] ?? 0) > 0;
  const composerInputRef = useRef<HTMLTextAreaElement>(null);
  const [input, setInput] = useState("");
  const [workMode, setWorkMode] = useState<"chat" | "plan" | "agent">("agent");
  const [workModeMenuOpen, setWorkModeMenuOpen] = useState(false);
  const workModeMenuRef = useRef<HTMLDivElement>(null);
  const workModeButtonRef = useRef<HTMLButtonElement>(null);
  const workModeLabel = locale === "es" ? "Modo de trabajo" : "Work mode";
  const workModes = [
    { id: "chat", label: "Chat", icon: MessageSquare, description: locale === "es" ? "Conversar sin herramientas" : "Chat without tools" },
    { id: "plan", label: "Plan", icon: ListChecks, description: locale === "es" ? "Consultar información y preparar un plan" : "Inspect and prepare a plan" },
    { id: "agent", label: locale === "es" ? "Agente" : "Agent", icon: Boxes, description: locale === "es" ? "Ejecutar tareas según los permisos" : "Carry out tasks within the current permissions" },
  ] as const;
  const activeWorkMode = workModes.find((mode) => mode.id === workMode) ?? workModes[2];
  const WorkModeIcon = activeWorkMode.icon;
  const composerPlaceholder = workMode === "chat" ? t("agent.composerPlaceholder")
    : workMode === "plan" ? (locale === "es" ? "¿Qué quieres planificar?" : "What would you like to plan?")
      : (locale === "es" ? "Describe la tarea…" : "Describe the task…");
  const composerPrompt = () => {
    const body = input.trim();
    if (/^\/(chat|plan|agent|resume|approve)(\s|$)/.test(body)) return body;
    if (!body && pendingAttachments.length === 0) return "";
    return workMode === "agent" ? body : `/${workMode} ${body}`;
  };
  const runningTurns = useRef(new Map<string, AgentSession>());
  const discardBufferedTokens = useRef<(id: string) => void>(() => {});
  const [runningSessionIds, setRunningSessionIds] = useState<string[]>([]);
  const running = runningSessionIds.length > 0;
  const isCurrentRunning = runningSessionIds.includes(session.id);
  const [queuedMessages, setMessageQueue] = useState<(QueuedMessageItem & { sessionId: string })[]>([]);
  const messageQueue = queuedMessages.filter((message) => message.sessionId === session.id);
  const [pinnedModels, setPinnedModels] = useState<string[]>(() => {
    try {
      const raw = localStorage.getItem("loors_pinned_models");
      return raw ? (JSON.parse(raw) as string[]) : [];
    } catch {
      return [];
    }
  });
  const [hiddenModels, setHiddenModels] = useState<string[]>(() => {
    try {
      const raw = localStorage.getItem("loors_hidden_models");
      return raw ? (JSON.parse(raw) as string[]) : [];
    } catch {
      return [];
    }
  });
  const [showHiddenModels, setShowHiddenModels] = useState(false);
  const [collapsedModelGroups, setCollapsedModelGroups] = useState<Record<string, boolean>>({});
  const [error, setError] = useState<string | null>(null);
  const [gpuBusyPrompt, setGpuBusyPrompt] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [expandedThinking, setExpandedThinking] = useState<Record<string, boolean>>({});
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>({});
  const [pinQuery, setPinQuery] = useState("");
  const [pinResults, setPinResults] = useState<string[]>([]);
  const [rightPanelTab, setRightPanelTab] = useState<"files" | "diff" | "browser">("files");
  const browserPanel = rightPanelTab === "browser";
  const diffPanel = rightPanelTab === "diff";
  const activePanelWidth = browserPanel ? browserPanelWidth : diffPanel ? diffPanelWidth : rightPanelWidth;
  const [workspaceFiles, setWorkspaceFiles] = useState<string[]>([]);
  const [fileScanState, setFileScanState] = useState<"loading" | "ready" | "error">("loading");
  const [fileScanRevision, setFileScanRevision] = useState(0);
  const [fileFilter, setFileFilter] = useState("");
  const [selectedPreviewFile, setSelectedPreviewFile] = useState<string | null>(null);
  const [selectedPreviewContent, setSelectedPreviewContent] = useState<string>("");
  const [gitDiffText, setGitDiffText] = useState("");
  const diffRequestId = useRef(0);
  const previewRequestId = useRef(0);
  const activeTurnIds = useRef(new Map<string, string>());
  const pinRequestId = useRef(0);
  const refreshWorkspaceDiff = async (id: string, workspace: string) => {
    const request = ++diffRequestId.current;
    const current = () => request === diffRequestId.current && activeSessionIdRef.current === id && sessionRef.current.workspace === workspace;
    try {
      const diff = await invoke<string>("get_workspace_diff", { workspace: workspace || "." });
      if (current()) setGitDiffText(diff);
    } catch (err) {
      if (current()) setGitDiffText(`Error: ${(err instanceof Error ? err.message : String(err)).replace(/^Error:\s*/, "")}`);
    }
  };
  const [turnOutcomes, setTurnOutcomes] = useState<Record<string, Extract<AgentChatEvent, { type: "turn_finished" }>>>({});
  const [harnessProgress, setHarnessProgress] = useState<Record<string, Extract<AgentChatEvent, { type: "harness_progress" }>>>({});
  const clearHarnessProgress = (id: string) => setHarnessProgress(prev => {
    if (!prev[id]) return prev;
    const next = { ...prev };
    delete next[id];
    return next;
  });
  const [contextUsage, setContextUsage] = useState<
    Record<string, Extract<AgentChatEvent, { type: "context_usage" }>>
  >({});
  const [contextProfile, setContextProfile] = useState<{
    modelPath: string;
    profile: ModelTuningProfile;
  } | null>(null);
  const [liveBrowserFrame, setLiveBrowserFrame] = useState<BrowserFrameEvent | null>(null);
  const [browserExpanded, setBrowserExpanded] = useState(false);
  const [chatMenuId, setChatMenuId] = useState<string | null>(null);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renamingDraft, setRenamingDraft] = useState("");
  const [savedShots, setSavedShots] = useState<Record<string, string>>({});
  type PermissionRequest = {
    requestId: string;
    callId: string;
    toolName: string;
    summary: string;
    preview: string;
  };
  const [permissions, setPermissions] = useState<Record<string, PermissionRequest>>({});
  const pendingQuestion = questions[session.id];
  const permissionReq = permissions[session.id];
  const setPermissionReq = (request: PermissionRequest | null, id = activeSessionIdRef.current) => {
    setPermissions((prev) => {
      if (request) return { ...prev, [id]: request };
      if (!prev[id]) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
  };

  const feedRef = useRef<HTMLDivElement>(null);
  const stickToBottomRef = useRef(true);
  const [showJumpToLatest, setShowJumpToLatest] = useState(false);
  const modelPickerRef = useRef<HTMLDivElement>(null);
  const attachMenuRef = useRef<HTMLDivElement>(null);
  const compactPopoverRef = useRef<HTMLDivElement>(null);
  const wsMenuRef = useRef<HTMLDivElement>(null);
  const permMenuRef = useRef<HTMLDivElement>(null);
  const activeSessionIdRef = useRef(session.id);
  activeSessionIdRef.current = session.id;
  const sessionRef = useRef(session);
  sessionRef.current = session;
  const pausedQueues = useRef(new Set<string>());
  const dispatchingQueues = useRef(new Set<string>());
  const completedTurns = useRef(new Map<string, AgentSession>());
  const turnErrors = useRef(new Map<string, string>());
  const drafts = useRef(new Map<string, { text: string; attachments: string[] }>());
  const pendingSaves = useRef(new Map<string, Promise<AgentSession>>());
  const deletedSessions = useRef(new Set<string>());
  if (input || pendingAttachments.length) drafts.current.set(session.id, { text: input, attachments: pendingAttachments });
  else drafts.current.delete(session.id);
  const sessionSelection = useRef(0);
  const sessionRefresh = useRef(0);
  const [hiddenProjects] = useState(() => new Set(loadStoredProjects("loors_hidden_agent_projects")));

  const showSession = (next: AgentSession) => {
    const previousId = activeSessionIdRef.current;
    if (next.id !== previousId || next.workspace !== sessionRef.current.workspace) {
      ++diffRequestId.current;
      ++previewRequestId.current;
      ++pinRequestId.current;
      setPinResults([]);
      setGitDiffText("");
      setSelectedPreviewFile(null);
      setSelectedPreviewContent("");
    }
    if (next.id !== previousId) {
      stickToBottomRef.current = true;
      setShowJumpToLatest(false);
      const nextDraft = drafts.current.get(next.id);
      setInput(nextDraft?.text ?? "");
      setPendingAttachments(nextDraft?.attachments ?? []);
      setTodoItems(todosBySession.current.get(next.id) ?? []);
      setActiveArtifact(artifactsBySession.current.get(next.id) ?? null);
      setArtifactExpanded(false);
      setGpuBusyPrompt(null);
      setLiveBrowserFrame(null);
      setSelectedQuestionOpts([]);
      setCustomQuestionAnswer("");
      setExpandedThinking({});
      setExpandedTools({});
      setCopiedId(null);
      setError(turnErrors.current.get(next.id) ?? null);
    }
    activeSessionIdRef.current = next.id;
    sessionRef.current = next;
    setSession(next);
  };

  const registerProject = useCallback((wsPath: string, reopen = false) => {
    const trimmed = wsPath.trim();
    if (!trimmed || trimmed === ".") return;
    const key = normWs(trimmed);
    if (hiddenProjects.has(key)) {
      if (!reopen) return;
      hiddenProjects.delete(key);
      saveStoredProjects([...hiddenProjects], "loors_hidden_agent_projects");
    }
    setProjects((prev) => {
      if (prev.some((p) => normWs(p) === key)) return prev;
      const next = [...prev, trimmed];
      saveStoredProjects(next);
      return next;
    });
  }, [hiddenProjects]);

  const refreshSessions = useCallback(() => {
    const request = ++sessionRefresh.current;
    invoke<AgentSessionSummary[]>("list_agent_sessions")
      .then((list) => {
        if (request !== sessionRefresh.current) return;
        setSessions(list);
        for (const s of list) {
          if (s.workspace && s.workspace.trim() !== "" && s.workspace.trim() !== ".") {
            registerProject(s.workspace);
          }
        }
      })
      .catch((err) => {
        if (request === sessionRefresh.current) setError(String(err));
      });
  }, [registerProject]);

  // Settings can import conversations while this view stays mounted.
  useEffect(() => {
    window.addEventListener("loors:sessions-changed", refreshSessions);
    return () => window.removeEventListener("loors:sessions-changed", refreshSessions);
  }, [refreshSessions]);

  const [cloudProviders, setCloudProviders] = useState<CloudProviderConfig[]>([]);
  const [autoInstallingRt, setAutoInstallingRt] = useState(false);
  const [rtInstallProgress, setRtInstallProgress] = useState<RuntimeDownloadEvent | null>(null);

  const refreshCloudProviders = useCallback(() => {
    invoke<CloudProviderConfig[]>("get_cloud_providers")
      .then((list) => setCloudProviders(list))
      .catch(() => setCloudProviders([]));
  }, []);

  const refreshLocalModels = useCallback(() => {
    invoke<LocalModelFile[]>("scan_local_models")
      .then((list) => {
        const mainModels = list.filter(
          (m) => !parseGgufMetadata(m.path, undefined, m.architecture).isMmproj
        );
        setLocalModels(mainModels);
        setSession((prev) => {
          // A global loaded model is only a default for an unconfigured chat.
          if (prev.modelPath || runningTurns.current.has(prev.id)) return prev;
          if (activeModelPath && isCloudModelPath(activeModelPath)) {
            return { ...prev, modelPath: activeModelPath };
          }
          if (
            activeModelPath &&
            mainModels.some((m) => m.path === activeModelPath)
          ) {
            return { ...prev, modelPath: activeModelPath };
          }
          const preferred =
            mainModels.find((m) => m.path === defaultHarnessModel)?.path ??
            mainModels[0]?.path ??
            prev.modelPath;
          return { ...prev, modelPath: preferred };
        });
      })
      .catch(() => {});
  }, [activeModelPath, defaultHarnessModel]);

  useEffect(() => {
    refreshSessions();
    refreshLocalModels();
    refreshCloudProviders();
    const onModelsChanged = () => refreshLocalModels();
    const onProvidersChanged = () => refreshCloudProviders();
    window.addEventListener("focus", refreshSessions);
    window.addEventListener("loors:models-changed", onModelsChanged);
    window.addEventListener("loors:providers-changed", onProvidersChanged);
    return () => {
      window.removeEventListener("focus", refreshSessions);
      window.removeEventListener("loors:models-changed", onModelsChanged);
      window.removeEventListener("loors:providers-changed", onProvidersChanged);
    };
  }, [refreshSessions, refreshLocalModels, refreshCloudProviders]);

  const handleAutoInstallRuntime = useCallback(async () => {
    if (autoInstallingRt) return;
    setAutoInstallingRt(true);
    setRtInstallProgress(null);
    let unlisten: (() => void) | undefined;
    try {
      unlisten = await listen<RuntimeDownloadEvent>("loors://runtime-download", (ev) => {
        setRtInstallProgress(ev.payload);
      });
      const hw = await invoke<HardwareProfile>("detect_hardware");
      const targetBackend = hw.recommended_backend || "cpu";
      await invoke("install_runtime", { backend: targetBackend, locale });
      const snap = await invoke<RuntimeStatusSnapshot>("get_runtime_status");
      setInstalledBackends((snap.installed ?? []).map((r) => r.backend));
      setSelectedBackend(targetBackend);
    } catch (err) {
      setError(
        typeof err === "string"
          ? err
           : (locale === "es" ? "No se pudo instalar llama.cpp automáticamente." : "Could not install llama.cpp automatically.")
      );
    } finally {
      if (unlisten) unlisten();
      setAutoInstallingRt(false);
    }
  }, [autoInstallingRt, setSelectedBackend, locale]);

  const [installedBackends, setInstalledBackends] = useState<RuntimeBackendKind[]>([]);
  const [setupChecked, setSetupChecked] = useState(false);
  const [onboardingDismissed, setOnboardingDismissed] = useState<boolean>(() => {
    try {
      return localStorage.getItem("loors_onboarding_dismissed") === "1";
    } catch {
      return false;
    }
  });
  const dismissOnboarding = () => {
    setOnboardingDismissed(true);
    try {
      localStorage.setItem("loors_onboarding_dismissed", "1");
    } catch {
      // ignore
    }
  };
  useEffect(() => {
    invoke<RuntimeStatusSnapshot>("get_runtime_status")
      .then((snap) => {
        const inst = snap.installed ?? [];
        setInstalledBackends(inst.map((r) => r.backend));
        setSetupChecked(true);
      })
      .catch(() => {
        setSetupChecked(true);
      });
  }, [selectedBackend, modelPickerOpen]);

  useEffect(() => {
    if (defaultHarnessWorkspace && defaultHarnessWorkspace !== ".") {
      registerProject(defaultHarnessWorkspace);
    }
  }, [defaultHarnessWorkspace, registerProject]);

  useEffect(() => {
    const modelPath = session.modelPath;
    if (!modelPath) return;
    let current = true;
    invoke<ModelTuningProfile>("get_model_profile", { modelPath, agentMode: true })
      .then((profile) => {
        if (current) setContextProfile({ modelPath, profile });
      })
      .catch(() => {});

    const onProfileUpdated = (ev: Event) => {
      const detail = (
        ev as CustomEvent<{ modelPath?: string; profile?: ModelTuningProfile }>
      ).detail;
      if (detail?.profile && detail.modelPath === modelPath) {
        current = false;
        setContextProfile({ modelPath, profile: detail.profile });
      }
    };
    window.addEventListener("loors:model-profile-updated", onProfileUpdated);
    return () => {
      current = false;
      window.removeEventListener("loors:model-profile-updated", onProfileUpdated);
    };
  }, [session.modelPath]);

  useEffect(() => {
    if (!modelPickerOpen) return;
    refreshLocalModels();
    const onMouseDown = (e: MouseEvent) => {
      if (
        modelPickerRef.current &&
        !modelPickerRef.current.contains(e.target as Node)
      ) {
        setModelPickerOpen(false);
      }
    };
    window.addEventListener("mousedown", onMouseDown);
    return () => window.removeEventListener("mousedown", onMouseDown);
  }, [modelPickerOpen, refreshLocalModels]);

  useEffect(() => {
    if (!attachMenuOpen) return;
    void handleSearchPin(pinQuery);
    const onMouseDown = (e: MouseEvent) => {
      if (
        attachMenuRef.current &&
        !attachMenuRef.current.contains(e.target as Node)
      ) {
        setAttachMenuOpen(false);
      }
    };
    window.addEventListener("mousedown", onMouseDown);
    return () => window.removeEventListener("mousedown", onMouseDown);
  }, [attachMenuOpen]);

  useEffect(() => {
    if (!compactPopoverOpen) return;
    const onMouseDown = (e: MouseEvent) => {
      if (
        compactPopoverRef.current &&
        !compactPopoverRef.current.contains(e.target as Node)
      ) {
        setCompactPopoverOpen(false);
      }
    };
    window.addEventListener("mousedown", onMouseDown);
    return () => window.removeEventListener("mousedown", onMouseDown);
  }, [compactPopoverOpen]);

  const activeLocalFile = useMemo(
    () => localModels.find((m) => m.path === session.modelPath) ?? null,
    [localModels, session.modelPath]
  );

  const activeModelMeta = useMemo(
    () =>
      session.modelPath
        ? parseGgufMetadata(
            session.modelPath,
            activeLocalFile ? activeLocalFile.size_mb * 1024 * 1024 : undefined,
            activeLocalFile?.architecture
          )
        : null,
    [session.modelPath, activeLocalFile]
  );

  const groupedPickerModels = useAgentModelGroups(localModels, modelPickerQuery);

  useEffect(() => {
    const workspace = session.workspace;
    let cancelled = false;
    setSkills([]);
    setWorkspaceFiles([]);
    invoke<SkillSummary[]>("list_skills", { workspace: workspace || "." })
      .then(items => { if (!cancelled && sessionRef.current.workspace === workspace) setSkills(items.filter(item => item.name !== "architect-loors")); })
      .catch(() => {});
    setSelectedPreviewFile(null);
    setSelectedPreviewContent("");
    return () => { cancelled = true; };
  }, [session.workspace]);

  // Scan only while the Files pane is visible: switching to Diff or Browser
  // must not walk the whole project. Typing in the filter is debounced, and
  // flipping back to Files within a few seconds reuses the last listing.
  const filesPaneVisible = rightPanelOpen && rightPanelTab === "files";
  useEffect(() => {
    const workspace = session.workspace;
    if (!workspace || workspace === ".") {
      setWorkspaceFiles([]);
      return;
    }
    if (!filesPaneVisible) return;
    setFileScanState("loading");
    let cancelled = false;
    const timer = window.setTimeout(() => {
      invoke<string[]>("find_workspace_files", { workspace, query: fileFilter })
        .then(files => {
          if (cancelled || sessionRef.current.workspace !== workspace) return;
          setWorkspaceFiles(files);
          setFileScanState("ready");
        })
        .catch(() => {
          if (!cancelled && sessionRef.current.workspace === workspace) {
            setWorkspaceFiles([]);
            setFileScanState("error");
          }
        });
    }, fileFilter ? 180 : 0);
    return () => { cancelled = true; window.clearTimeout(timer); };
  }, [session.workspace, fileFilter, filesPaneVisible, fileScanRevision]);

  // Listen to live Agent Chat events & Browser CDP frames
  useEffect(() => {
    let cancelled = false;
    let unlistenAgent: (() => void) | undefined;
    let unlistenBrowser: (() => void) | undefined;
    let renderTimer: ReturnType<typeof setTimeout> | undefined;
    const pendingTokens = new Map<string, Map<string, { content: string; thinking: string }>>();
    discardBufferedTokens.current = (id) => { pendingTokens.delete(id); };
    const flushTokens = (publish = true) => {
      if (renderTimer !== undefined) clearTimeout(renderTimer);
      renderTimer = undefined;
      for (const [sessionId, chunks] of pendingTokens) {
        const current = runningTurns.current.get(sessionId);
        if (!current) continue;
        const messages = [...current.messages];
        const indices = new Map(messages.map((m, i) => [m.id, i]));
        for (const [id, chunk] of chunks) {
          const idx = indices.get(id);
          if (idx === undefined) {
            messages.push({ id, role: "assistant", content: chunk.content, thinking: chunk.thinking, toolCalls: [], timestamp: Math.floor(Date.now() / 1000) });
          } else {
            const m = messages[idx];
            messages[idx] = { ...m, content: m.content + chunk.content, thinking: (m.thinking ?? "") + chunk.thinking };
          }
        }
        const next = { ...current, messages };
        runningTurns.current.set(sessionId, next);
        if (publish && !cancelled && sessionId === activeSessionIdRef.current) showSession(next);
      }
      pendingTokens.clear();
    };

    listen<AgentChatEvent>("loors://agent-chat-event", (ev) => {
      if (cancelled) return;
      const p = ev.payload;
      if (!runningTurns.current.has(p.session_id) || p.turn_id !== activeTurnIds.current.get(p.session_id)) return;
      if (p.type !== "token" && pendingTokens.size) flushTokens();
      if (p.type === "harness_progress") {
        setHarnessProgress(prev => ({ ...prev, [p.session_id]: p }));
        return;
      }
      if (p.type === "context_usage") {
        setContextUsage((prev) => ({ ...prev, [p.session_id]: p }));
        return;
      }
      const visible = p.session_id === activeSessionIdRef.current;
      if (p.type === "permission_requested") {
        setPermissionReq({
          callId: p.call_id,
          requestId: p.request_id,
          toolName: p.tool_name,
          summary: p.summary,
          preview: p.preview,
        }, p.session_id);
        return;
      }
      if (p.type === "question_requested") {
        setPendingQuestion({
          callId: p.call_id,
          requestId: p.request_id,
          question: p.question,
          options: p.options,
          allowMultiple: p.allow_multiple,
        }, p.session_id);
        if (visible) {
          setSelectedQuestionOpts([]);
          setCustomQuestionAnswer("");
        }
        return;
      }
      if (p.type === "turn_finished") {
        setTurnOutcomes(prev => ({ ...prev, [p.session_id]: p }));
        clearHarnessProgress(p.session_id);
        setPermissionReq(null, p.session_id);
        setPendingQuestion(null, p.session_id);
      } else if (p.type === "tool_finished") {
        setPermissions(prev => {
          if (prev[p.session_id]?.callId !== p.call.id) return prev;
          const next = { ...prev };
          delete next[p.session_id];
          return next;
        });
        setQuestions(prev => {
          if (prev[p.session_id]?.callId !== p.call.id) return prev;
          const next = { ...prev };
          delete next[p.session_id];
          return next;
        });
      }

      const updateTurn = (update: (session: AgentSession) => AgentSession) => {
        const current = runningTurns.current.get(p.session_id);
        if (!current) return;
        const next = update(current);
        runningTurns.current.set(p.session_id, next);
        if (visible) showSession(next);
      };

      if (!visible && p.type !== "token" && p.type !== "tool_started" && p.type !== "tool_finished" && p.type !== "todo_updated" && p.type !== "artifact_updated") return;

      if (p.type === "todo_updated") {
        todosBySession.current.set(p.session_id, p.items); saveAgentAuxMap("loors_agent_todos_v1", todosBySession.current);
        if (visible) setTodoItems(p.items);
      } else if (p.type === "artifact_updated") {
        const artifact: AgentArtifactPreview = {
          title: p.title,
          path: p.path,
          kind: p.kind,
          content: p.content,
        };
        artifactsBySession.current.set(p.session_id, artifact); saveAgentAuxMap("loors_agent_artifacts_v1", artifactsBySession.current);
        if (visible) {
          setActiveArtifact(artifact);
          setArtifactExpanded(false);
        }
      } else if (p.type === "token") {
        if (!runningTurns.current.has(p.session_id)) return;
        let chunks = pendingTokens.get(p.session_id);
        if (!chunks) { chunks = new Map(); pendingTokens.set(p.session_id, chunks); }
        let chunk = chunks.get(p.message_id);
        if (!chunk) { chunk = { content: "", thinking: "" }; chunks.set(p.message_id, chunk); }
        if (p.is_thinking) chunk.thinking += p.token;
        else chunk.content += p.token;
        if (renderTimer === undefined) renderTimer = setTimeout(() => flushTokens(), 40);
      } else if (p.type === "tool_started") {
        updateTurn((prev) => {
          const msgs = [...prev.messages];
          let idx = msgs.findIndex((m) => m.id === p.message_id);
          if (idx === -1) {
            msgs.push({ id: p.message_id, role: "assistant", content: "", thinking: "", toolCalls: [], timestamp: Math.floor(Date.now() / 1000) });
            idx = msgs.length - 1;
          }
          const target = { ...msgs[idx] };
          target.toolCalls = target.toolCalls.some((c) => c.id === p.call.id) ? target.toolCalls : [...target.toolCalls, p.call];
          msgs[idx] = target;
          return { ...prev, messages: msgs };
        });
      } else if (p.type === "tool_finished") {
        updateTurn((prev) => {
          const msgs = [...prev.messages];
          let idx = msgs.findIndex((m) => m.id === p.message_id);
          if (idx === -1) {
            msgs.push({ id: p.message_id, role: "assistant", content: "", thinking: "", toolCalls: [], timestamp: Math.floor(Date.now() / 1000) });
            idx = msgs.length - 1;
          }
          const target = { ...msgs[idx] };
          const cIdx = target.toolCalls.findIndex((c) => c.id === p.call.id);
          if (cIdx >= 0) {
            const nextCalls = [...target.toolCalls];
            nextCalls[cIdx] = p.call;
            target.toolCalls = nextCalls;
          } else {
            target.toolCalls = [...target.toolCalls, p.call];
          }
          msgs[idx] = target;
          return { ...prev, messages: msgs };
        });
        if (!visible) return;
        if (p.call.screenshotPath) {
          const shotPath = p.call.screenshotPath;
          invoke<string>("read_screenshot_base64", { path: shotPath })
            .then((b64) =>
              setSavedShots((prev) => ({ ...prev, [shotPath]: b64 }))
            )
            .catch(() => {});
        }
        if (p.call.diffPreview || p.call.addedLines > 0 || p.call.removedLines > 0) {
          const workspace = runningTurns.current.get(p.session_id)?.workspace ?? sessionRef.current.workspace;
          const eventSessionId = p.session_id;
          if (!cancelled && activeSessionIdRef.current === eventSessionId) void refreshWorkspaceDiff(eventSessionId, workspace);
        }
      }
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlistenAgent = fn;
      })
      .catch(() => {});

    listen<BrowserFrameEvent>("loors://browser-frame", (ev) => {
      if (!cancelled && ev.payload.session_id === activeSessionIdRef.current) {
        setLiveBrowserFrame(ev.payload);
      }
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlistenBrowser = fn;
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      flushTokens(false);
      discardBufferedTokens.current = () => {};
      if (unlistenAgent) unlistenAgent();
      if (unlistenBrowser) unlistenBrowser();
    };
  }, []);

  useEffect(() => {
    const el = feedRef.current;
    if (el && stickToBottomRef.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [session.messages, permissionReq, liveBrowserFrame]);

  // Serialize full-session writes per ID. Each queued edit inherits the
  // revision returned by the previous write, never a revision from another chat.
  const persistSession = useCallback(async (next: AgentSession): Promise<boolean> => {
    const id = next.id;
    if (runningTurns.current.has(id) || deletedSessions.current.has(id)) {
      if (activeSessionIdRef.current === id) setError(locale === "es" ? "Espera a que termine la respuesta para guardar los cambios." : "Wait for the response to finish before saving changes.");
      return false;
    }
    const previous = sessionRef.current;
    const predecessor = pendingSaves.current.get(id);
    if (activeSessionIdRef.current === id) {
      sessionRef.current = next;
      setSession(next);
    }
    const write = (async () => {
      const base = predecessor ? await predecessor : next;
      return invoke<AgentSession>("save_agent_session", { session: { ...next, revision: base.revision } });
    })();
    pendingSaves.current.set(id, write);
    try {
      const saved = await write;
      if (pendingSaves.current.get(id) === write) {
        if (activeSessionIdRef.current === id) {
          sessionRef.current = saved;
          setSession(saved);
        }
        if (completedTurns.current.has(id)) completedTurns.current.set(id, saved);
      }
      refreshSessions();
      return true;
    } catch (err) {
      if (pendingSaves.current.get(id) === write) {
        const recovered = await invoke<AgentSession>("load_agent_session", { id }).catch(() => previous.id === id ? previous : null);
        if (pendingSaves.current.get(id) === write && activeSessionIdRef.current === id) {
          if (recovered) { sessionRef.current = recovered; setSession(recovered); }
          setError(String(err));
        }
      }
      return false;
    } finally {
      if (pendingSaves.current.get(id) === write) pendingSaves.current.delete(id);
    }
  }, [locale, refreshSessions]);

  const togglePinModel = useCallback((modelKey: string) => {
    setPinnedModels((prev) => {
      const next = prev.includes(modelKey)
        ? prev.filter((k) => k !== modelKey)
        : [modelKey, ...prev];
      try {
        localStorage.setItem("loors_pinned_models", JSON.stringify(next));
      } catch {
        // ignore
      }
      return next;
    });
  }, []);

  const toggleHideModel = useCallback((modelKey: string) => {
    setHiddenModels((prev) => {
      const hiding = !prev.includes(modelKey);
      const next = hiding
        ? [...prev, modelKey]
        : prev.filter((k) => k !== modelKey);
      try {
        localStorage.setItem("loors_hidden_models", JSON.stringify(next));
      } catch {
        // ignore
      }
      if (hiding) {
        setPinnedModels((pins) => {
          if (!pins.includes(modelKey)) return pins;
          const nextPins = pins.filter((k) => k !== modelKey);
          try {
            localStorage.setItem("loors_pinned_models", JSON.stringify(nextPins));
          } catch {
            // ignore
          }
          return nextPins;
        });
      }
      return next;
    });
  }, []);

  const handleNewSession = (targetWorkspace?: string) => {
    const ws = targetWorkspace ?? (session.workspace || defaultHarnessWorkspace);
    if (ws && ws !== ".") registerProject(ws);
    setError(null);
    setLiveBrowserFrame(null);
    ++sessionSelection.current;
    setSelectedQuestionOpts([]);
    setCustomQuestionAnswer("");
    showSession({
      id: makeSessionId(),
      title: ws
        ? locale === "es"
          ? "Nueva sesión"
          : "New session"
        : locale === "es"
          ? "Nuevo chat"
          : "New chat",
      workspace: ws,
      modelPath: session.modelPath || localModels[0]?.path || "",
      permissionMode: session.permissionMode,
      useRag: session.useRag,
      compactAtTokens: session.compactAtTokens ?? 0,
      agentLimits: session.agentLimits,
      reasoningEffort: session.reasoningEffort ?? "medium",
      enabledSkills: session.enabledSkills,
      pinnedFiles: [],
      allowedSessionTools: [],
      messages: [],
      updatedAt: Math.floor(Date.now() / 1000),
    });
  };

  const handleSelectSession = async (id: string) => {
    if (id === activeSessionIdRef.current) {
      ++sessionSelection.current;
      return;
    }
    const request = ++sessionSelection.current;
    try {
      const loaded = runningTurns.current.get(id)
        ?? await (pendingSaves.current.get(id)?.catch(() => invoke<AgentSession>("load_agent_session", { id })) ?? invoke<AgentSession>("load_agent_session", { id }));
      if (request !== sessionSelection.current) return;
      if (deletedSessions.current.has(id) || loaded.id !== id) return;
      showSession(runningTurns.current.get(id) ?? loaded);
      setError(turnErrors.current.get(id) ?? null);
      setSelectedQuestionOpts([]);
      setCustomQuestionAnswer("");
      setLiveBrowserFrame(null);
    } catch (err) {
      if (request === sessionSelection.current) {
        const recoverable = sessions.some(s => s.id === id && s.recoveryAvailable);
        setError(recoverable
          ? (locale === "es" ? "Historial dañado. Abre el menú de la conversación para recuperar su copia." : "Damaged history. Open the conversation menu to recover its backup.")
          : String(err));
      }
    }
  };

  const handleRecoverSession = async (id: string) => {
    setChatMenuId(null);
    const request = ++sessionSelection.current;
    try {
      const recovered = await invoke<AgentSession>("recover_agent_session", { id });
      refreshSessions();
      if (request === sessionSelection.current) {
        showSession(recovered);
        setError(null);
      }
    } catch (err) {
      if (request === sessionSelection.current) setError(String(err));
    }
  };

  const handleDeleteSession = async (e: React.MouseEvent, id: string) => {
    e.stopPropagation();
    if (runningTurns.current.has(id) || pendingSaves.current.has(id)) return;
    try {
      await invoke("delete_agent_session", { id });
      deletedSessions.current.add(id);
      setSessions((prev) => prev.filter((summary) => summary.id !== id));
      refreshSessions();
      setMessageQueue((prev) => prev.filter((message) => message.sessionId !== id));
      completedTurns.current.delete(id);
      pausedQueues.current.delete(id);
      turnErrors.current.delete(id);
      drafts.current.delete(id);
      todosBySession.current.delete(id); saveAgentAuxMap("loors_agent_todos_v1", todosBySession.current);
      artifactsBySession.current.delete(id); saveAgentAuxMap("loors_agent_artifacts_v1", artifactsBySession.current);
      if (activeSessionIdRef.current === id) {
        handleNewSession(sessionRef.current.workspace);
      }
    } catch (err) {
      setError(String(err));
    }
  };

  useEffect(() => {
    if (!chatMenuId) return;
    const onDocClick = () => setChatMenuId(null);
    window.addEventListener("click", onDocClick);
    return () => window.removeEventListener("click", onDocClick);
  }, [chatMenuId]);

  const handleTogglePinSession = async (id: string) => {
    setChatMenuId(null);
    if (runningTurns.current.has(id) || pendingSaves.current.has(id)) return;
    try {
      const target: AgentSession =
        id === session.id
          ? session
          : await invoke<AgentSession>("load_agent_session", { id });
      const updated: AgentSession = { ...target, pinned: !target.pinned };
      await persistSession(updated);
    } catch (err) {
      setError(String(err));
    }
  };

  const handleStartRenameSession = (s: AgentSessionSummary) => {
    setChatMenuId(null);
    setRenamingId(s.id);
    setRenamingDraft(displaySessionTitle(s.title, locale));
  };

  const handleCommitRenameSession = async (id: string) => {
    const trimmed = renamingDraft.trim();
    setRenamingId(null);
    if (!trimmed || runningTurns.current.has(id) || pendingSaves.current.has(id)) return;
    try {
      const target: AgentSession =
        id === session.id
          ? session
          : await invoke<AgentSession>("load_agent_session", { id });
      const updated: AgentSession = { ...target, title: trimmed };
      await persistSession(updated);
    } catch (err) {
      setError(String(err));
    }
  };

  const handleAddProject = async () => {
    try {
      const picked = await invoke<string | null>("pick_folder", {
        initialDir: session.workspace && session.workspace !== "." ? session.workspace : null,
      });
      if (picked) {
        registerProject(picked, true);
        handleNewSession(picked);
      }
    } catch (err) {
      setError(String(err));
    }
  };

  const handleRemoveProject = (e: React.MouseEvent, projPath: string) => {
    e.stopPropagation();
    const key = normWs(projPath);
    hiddenProjects.add(key);
    saveStoredProjects([...hiddenProjects], "loors_hidden_agent_projects");
    setConfirmRemoveProj(null);
    setProjects((prev) => {
      const next = prev.filter((p) => normWs(p) !== key);
      saveStoredProjects(next);
      return next;
    });
  };

  const handlePickWorkspace = async () => {
    const id = activeSessionIdRef.current;
    try {
      const picked = await invoke<string | null>("pick_folder", {
        initialDir: session.workspace && session.workspace !== "." ? session.workspace : null,
      });
      if (picked) {
        registerProject(picked, true);
        if (activeSessionIdRef.current === id) await persistSession({ ...sessionRef.current, workspace: picked, pinnedFiles: [] });
      }
    } catch (err) {
      setError(String(err));
    }
  };

  const appendAttachments = (id: string, paths: string[]) => {
    if (!paths.length || deletedSessions.current.has(id)) return;
    if (activeSessionIdRef.current === id) {
      setPendingAttachments(prev => [...new Set([...prev, ...paths])]);
    } else {
      const draft = drafts.current.get(id) ?? { text: "", attachments: [] };
      drafts.current.set(id, { ...draft, attachments: [...new Set([...draft.attachments, ...paths])] });
    }
  };
  const handlePickAttachFiles = async () => {
    const id = activeSessionIdRef.current;
    try {
      const picked = await invoke<string[]>("pick_files", {
        initialDir: session.workspace && session.workspace !== "." ? session.workspace : null,
      });
      if (picked) appendAttachments(id, picked);
    } catch (err) {
      if (activeSessionIdRef.current === id) setError(String(err));
    }
  };

  const stageExternalFiles = async (fileList: FileList | File[]) => {
    const files = Array.from(fileList);
    if (files.length === 0) return;
    const id = activeSessionIdRef.current;
    setStagingBySession(prev => ({ ...prev, [id]: (prev[id] ?? 0) + 1 }));
    try {
      const added: string[] = [];
      for (const f of files) {
        const nativePath = (f as File & { path?: string }).path;
        if (nativePath && nativePath.trim()) {
          added.push(nativePath);
        } else {
          const buf = await f.arrayBuffer();
          const stagedPath = await invoke<string>("stage_uploaded_file", {
            name: f.name || "adjunto.png",
            bytes: Array.from(new Uint8Array(buf)),
          });
          added.push(stagedPath);
        }
      }
      appendAttachments(id, added);
    } catch (err) {
      if (activeSessionIdRef.current === id) setError(String(err));
    } finally {
      setStagingBySession(prev => {
        const next = { ...prev };
        if ((next[id] ?? 0) <= 1) delete next[id];
        else next[id]--;
        return next;
      });
    }
  };

  const handleSearchPin = async (q: string) => {
    setPinQuery(q);
    const request = ++pinRequestId.current;
    const current = () => request === pinRequestId.current;
    try {
      const matches = await invoke<string[]>("find_workspace_files", {
        workspace: session.workspace || ".",
        query: q,
      });
      if (current()) setPinResults(matches.slice(0, 12));
    } catch {
      if (current()) setPinResults([]);
    }
  };

  const togglePinFile = (rel: string) => {
    const exists = session.pinnedFiles.includes(rel);
    const nextPinned = exists
      ? session.pinnedFiles.filter((p) => p !== rel)
      : [...session.pinnedFiles, rel];
    void persistSession({ ...session, pinnedFiles: nextPinned });
    setPinQuery("");
    setPinResults([]);
  };

  const sendTurn = async (
    promptText: string,
    forceStopHarness = false,
    explicitAttachments?: string[],
    queuedSession?: AgentSession,
    queuedItem?: QueuedMessageItem & { sessionId: string },
    retryMessage?: AgentChatMessage,
  ) => {
    const trimmed = promptText.trim();
    const attachmentsToSend = explicitAttachments ?? pendingAttachments;
    if (!trimmed && attachmentsToSend.length === 0) return;

    let curSession = queuedSession ?? sessionRef.current;
    const id = curSession.id;
    const pending = pendingSaves.current.get(id);
    if (pending) {
      try { curSession = await pending; } catch { return; }
      // A newer save may have been queued while awaiting the first one.
      while (pendingSaves.current.has(id) && pendingSaves.current.get(id) !== pending) {
        const latest = pendingSaves.current.get(id)!;
        try { curSession = await latest; } catch { return; }
        if (pendingSaves.current.get(id) === latest) break;
      }
    }
    if (deletedSessions.current.has(id)) return;
    if (!curSession.modelPath) {
      // Nothing to send to yet: guide the user to the picker instead of failing silently.
      if (!queuedSession && activeSessionIdRef.current === id) setModelPickerOpen(true);
      return;
    }
    if (!queuedSession && activeSessionIdRef.current !== id) return;
    if (retryMessage && (curSession.executionCheckpoint || !curSession.messages.some(m => m.id === retryMessage.id && m.role === "user"))) return;
    if (runningTurns.current.has(id)) {
      if (queuedItem || retryMessage) return;
      setMessageQueue((prev) => [
        ...prev,
        {
          id: makeSessionId(),
          text: trimmed,
          attachments: attachmentsToSend.length > 0 ? [...attachmentsToSend] : undefined,
          sessionId: id,
        },
      ]);
      if (!explicitAttachments) {
        setInput("");
        setPendingAttachments([]);
      }
      return;
    }

    pausedQueues.current.delete(id);
    completedTurns.current.delete(id);
    turnErrors.current.delete(id);
    if (id === activeSessionIdRef.current) {
      setError(null);
      setGpuBusyPrompt(null);
    }

    const activeWs =
      curSession.workspace && curSession.workspace.trim() !== "."
        ? curSession.workspace.trim()
        : "";
    if (activeWs) {
      registerProject(activeWs);
    }

    const titleFallback =
      attachmentsToSend[0]?.split(/[\\/]/).pop() ?? (locale === "es" ? "Archivo adjunto" : "Attachment");
    const userMsg: AgentChatMessage = {
      id: `u-${Date.now()}`,
      role: "user",
      content: trimmed,
      thinking: "",
      attachments: attachmentsToSend,
      toolCalls: [],
      timestamp: Math.floor(Date.now() / 1000),
    };
    const nextSession: AgentSession = {
      ...curSession,
      workspace: activeWs,
      title:
        curSession.messages.length === 0 &&
        (curSession.title === "Nueva sesión" ||
          curSession.title === "Nuevo chat" ||
          curSession.title === "New session" ||
          curSession.title === "New chat")
          ? (trimmed || titleFallback).slice(0, 46)
          : curSession.title,
      messages: retryMessage ? curSession.messages.slice(0, curSession.messages.findIndex(m => m.id === retryMessage.id) + 1) : [...curSession.messages, userMsg],
      updatedAt: Math.floor(Date.now() / 1000),
    };

    const turnId = crypto.randomUUID();
    clearHarnessProgress(id);
    setTurnOutcomes(prev => {
      const next = { ...prev };
      delete next[id];
      return next;
    });
    activeTurnIds.current.set(id, turnId);
    runningTurns.current.set(id, nextSession);
    setRunningSessionIds([...runningTurns.current.keys()]);
    setAgentStatus(true, nextSession.title);
    if (id === activeSessionIdRef.current) {
      showSession(nextSession);
      stickToBottomRef.current = true;
      if (!explicitAttachments) {
        setInput("");
        setPendingAttachments([]);
      }
    }

    try {
      if (forceStopHarness) await invoke("stop_workflow");
      const updated = await invoke<AgentSession>("run_agent_turn", {
        backend: selectedBackend,
        session: { ...curSession, workspace: activeWs, title: nextSession.title },
        userPrompt: trimmed,
        overrideCtx: null,
        attachments: attachmentsToSend,
        turnId,
        retryMessageId: retryMessage?.id ?? null,
        locale,
      });
      discardBufferedTokens.current(id);
      completedTurns.current.set(id, updated);
      if (queuedItem) setMessageQueue(prev => prev.filter(item => item.id !== queuedItem.id));
      // A paused isolated turn requires explicit user continuation. Never
      // dequeue a message before the backend has accepted the next turn.
      if ((updated.executionCheckpoint as { awaitingApproval?: boolean } | null)?.awaitingApproval === true ||
          updated.messages[updated.messages.length - 1]?.toolCalls?.some(call => call.status === "pending_review")) {
        pausedQueues.current.add(id);
      }
      setSessions((prev) => [summarizeSession(updated), ...prev.filter((summary) => summary.id !== id)]);
      if (activeSessionIdRef.current === id) showSession(updated);
    } catch (err) {
      const msg = String(err);
      pausedQueues.current.add(id);
      const persisted = await invoke<AgentSession>("load_agent_session", { id }).catch(() => curSession);
      discardBufferedTokens.current(id);
      completedTurns.current.set(id, persisted);
      // A revision change alone does not establish that our prompt was accepted.
      const accepted = persisted.messages[curSession.messages.length];
      const expectedContent = trimmed.replace(/^\/(chat|plan|agent)\s*/i, "").trim();
      const needsRetry = !accepted || accepted.role !== "user" || accepted.content !== expectedContent ||
        JSON.stringify(accepted.attachments ?? []) !== JSON.stringify(attachmentsToSend);
      if (queuedItem && !needsRetry) setMessageQueue(prev => prev.filter(item => item.id !== queuedItem.id));
      if (needsRetry && !queuedItem && !retryMessage && !drafts.current.has(id)) {
        drafts.current.set(id, { text: trimmed, attachments: attachmentsToSend });
      }
      if (activeSessionIdRef.current === id) {
        showSession(persisted);
        const draft = drafts.current.get(id);
        if (needsRetry && !queuedItem && !retryMessage && draft) {
          setInput(draft.text);
          setPendingAttachments(draft.attachments);
        }
        if (msg.includes("__GPU_BUSY_HARNESS__")) {
          setGpuBusyPrompt(trimmed);
        } else {
          setError(msg);
        }
      }
      turnErrors.current.set(id, msg);
    } finally {
      discardBufferedTokens.current(id);
      activeTurnIds.current.delete(id);
      runningTurns.current.delete(id);
      clearHarnessProgress(id);
      setRunningSessionIds([...runningTurns.current.keys()]);
      const otherTurn = runningTurns.current.values().next().value;
      setAgentStatus(Boolean(otherTurn), otherTurn?.title ?? null);
      setPermissionReq(null, id);
      setPendingQuestion(null, id);
      refreshSessions();
    }
  };

  useEffect(() => {
    const waiting = new Set(queuedMessages.map((message) => message.sessionId));
    for (const [id, completed] of completedTurns.current) {
      if (!waiting.has(id)) {
        completedTurns.current.delete(id);
      } else if (!pausedQueues.current.has(id) && !runningTurns.current.has(id)) {
        const next = queuedMessages.find((message) => message.sessionId === id);
        if (!next) continue;
        const target = activeSessionIdRef.current === id ? sessionRef.current : completed;
        if (target.id !== id || !target.modelPath) continue;
        if (dispatchingQueues.current.has(id)) continue;
        dispatchingQueues.current.add(id);
        void sendTurn(next.text, false, next.attachments ?? [], target, next).finally(() => dispatchingQueues.current.delete(id));
      }
    }
  }, [runningSessionIds, queuedMessages]);

  const handleStop = async () => {
    const id = activeSessionIdRef.current;
    pausedQueues.current.add(id);
    try {
      await invoke("stop_agent_turn", { sessionId: id });
    } catch (err) {
      if (id === activeSessionIdRef.current) setError(String(err));
    }
  };

  const handlePermission = async (approved: boolean, alwaysAllowTool = false) => {
    const id = session.id;
    try {
      await invoke("resolve_agent_permission", {
        sessionId: id,
        decision: { approved, alwaysAllowTool, requestId: permissionReq?.requestId },
      });
      if (approved && alwaysAllowTool && permissionReq && id === activeSessionIdRef.current) {
        setSession((prev) => ({
          ...prev,
          allowedSessionTools: prev.allowedSessionTools.includes(permissionReq.toolName)
            ? prev.allowedSessionTools
            : [...prev.allowedSessionTools, permissionReq.toolName],
        }));
      }
      setPermissions((prev) => {
        if (!prev[id] || prev[id].callId !== permissionReq?.callId) return prev;
        const next = { ...prev };
        delete next[id];
        return next;
      });
    } catch (err) {
      if (id === activeSessionIdRef.current) setError(String(err));
    }
  };

  const answerQuestion = async (id: string, question: PendingAgentQuestion, answers: string[]) => {
    if (activeSessionIdRef.current !== id) return;
    try {
      await invoke("resolve_agent_question", { sessionId: id, decision: { requestId: question.requestId, answers } });
      setQuestions(prev => {
        if (prev[id]?.requestId !== question.requestId) return prev;
        const next = { ...prev };
        delete next[id];
        return next;
      });
    } catch (err) {
      if (activeSessionIdRef.current === id) setError(String(err));
    }
  };

  const handleUndoToolCall = async (messageId: string, callId: string) => {
    try {
      const updated = await invoke<AgentSession>("undo_agent_tool_call", {
        sessionId: session.id,
        messageId,
        callId,
      });
      if (activeSessionIdRef.current === updated.id) showSession(updated);
    } catch (err) {
      if (activeSessionIdRef.current === session.id) setError(String(err));
    }
  };

  const handleOpenRightTab = async (tab: "files" | "diff" | "browser") => {
    if (rightPanelOpen && rightPanelTab === tab) {
      setRightPanelOpen(false);
      return;
    }
    setRightPanelOpen(true);
    setRightPanelTab(tab);
    if (tab === "diff") {
      await refreshWorkspaceDiff(session.id, session.workspace);
    }
  };

  const handlePreviewWorkspaceFile = async (relPath: string) => {
    const request = ++previewRequestId.current;
    const id = session.id;
    const workspace = session.workspace;
    const current = () => request === previewRequestId.current && activeSessionIdRef.current === id && sessionRef.current.workspace === workspace;
    setSelectedPreviewFile(relPath);
    setSelectedPreviewContent("");
    try {
      const content = await invoke<string>("read_workspace_file_preview", {
        workspace: session.workspace || ".",
        relPath,
      });
      if (current()) setSelectedPreviewContent(content);
    } catch (err) {
      if (current()) setSelectedPreviewContent(`${locale === "es" ? "Error leyendo archivo" : "Error reading file"}: ${String(err)}`);
    }
  };

  const copyText = async (id: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedId(id);
      setTimeout(() => setCopiedId((current) => current === id ? null : current), 1500);
    } catch { setCopiedId(null); }
  };

  const lastUsage = contextUsage[session.id];
  const usage = lastUsage?.model_path === session.modelPath ? lastUsage : null;
  const profile = contextProfile?.modelPath === session.modelPath ? contextProfile.profile : null;
  const localApiModel = isLocalApiModelPath(session.modelPath);
  const cloudContext = isCloudModelPath(session.modelPath) && !localApiModel;
  const effectiveMaxTokens = (isCurrentRunning ? usage?.max_tokens : undefined)
    ?? (profile?.effectiveContextSize ?? usage?.max_tokens ?? 0);
  const modelDefaultCompact = profile?.compactAtTokens ?? 0;
  const inheritedCompact = !session.compactAtTokens;
  const configuredCompactTokens = Math.min(
    effectiveMaxTokens,
    session.compactAtTokens || modelDefaultCompact || Math.round(effectiveMaxTokens * 0.75),
  );
  const effectiveCompactTokens = (isCurrentRunning ? usage?.compact_at_tokens : undefined)
    ?? configuredCompactTokens;
  const compactKey = `${session.id}:${session.modelPath}`;
  const shownCompactTokens = !isCurrentRunning && compactDraft?.key === compactKey
    ? compactDraft.tokens : effectiveCompactTokens;
  const compactPct = effectiveMaxTokens ? (shownCompactTokens / effectiveMaxTokens) * 100 : 0;
  const commitCompactThreshold = (tokens: number) => {
    setCompactDraft(null);
    const current = sessionRef.current;
    if (current.id !== session.id || current.modelPath !== session.modelPath ||
      runningTurns.current.has(current.id) || !Number.isFinite(tokens) || tokens === effectiveCompactTokens) return;
    void persistSession({ ...current, compactAtTokens: tokens });
  };
  const usedPct = effectiveMaxTokens && usage ? (usage.used_tokens / effectiveMaxTokens) * 100 : 0;
  const formatTokens = (tokens: number) => tokens.toLocaleString(locale);
  const contextLabel = locale === "es" ? "Contexto" : "Context";
  const contextLevel = usedPct >= 90 ? "high" : usedPct >= compactPct && compactPct > 0 ? "warn" : "ok";
  const contextHint = cloudContext
    ? (locale === "es" ? "Entrada estimada. Configura la ventana del modelo en Ajustes de inferencia." : "Estimated input. Set the model context window in Inference settings.")
    : (locale === "es" ? "Entrada estimada de la última solicitud. Puedes ajustar el contexto en las opciones del modelo." : "Estimated input for the latest request. You can adjust the context in model settings.");
  const compactTokens = (tokens: number) => tokens >= 1000 ? `${(tokens / 1000).toFixed(tokens >= 100000 ? 0 : 1)}k` : String(tokens);
  const compactLabel = locale === "es" ? "Umbral de compactación" : "Compaction threshold";
  useEffect(() => {
    if (!wsMenuOpen) return;
    const onDown = (e: MouseEvent) => {
      if (wsMenuRef.current && !wsMenuRef.current.contains(e.target as Node)) {
        setWsMenuOpen(false);
      }
    };
    window.addEventListener("mousedown", onDown);
    return () => window.removeEventListener("mousedown", onDown);
  }, [wsMenuOpen]);

  useEffect(() => {
    if (!workModeMenuOpen) return;
    const dismissOutside = (event: MouseEvent) => {
      if (!workModeMenuRef.current?.contains(event.target as Node)) setWorkModeMenuOpen(false);
    };
    const dismissOnEscape = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setWorkModeMenuOpen(false);
        workModeButtonRef.current?.focus();
      }
    };
    window.addEventListener("mousedown", dismissOutside);
    window.addEventListener("keydown", dismissOnEscape);
    return () => {
      window.removeEventListener("mousedown", dismissOutside);
      window.removeEventListener("keydown", dismissOnEscape);
    };
  }, [workModeMenuOpen]);

  useEffect(() => {
    if (!permMenuOpen) return;
    const onDown = (e: MouseEvent) => {
      if (permMenuRef.current && !permMenuRef.current.contains(e.target as Node)) {
        setPermMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setPermMenuOpen(false);
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [permMenuOpen]);

  const projectLabels = useMemo(() => {
    const parts = projects.map((path) => path.split(/[\\/]/).filter(Boolean));
    return new Map(projects.map((path, index) => {
      const segments = parts[index];
      for (let count = 1; count <= segments.length; count += 1) {
        const label = segments.slice(-count).join("/");
        if (!parts.some((other, i) => i !== index &&
          other.slice(-count).join("/").toLowerCase() === label.toLowerCase())) {
          return [path, label];
        }
      }
      return [path, path];
    }));
  }, [projects]);

  const activeWsShort =
    !session.workspace || session.workspace === "."
      ? t("agent.noProject")
      : projectLabels.get(session.workspace) ?? session.workspace.split(/[\\/]/).filter(Boolean).pop() ?? session.workspace;

  const sidebarSessions = useMemo(() => {
    const byId = new Map(sessions.map((summary) => [summary.id, summary]));
    for (const id of runningSessionIds) {
      if (byId.has(id)) continue;
      const turn = runningTurns.current.get(id);
      if (turn) byId.set(id, summarizeSession(turn));
    }
    return [...byId.values()];
  }, [sessions, runningSessionIds]);

  const orphanSessions = useMemo(() => {
    const knownKeys = new Set(projects.map((p) => normWs(p)));
    return sidebarSessions.filter(
      (s) => !s.workspace || s.workspace === "." || !knownKeys.has(normWs(s.workspace))
    );
  }, [projects, sidebarSessions]);

  const retryUserMessageRef = useRef(sendTurn);
  retryUserMessageRef.current = sendTurn;
  const retryUserMessage = useCallback((msg: AgentChatMessage) => {
    const current = sessionRef.current;
    const index = current.messages.findIndex(m => m.id === msg.id && m.role === "user");
    if (index < 0 || current.executionCheckpoint || current.messages.slice(index + 1).some(m => m.role === "user" || m.toolCalls.length > 0)) return;
    void retryUserMessageRef.current(msg.content, false, msg.attachments ?? [], undefined, undefined, msg);
  }, []);
  const assistantActions = useRef({ copyText, handleUndoToolCall });
  assistantActions.current = { copyText, handleUndoToolCall };
  const assistantCopy = useCallback((id: string, content: string) => { void assistantActions.current.copyText(id, content); }, []);
  const assistantUndo = useCallback((id: string, callId: string) => { void assistantActions.current.handleUndoToolCall(id, callId); }, []);
  const assistantToggleThinking = useCallback((id: string, next: boolean) => setExpandedThinking(p => ({ ...p, [id]: next })), []);
  const assistantToggleTool = useCallback((id: string, next: boolean) => setExpandedTools(p => ({ ...p, [id]: next })), []);
  return { locale, t, sidebarWidth, setSidebarWidth, rightPanelWidth, setRightPanelWidth, diffPanelWidth, setDiffPanelWidth, browserPanelWidth, setBrowserPanelWidth, projects, setProjects, collapsedProjects, setCollapsedProjects, sessions, setSessions, localModels, setLocalModels, modelPickerOpen, setModelPickerOpen, modelPickerQuery, setModelPickerQuery, pendingAttachments, setPendingAttachments, attachMenuOpen, setAttachMenuOpen, compactPopoverOpen, setCompactPopoverOpen, compactDraft, setCompactDraft, wsMenuOpen, setWsMenuOpen, permMenuOpen, setPermMenuOpen, todoItems, setTodoItems, initialTodos, initialArtifacts, todoCollapsed, setTodoCollapsed, questions, setQuestions, selectedQuestionOpts, setSelectedQuestionOpts, customQuestionAnswer, setCustomQuestionAnswer, activeArtifact, setActiveArtifact, artifactExpanded, setArtifactExpanded, confirmRemoveProj, setConfirmRemoveProj, isDraggingOver, setIsDraggingOver, stagingBySession, setStagingBySession, skills, setSkills, session, setSession, input, setInput, workMode, setWorkMode, workModeMenuOpen, setWorkModeMenuOpen, runningSessionIds, setRunningSessionIds, queuedMessages, setMessageQueue, pinnedModels, setPinnedModels, hiddenModels, setHiddenModels, showHiddenModels, setShowHiddenModels, collapsedModelGroups, setCollapsedModelGroups, error, setError, gpuBusyPrompt, setGpuBusyPrompt, copiedId, setCopiedId, expandedThinking, setExpandedThinking, expandedTools, setExpandedTools, pinQuery, setPinQuery, pinResults, setPinResults, rightPanelTab, setRightPanelTab, workspaceFiles, setWorkspaceFiles, fileScanState, setFileScanState, fileScanRevision, setFileScanRevision, fileFilter, setFileFilter, selectedPreviewFile, setSelectedPreviewFile, selectedPreviewContent, setSelectedPreviewContent, gitDiffText, setGitDiffText, turnOutcomes, setTurnOutcomes, harnessProgress, setHarnessProgress, contextUsage, setContextUsage, contextProfile, setContextProfile, liveBrowserFrame, setLiveBrowserFrame, browserExpanded, setBrowserExpanded, chatMenuId, setChatMenuId, renamingId, setRenamingId, renamingDraft, setRenamingDraft, savedShots, setSavedShots, permissions, setPermissions, showJumpToLatest, setShowJumpToLatest, hiddenProjects, cloudProviders, setCloudProviders, autoInstallingRt, setAutoInstallingRt, rtInstallProgress, setRtInstallProgress, installedBackends, setInstalledBackends, setupChecked, setSetupChecked, onboardingDismissed, setOnboardingDismissed, nodes, selectedBackend, setSelectedBackend, openTuningModal, activeModelPath, setActiveModelPath, modelLoadProgress, setAgentStatus, defaultHarnessWorkspace, rawHarnessModel, defaultHarnessModel, sidebarOpen, rightPanelOpen, setRightPanelOpen, todosBySession, artifactsBySession, setPendingQuestion, stagingFiles, composerInputRef, workModeMenuRef, workModeButtonRef, workModeLabel, workModes, activeWorkMode, WorkModeIcon, composerPlaceholder, composerPrompt, runningTurns, discardBufferedTokens, running, isCurrentRunning, messageQueue, browserPanel, diffPanel, activePanelWidth, diffRequestId, previewRequestId, activeTurnIds, pinRequestId, refreshWorkspaceDiff, clearHarnessProgress, pendingQuestion, permissionReq, setPermissionReq, feedRef, stickToBottomRef, modelPickerRef, attachMenuRef, compactPopoverRef, wsMenuRef, permMenuRef, activeSessionIdRef, sessionRef, pausedQueues, dispatchingQueues, completedTurns, turnErrors, drafts, pendingSaves, deletedSessions, sessionSelection, sessionRefresh, showSession, registerProject, refreshSessions, refreshCloudProviders, refreshLocalModels, handleAutoInstallRuntime, dismissOnboarding, activeLocalFile, activeModelMeta, groupedPickerModels, filesPaneVisible, persistSession, togglePinModel, toggleHideModel, handleNewSession, handleSelectSession, handleRecoverSession, handleDeleteSession, handleTogglePinSession, handleStartRenameSession, handleCommitRenameSession, handleAddProject, handleRemoveProject, handlePickWorkspace, appendAttachments, handlePickAttachFiles, stageExternalFiles, handleSearchPin, togglePinFile, sendTurn, handleStop, handlePermission, answerQuestion, handleUndoToolCall, handleOpenRightTab, handlePreviewWorkspaceFile, copyText, lastUsage, usage, profile, localApiModel, cloudContext, effectiveMaxTokens, modelDefaultCompact, inheritedCompact, configuredCompactTokens, effectiveCompactTokens, compactKey, shownCompactTokens, compactPct, commitCompactThreshold, usedPct, formatTokens, contextLabel, contextLevel, contextHint, compactTokens, compactLabel, projectLabels, activeWsShort, sidebarSessions, orphanSessions, retryUserMessageRef, retryUserMessage, assistantActions, assistantCopy, assistantUndo, assistantToggleThinking, assistantToggleTool };
}

export type AgentWorkspaceState = ReturnType<typeof useAgentWorkspaceState>;
export type AgentWorkspaceCtx = AgentWorkspaceState & { headerExtras?: ReactNode };
