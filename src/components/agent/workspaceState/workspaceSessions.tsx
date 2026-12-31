// Saved conversations, active turns and project files.

import { useAgentModelGroups } from "../../useAgentModelGroups";
import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "../../../lib/bridge";
import { listen } from "../../../lib/bridge";
import { isAuxiliaryModel, isCloudModelPath, parseGgufMetadata, parseWorkflowJson, type AgentSession, type AgentSessionSummary, type HardwareProfile, type LocalModelFile, type ModelTuningProfile, type RewindResult, type RuntimeBackendKind, type RuntimeDownloadEvent, type RuntimeStatusSnapshot, type SkillSummary } from "../../../types/graph";
import type { FromMessage } from "../../AgentUserMessage";
import { saveAgentAuxMap, makeSessionId, normWs, displaySessionTitle, saveStoredProjects, summarizeSession } from "../agentHelpers";
import { useAgentEventStream } from "../useAgentEventStream";
import type { AgentWorkspaceCore } from "./workspaceCore";
import { useGraphStore } from "../../../store/useGraphStore";
import { tr } from "../../../translations/translate.ts";

/** Loors's own folders inside a project: .work holds a workflow's scratch runs, .loors its state. */
const LOORS_PROJECT_FOLDERS = new Set([".work", ".loors"]);

/**
 * Files that should not be offered for browsing or pinning: Loors's own folders and real `.env`
 * files, whose secrets must not end up in a model's context by one stray click. `.env.example`-style
 * templates stay. Other hidden files and folders are shown, so nothing left in a project is invisible.
 */
function isHiddenProjectFile(rel: string): boolean {
  const parts = rel.split(/[\\/]/);
  if (parts.slice(0, -1).some((part) => LOORS_PROJECT_FOLDERS.has(part))) return true;
  const name = parts[parts.length - 1] ?? "";
  return /^\.env(\..+)?$/i.test(name) && !/\.(example|sample|template)$/i.test(name);
}

