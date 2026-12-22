import { useCallback, useEffect, useRef, useState } from "react";
import { Bot, ListChecks, MessageSquare } from "lucide-react";
import { invoke } from "../../../lib/bridge";
import { useGraphStore } from "../../../store/useGraphStore";
import { useI18n } from "../../../i18n";
import { type QueuedMessageItem } from "../../ChatActivity";
import { type AgentArtifactPreview, type AgentChatEvent, type AgentSession, type AgentSessionSummary, type AgentTodoItem, type PendingAgentQuestion, type BrowserFrameEvent, type CloudProviderConfig, type LocalModelFile, type ModelTuningProfile, type RuntimeDownloadEvent, type SkillSummary } from "../../../types/graph";
import { loadAgentAuxMap, makeSessionId, normWs, loadStoredProjects, saveStoredProjects } from "../agentHelpers";
import { type PermissionRequest } from "../useAgentEventStream";
import { useModelShortlist, usePanelWidths } from "../useAgentWorkspaceLayout";

export function useAgentWorkspaceCore() {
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
  const {
    sidebarWidth,
    setSidebarWidth,
    rightPanelWidth,
    setRightPanelWidth,
    diffPanelWidth,
    setDiffPanelWidth,
    browserPanelWidth,
    setBrowserPanelWidth,
  } = usePanelWidths();

  const [projects, setProjects] = useState<string[]>(() => loadStoredProjects());
  const [collapsedProjects, setCollapsedProjects] = useState<Record<string, boolean>>({});
  const [sessions, setSessions] = useState<AgentSessionSummary[]>([]);
  const [localModels, setLocalModels] = useState<LocalModelFile[]>([]);
  const [localModelsScanned, setLocalModelsScanned] = useState(false);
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
    { id: "agent", label: locale === "es" ? "Agente" : "Agent", icon: Bot, description: locale === "es" ? "Ejecutar tareas según los permisos" : "Carry out tasks within the current permissions" },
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
  const {
    pinnedModels,
    setPinnedModels,
    hiddenModels,
    setHiddenModels,
    showHiddenModels,
    setShowHiddenModels,
    collapsedModelGroups,
    setCollapsedModelGroups,
    togglePinModel,
    toggleHideModel,
  } = useModelShortlist();
  const [error, setError] = useState<string | null>(null);
  const [gpuBusyPrompt, setGpuBusyPrompt] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [expandedThinking, setExpandedThinking] = useState<Record<string, boolean>>({});
  const [expandedTools, setExpandedTools] = useState<Record<string, boolean>>({});
  const [pinQuery, setPinQuery] = useState("");
  const [pinResults, setPinResults] = useState<string[]>([]);
  const [rightPanelTab, setRightPanelTab] = useState<"files" | "diff" | "browser" | "terminals">("files");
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
  /** Chats that finished while another one was open, until they are looked at. */
  const [unreadChats, setUnreadChats] = useState<Record<string, "unread" | "failed">>({});
  useEffect(() => {
    setUnreadChats((prev) => {
      if (!prev[session.id]) return prev;
      const next = { ...prev };
      delete next[session.id];
      return next;
    });
  }, [session.id]);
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
  return {
    locale,
    t,
    nodes,
    selectedBackend,
    setSelectedBackend,
    openTuningModal,
    activeModelPath,
    setActiveModelPath,
    modelLoadProgress,
    setAgentStatus,
    defaultHarnessWorkspace,
    rawHarnessModel,
    defaultHarnessModel,
    sidebarOpen,
    rightPanelOpen,
    setRightPanelOpen,
    sidebarWidth,
    setSidebarWidth,
    rightPanelWidth,
    setRightPanelWidth,
    diffPanelWidth,
    setDiffPanelWidth,
    browserPanelWidth,
    setBrowserPanelWidth,
    projects,
    setProjects,
    collapsedProjects,
    setCollapsedProjects,
    sessions,
    setSessions,
    localModels,
    setLocalModels,
    localModelsScanned,
    setLocalModelsScanned,
    modelPickerOpen,
    setModelPickerOpen,
    modelPickerQuery,
    setModelPickerQuery,
    pendingAttachments,
    setPendingAttachments,
    attachMenuOpen,
    setAttachMenuOpen,
    compactPopoverOpen,
    setCompactPopoverOpen,
    compactDraft,
    setCompactDraft,
    wsMenuOpen,
    setWsMenuOpen,
    permMenuOpen,
    setPermMenuOpen,
    todoItems,
    setTodoItems,
    initialTodos,
    todosBySession,
    initialArtifacts,
    artifactsBySession,
    todoCollapsed,
    setTodoCollapsed,
    questions,
    setQuestions,
    setPendingQuestion,
    selectedQuestionOpts,
    setSelectedQuestionOpts,
    customQuestionAnswer,
    setCustomQuestionAnswer,
    activeArtifact,
    setActiveArtifact,
    artifactExpanded,
    setArtifactExpanded,
    confirmRemoveProj,
    setConfirmRemoveProj,
    isDraggingOver,
    setIsDraggingOver,
    stagingBySession,
    setStagingBySession,
    skills,
    setSkills,
    session,
    setSession,
    stagingFiles,
    composerInputRef,
    input,
    setInput,
    workMode,
    setWorkMode,
    workModeMenuOpen,
    setWorkModeMenuOpen,
    workModeMenuRef,
    workModeButtonRef,
    workModeLabel,
    workModes,
    activeWorkMode,
    WorkModeIcon,
    composerPlaceholder,
    composerPrompt,
    runningTurns,
    discardBufferedTokens,
    runningSessionIds,
    setRunningSessionIds,
    running,
    isCurrentRunning,
    queuedMessages,
    setMessageQueue,
    messageQueue,
    pinnedModels,
    setPinnedModels,
    hiddenModels,
    setHiddenModels,
    showHiddenModels,
    setShowHiddenModels,
    collapsedModelGroups,
    setCollapsedModelGroups,
    togglePinModel,
    toggleHideModel,
    error,
    setError,
    gpuBusyPrompt,
    setGpuBusyPrompt,
    copiedId,
    setCopiedId,
    expandedThinking,
    setExpandedThinking,
    expandedTools,
    setExpandedTools,
    pinQuery,
    setPinQuery,
    pinResults,
    setPinResults,
    rightPanelTab,
    setRightPanelTab,
    browserPanel,
    diffPanel,
    activePanelWidth,
    workspaceFiles,
    setWorkspaceFiles,
    fileScanState,
    setFileScanState,
    fileScanRevision,
    setFileScanRevision,
    fileFilter,
    setFileFilter,
    selectedPreviewFile,
    setSelectedPreviewFile,
    selectedPreviewContent,
    setSelectedPreviewContent,
    gitDiffText,
    setGitDiffText,
    diffRequestId,
    previewRequestId,
    activeTurnIds,
    pinRequestId,
    refreshWorkspaceDiff,
    turnOutcomes,
    unreadChats,
    setUnreadChats,
    setTurnOutcomes,
    harnessProgress,
    setHarnessProgress,
    clearHarnessProgress,
    contextUsage,
    setContextUsage,
    contextProfile,
    setContextProfile,
    liveBrowserFrame,
    setLiveBrowserFrame,
    browserExpanded,
    setBrowserExpanded,
    chatMenuId,
    setChatMenuId,
    renamingId,
    setRenamingId,
    renamingDraft,
    setRenamingDraft,
    savedShots,
    setSavedShots,
    permissions,
    setPermissions,
    pendingQuestion,
    permissionReq,
    setPermissionReq,
    feedRef,
    stickToBottomRef,
    showJumpToLatest,
    setShowJumpToLatest,
    modelPickerRef,
    attachMenuRef,
    compactPopoverRef,
    wsMenuRef,
    permMenuRef,
    activeSessionIdRef,
    sessionRef,
    pausedQueues,
    dispatchingQueues,
    completedTurns,
    turnErrors,
    drafts,
    pendingSaves,
    deletedSessions,
    sessionSelection,
    sessionRefresh,
    hiddenProjects,
    showSession,
    registerProject,
    refreshSessions,
    cloudProviders,
    setCloudProviders,
    autoInstallingRt,
    setAutoInstallingRt,
    rtInstallProgress,
    setRtInstallProgress,
    refreshCloudProviders,
  };
}

export type AgentWorkspaceCore = ReturnType<typeof useAgentWorkspaceCore>;
