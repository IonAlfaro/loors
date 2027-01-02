/** Shared model selection rules for this module. */
import { selectedModelPath } from "../../../lib/modelSelection.ts";
// Shared state for the agent workspace.

import { useCallback, useRef, useState } from "react";
import { Bot, ListChecks, MessageSquare } from "lucide-react";
import { invoke } from "../../../lib/bridge";
import { useGraphStore } from "../../../store/useGraphStore";
import { useI18n } from "../../../i18n";
import { type QueuedMessageItem } from "../../ChatActivity";
import { type AgentArtifactPreview, type AgentSession, type AgentTodoItem, type AgentWorker, type BrowserFrameEvent, type CloudProviderConfig, type LocalModelFile, type RuntimeDownloadEvent, type SkillSummary } from "../../../types/graph";
import { loadAgentAuxMap, makeSessionId, loadStoredProjects } from "../agentHelpers";
import { type AttachTurn } from "../useAgentEventStream";
import { useModelShortlist, usePanelWidths } from "../useAgentWorkspaceLayout";
import { tr } from "../../../translations/translate.ts";
import { useProjectList } from "./useProjectList";
import { useChatSignals } from "./useChatSignals";
import { useWorkspacePanel } from "./useWorkspacePanel";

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
  const defaultHarnessModel = selectedModelPath(rawHarnessModel);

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

  const [localModels, setLocalModels] = useState<LocalModelFile[]>([]);
  const [localModelsScanned, setLocalModelsScanned] = useState(false);
  const [modelPickerOpen, setModelPickerOpen] = useState(false);
  const [modelPickerQuery, setModelPickerQuery] = useState("");
  const [pendingAttachments, setPendingAttachments] = useState<string[]>([]);
  const [attachMenuOpen, setAttachMenuOpen] = useState(false);
  const [compactPopoverOpen, setCompactPopoverOpen] = useState(false);
  const [compactDraft, setCompactDraft] = useState<{ key: string; tokens: number } | null>(null);
  const [wsMenuOpen, setWsMenuOpen] = useState(false);
  const [todoItems, setTodoItems] = useState<AgentTodoItem[]>([]);
  const [initialTodos] = useState(() => loadAgentAuxMap<AgentTodoItem[]>("loors_agent_todos_v1"));
  const todosBySession = useRef(initialTodos);
  const [initialArtifacts] = useState(() => loadAgentAuxMap<AgentArtifactPreview>("loors_agent_artifacts_v1"));
  const artifactsBySession = useRef(initialArtifacts);
  const [todoCollapsed, setTodoCollapsed] = useState(false);
  const [activeArtifact, setActiveArtifact] = useState<AgentArtifactPreview | null>(null);
  const [artifactExpanded, setArtifactExpanded] = useState(false);
  const [confirmRemoveProj, setConfirmRemoveProj] = useState<string | null>(null);
  const [isDraggingOver, setIsDraggingOver] = useState(false);
  const [stagingBySession, setStagingBySession] = useState<Record<string, number>>({});
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [session, setSession] = useState<AgentSession>(() => ({
    id: makeSessionId(),
    title: tr(locale, "New session"),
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
  const workModes = [
    { id: "chat", label: "Chat", icon: MessageSquare, description: tr(locale, "Chat without tools") },
    { id: "plan", label: "Plan", icon: ListChecks, description: tr(locale, "Inspect and prepare a plan") },
    { id: "agent", label: tr(locale, "Agent"), icon: Bot, description: tr(locale, "Carry out tasks within the current permissions") },
  ] as const;
  const composerPlaceholder = workMode === "chat" ? t("agent.composerPlaceholder")
    : workMode === "plan" ? (tr(locale, "What would you like to plan?"))
      : (tr(locale, "Describe the task…"));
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
  const activeTurnIds = useRef(new Map<string, string>());
  const attachTurn = useRef<AttachTurn>(async () => null);
  const [workers, setWorkers] = useState<Record<string, AgentWorker[]>>({});
  const settleWorkers = (id: string) => setWorkers((prev) => prev[id]
    ? { ...prev, [id]: prev[id].filter((worker) => worker.state === "finished" && worker.files) }
    : prev);
  const [liveBrowserFrame, setLiveBrowserFrame] = useState<BrowserFrameEvent | null>(null);
  const [browserExpanded, setBrowserExpanded] = useState(false);
  const [chatMenuId, setChatMenuId] = useState<string | null>(null);
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renamingDraft, setRenamingDraft] = useState("");
  const [savedShots, setSavedShots] = useState<Record<string, string>>({});
  const feedRef = useRef<HTMLDivElement>(null);
  const stickToBottomRef = useRef(true);
  const [showJumpToLatest, setShowJumpToLatest] = useState(false);
  const modelPickerRef = useRef<HTMLDivElement>(null);
  const attachMenuRef = useRef<HTMLDivElement>(null);
  const compactPopoverRef = useRef<HTMLDivElement>(null);
  const wsMenuRef = useRef<HTMLDivElement>(null);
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
  const {
    projects, setProjects, collapsedProjects, setCollapsedProjects, sessions, setSessions,
    hiddenProjects, registerProject, refreshSessions, sessionRefresh,
  } = useProjectList({ setError });
  const {
    unreadChats, setUnreadChats, turnOutcomes, setTurnOutcomes, harnessProgress,
    setHarnessProgress, clearHarnessProgress, contextUsage, setContextUsage,
    contextProfile, setContextProfile, questions, setQuestions, setPendingQuestion,
    selectedQuestionOpts, setSelectedQuestionOpts, customQuestionAnswer,
    setCustomQuestionAnswer, permissions, setPermissions, pendingQuestion,
    permissionReq, setPermissionReq,
  } = useChatSignals({ session, activeSessionIdRef });
  const {
    pinQuery, setPinQuery, pinResults, setPinResults, rightPanelTab, setRightPanelTab,
    browserPanel, diffPanel, activePanelWidth, workspaceFiles, setWorkspaceFiles,
    fileScanState, setFileScanState, fileScanRevision, setFileScanRevision,
    fileFilter, setFileFilter, selectedPreviewFile, setSelectedPreviewFile,
    selectedPreviewContent, setSelectedPreviewContent, gitDiffText, setGitDiffText,
    diffRequestId, previewRequestId, pinRequestId, refreshWorkspaceDiff,
  } = useWorkspacePanel({
    rightPanelWidth, diffPanelWidth, browserPanelWidth, activeSessionIdRef, sessionRef,
  });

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
    workModes,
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
    attachTurn,
    pinRequestId,
    refreshWorkspaceDiff,
    turnOutcomes,
    unreadChats,
    setUnreadChats,
    setTurnOutcomes,
    harnessProgress,
    setHarnessProgress,
    clearHarnessProgress,
    workers,
    setWorkers,
    settleWorkers,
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