export function useAgentWorkspaceSessions(prev: AgentWorkspaceCore) {
  const {
    locale,
    selectedBackend,
    setSelectedBackend,
    activeModelPath,
    defaultHarnessWorkspace,
    defaultHarnessModel,
    rightPanelOpen,
    setRightPanelOpen,
    setRightPanelTab,
    setProjects,
    sessions,
    setSessions,
    localModels,
    setLocalModels,
    localModelsScanned,
    setLocalModelsScanned,
    modelPickerOpen,
    setModelPickerOpen,
    modelPickerQuery,
    setInput,
    setPendingAttachments,
    attachMenuOpen,
    setAttachMenuOpen,
    compactPopoverOpen,
    setCompactPopoverOpen,
    setTodoItems,
    todosBySession,
    artifactsBySession,
    setQuestions,
    setPendingQuestion,
    setSelectedQuestionOpts,
    setCustomQuestionAnswer,
    setActiveArtifact,
    setArtifactExpanded,
    setConfirmRemoveProj,
    setStagingBySession,
    setSkills,
    session,
    setSession,
    runningTurns,
    discardBufferedTokens,
    setMessageQueue,
    setError,
    pinQuery,
    setPinQuery,
    setPinResults,
    rightPanelTab,
    setWorkspaceFiles,
    setFileScanState,
    fileScanRevision,
    fileFilter,
    setSelectedPreviewFile,
    setSelectedPreviewContent,
    activeTurnIds,
    attachTurn,
    pinRequestId,
    refreshWorkspaceDiff,
    setTurnOutcomes,
    setHarnessProgress,
    clearHarnessProgress,
    setWorkers,
    settleWorkers,
    setContextUsage,
    setContextProfile,
    setLiveBrowserFrame,
    chatMenuId,
    setChatMenuId,
    setRenamingId,
    renamingDraft,
    setRenamingDraft,
    setSavedShots,
    setPermissions,
    setPermissionReq,
    modelPickerRef,
    attachMenuRef,
    compactPopoverRef,
    activeSessionIdRef,
    sessionRef,
    pausedQueues,
    completedTurns,
    turnErrors,
    drafts,
    pendingSaves,
    deletedSessions,
    sessionSelection,
    hiddenProjects,
    showSession,
    registerProject,
    refreshSessions,
    autoInstallingRt,
    setAutoInstallingRt,
    setRtInstallProgress,
    refreshCloudProviders,
  } = prev;
  /** What to tell about the last time the user went back; only until the conversation goes on. */
  const [rewindNotes, setRewindNotes] = useState<{ sessionId: string; messages: number } & Pick<RewindResult, "kept" | "commands"> | null>(null);
  const refreshLocalModels = useCallback(() => {
    invoke<LocalModelFile[]>("scan_local_models")
      .then((list) => {
        const mainModels = list.filter(
          (m) => !isAuxiliaryModel(m)
        );
        setLocalModels(mainModels);
        setLocalModelsScanned(true);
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
  }, [activeModelPath, defaultHarnessModel, runningTurns, setLocalModels, setLocalModelsScanned, setSession]);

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
      setAutoBackend(snap.auto_backend ?? null);
      setSelectedBackend(targetBackend);
    } catch (err) {
      setError(
        typeof err === "string"
          ? err
           : (tr(locale, "Could not install llama.cpp automatically."))
      );
    } finally {
      if (unlisten) unlisten();
      setAutoInstallingRt(false);
    }
  }, [autoInstallingRt, setSelectedBackend, locale, setAutoInstallingRt, setError, setRtInstallProgress]);

  const [installedBackends, setInstalledBackends] = useState<RuntimeBackendKind[]>([]);
  /** What "Auto" runs on, as the backend picks it. */
  const [autoBackend, setAutoBackend] = useState<RuntimeBackendKind | null>(null);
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
        setAutoBackend(snap.auto_backend ?? null);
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
  }, [session.modelPath, setContextProfile]);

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
  }, [modelPickerOpen, refreshLocalModels, modelPickerRef, setModelPickerOpen]);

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
  // eslint-disable-next-line react-hooks/exhaustive-deps -- searches once when the menu opens; typing runs its own search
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
  }, [compactPopoverOpen, compactPopoverRef, setCompactPopoverOpen]);

  const activeLocalFile = useMemo(
    () => localModels.find((m) => m.path === session.modelPath) ?? null,
    [localModels, session.modelPath]
  );

  // A saved local model whose file no longer exists is not an active model.
  const activeModelMissing = Boolean(
    session.modelPath && !isCloudModelPath(session.modelPath) && localModelsScanned && !activeLocalFile
  );
  const activeModelMeta = useMemo(
    () =>
      session.modelPath && !activeModelMissing
        ? parseGgufMetadata(
            session.modelPath,
            activeLocalFile ? activeLocalFile.size_mb * 1024 * 1024 : undefined,
            activeLocalFile?.architecture
          )
        : null,
    [session.modelPath, activeLocalFile, activeModelMissing]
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
  }, [session.workspace, sessionRef, setSelectedPreviewContent, setSelectedPreviewFile, setSkills, setWorkspaceFiles]);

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
          setWorkspaceFiles(files.filter((file) => !isHiddenProjectFile(file)));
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
  }, [session.workspace, fileFilter, filesPaneVisible, fileScanRevision, sessionRef, setFileScanState, setWorkspaceFiles]);

  useAgentEventStream({
    runningTurns,
    discardBufferedTokens,
    activeTurnIds,
    attachTurn,
    activeSessionIdRef,
    sessionRef,
    todosBySession,
    artifactsBySession,
    showSession,
    setPermissionReq,
    setPendingQuestion,
    clearHarnessProgress,
    setWorkers,
    settleWorkers,
    refreshWorkspaceDiff,
    setHarnessProgress,
    setContextUsage,
    setSelectedQuestionOpts,
    setCustomQuestionAnswer,
    setTurnOutcomes,
    setMessageQueue,
    setPermissions,
    setQuestions,
    setTodoItems,
    setActiveArtifact,
    setArtifactExpanded,
    setSavedShots,
    setLiveBrowserFrame,
    showBrowserPanel: () => {
      setRightPanelOpen(true);
      setRightPanelTab("browser");
    },
  });

  // Serialize full-session writes per ID. Each queued edit inherits the
  // revision returned by the previous write, never a revision from another chat.
  const persistSession = useCallback(async (next: AgentSession): Promise<boolean> => {
    const id = next.id;
    if (runningTurns.current.has(id) || deletedSessions.current.has(id)) {
      if (activeSessionIdRef.current === id) setError(tr(locale, "Wait for the response to finish before saving changes."));
      return false;
    }
    // A chat with no messages is only a draft: keep it in memory so changing
    // its settings does not leave an empty conversation in the sidebar. The
    // first turn persists it with these settings.
    if (next.messages.length === 0 && !pendingSaves.current.has(id) && !sessions.some((s) => s.id === id)) {
      if (activeSessionIdRef.current === id) {
        sessionRef.current = next;
        setSession(next);
      }
      return true;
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
  }, [locale, refreshSessions, activeSessionIdRef, completedTurns, deletedSessions, pendingSaves, runningTurns, sessionRef, sessions, setError, setSession]);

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
        ? tr(locale, "New session")
        : tr(locale, "New chat"),
      workspace: ws,
      modelPath: session.modelPath || localModels[0]?.path || "",
      permissionMode: session.permissionMode,
      useRag: session.useRag,
      compactAtTokens: session.compactAtTokens ?? 0,
      agentLimits: session.agentLimits,
      helperModel: session.helperModel,
      attempts: session.attempts,
      // A command is that of its project; "off" is a choice of the person.
      finalCheck: ws === session.workspace || session.finalCheck === "off" ? session.finalCheck : undefined,
      formatEdits: session.formatEdits,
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
          ? (tr(locale, "Damaged history. Open the conversation menu to recover its backup."))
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

  /** Shows what going back, bringing back or forking gave, with its message ready to be written again. */
  const showRewind = (result: RewindResult) => {
    const { session: next, text, attachments, kept, commands } = result;
    setSessions((prev) => [summarizeSession(next), ...prev.filter((summary) => summary.id !== next.id)]);
    if (text || attachments.length > 0) {
      const typed = drafts.current.get(next.id);
      const draft = {
        text: typed?.text.trim() && typed.text.trim() !== text ? `${text}\n\n${typed.text}` : text,
        attachments: [...new Set([...attachments, ...(typed?.attachments ?? [])])],
      };
      drafts.current.set(next.id, draft);
      if (activeSessionIdRef.current === next.id) {
        setInput(draft.text);
        setPendingAttachments(draft.attachments);
      }
    }
    setRewindNotes({ sessionId: next.id, messages: next.messages.length, kept, commands });
    showSession(next);
    setError(null);
  };

  /** Goes back to a message or forks the conversation at it; without a message, forks all of it. */
  const goFromMessage = async (where: FromMessage, id: string, messageId?: string) => {
    setChatMenuId(null);
    if (runningTurns.current.has(id)) return;
    try {
      await pendingSaves.current.get(id);
      const result = where === "fork"
        ? await invoke<RewindResult>("fork_agent_session", { id, messageId: messageId ?? null })
        : await invoke<RewindResult>("rewind_agent_session", { id, messageId, undoFiles: where === "files" });
      if (activeSessionIdRef.current !== id && where !== "fork") return;
      showRewind(result);
      if (where === "files") void refreshWorkspaceDiff(result.session.id, result.session.workspace);
    } catch (err) {
      if (activeSessionIdRef.current === id) setError(String(err));
    }
  };

  const bringBack = async () => {
    const id = activeSessionIdRef.current;
    if (runningTurns.current.has(id)) return;
    try {
      await pendingSaves.current.get(id);
      const result = await invoke<RewindResult>("restore_rewound_session", { id });
      if (activeSessionIdRef.current !== id) return;
      // The message is in the conversation again, so its copy leaves the composer.
      const again = sessionRef.current.rewound?.messages[0]?.content.trim();
      if (again && (drafts.current.get(id)?.text ?? "").trim() === again) {
        drafts.current.delete(id);
        setInput("");
        setPendingAttachments([]);
      }
      showRewind(result);
      void refreshWorkspaceDiff(id, result.session.workspace);
    } catch (err) {
      if (activeSessionIdRef.current === id) setError(String(err));
    }
  };

  // Opens the conversation in the Studio as a new workflow, which is not saved yet.
  const handleSessionAsWorkflow = async (id: string) => {
    setChatMenuId(null);
    try {
      const { workflow, leftOut } = await invoke<{ workflow: unknown; leftOut: string[] }>("agent_session_as_workflow", { id });
      const { importWorkflow, setAppMode } = useGraphStore.getState();
      importWorkflow(parseWorkflowJson(JSON.stringify(workflow)), null, { dirty: true });
      setAppMode("harness");
      const notes = [tr(locale, "This is a first version made from the conversation. Look at the task, the instructions and the tools before you run it: nobody will be asked before each action.")];
      if (leftOut.includes("check")) notes.push(tr(locale, "No check passed in the conversation, so the workflow has none; add a command that proves the result."));
      if (leftOut.includes("mcp_servers")) notes.push(tr(locale, "The MCP servers it used are not included."));
      if (leftOut.includes("attached_files")) notes.push(tr(locale, "The files attached to it are not included."));
      window.dispatchEvent(new CustomEvent("loors:studio-notice", { detail: notes.join(" ") }));
    } catch (err) {
      setError(String(err));
    }
  };

  // Deletes one stored conversation and drops all its in-memory state.
  // Returns false when it cannot be deleted right now (running or saving).
  const deleteSessionById = async (id: string): Promise<boolean> => {
    if (runningTurns.current.has(id) || pendingSaves.current.has(id)) return false;
    await invoke("delete_agent_session", { id });
    deletedSessions.current.add(id);
    setSessions((prev) => prev.filter((summary) => summary.id !== id));
    setMessageQueue((prev) => prev.filter((message) => message.sessionId !== id));
    completedTurns.current.delete(id);
    pausedQueues.current.delete(id);
    turnErrors.current.delete(id);
    drafts.current.delete(id);
    todosBySession.current.delete(id); saveAgentAuxMap("loors_agent_todos_v1", todosBySession.current);
    artifactsBySession.current.delete(id); saveAgentAuxMap("loors_agent_artifacts_v1", artifactsBySession.current);
    return true;
  };

  const handleDeleteSession = async (e: React.MouseEvent, id: string) => {
    e.stopPropagation();
    try {
      if (!(await deleteSessionById(id))) return;
      refreshSessions();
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
  }, [chatMenuId, setChatMenuId]);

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

  const handleRemoveProject = async (e: React.MouseEvent, projPath: string) => {
    e.stopPropagation();
    const key = normWs(projPath);
    // Removing a project also deletes its conversations.
    const doomed = sessions.filter((s) => normWs(s.workspace ?? "") === key).map((s) => s.id);
    let activeDeleted = false;
    for (const id of doomed) {
      try {
        if (await deleteSessionById(id) && activeSessionIdRef.current === id) activeDeleted = true;
      } catch (err) {
        setError(String(err));
      }
    }
    refreshSessions();
    if (activeDeleted || normWs(sessionRef.current.workspace ?? "") === key) {
      handleNewSession("");
    }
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

  const findProjectFiles = async (query: string): Promise<string[]> => {
    // A chat with no project has no files of its own. The engine reads "." as the app's current
    // folder (src-tauri in development), which is somebody else's project, so do not ask it.
    if (!session.workspace || session.workspace === ".") return [];
    const matches = await invoke<string[]>("find_workspace_files", { workspace: session.workspace, query });
    return matches.filter((file) => !isHiddenProjectFile(file));
  };

  const handleSearchPin = async (q: string) => {
    setPinQuery(q);
    const request = ++pinRequestId.current;
    const current = () => request === pinRequestId.current;
    try {
      const matches = await findProjectFiles(q);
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
  return {
    refreshLocalModels,
    handleAutoInstallRuntime,
    installedBackends,
    setInstalledBackends,
    autoBackend,
    setupChecked,
    setSetupChecked,
    onboardingDismissed,
    setOnboardingDismissed,
    dismissOnboarding,
    activeLocalFile,
    activeModelMeta,
    groupedPickerModels,
    filesPaneVisible,
    persistSession,
    handleNewSession,
    handleSelectSession,
    handleRecoverSession,
    goFromMessage,
    bringBack,
    rewindNotes,
    handleSessionAsWorkflow,
    handleDeleteSession,
    handleTogglePinSession,
    handleStartRenameSession,
    handleCommitRenameSession,
    handleAddProject,
    handleRemoveProject,
    handlePickWorkspace,
    appendAttachments,
    handlePickAttachFiles,
    stageExternalFiles,
    handleSearchPin,
    findProjectFiles,
    togglePinFile,
  };
}

export type AgentWorkspaceSessions = ReturnType<typeof useAgentWorkspaceSessions>;
