/** The conversations: opening, saving, renaming, deleting, and the project each one belongs to. */

import { useCallback, useEffect } from "react";
import { invoke } from "../../../lib/bridge";
import { tr } from "../../../translations/translate.ts";
import { type AgentSession, type AgentSessionSummary } from "../../../types/graph";
import { saveAgentAuxMap, makeSessionId, normWs, displaySessionTitle, saveStoredProjects } from "../agentHelpers";
import { useAgentEventStream } from "../useAgentEventStream";
import { useCloseOnOutsideClick } from "../../../lib/useCloseOnOutsideClick";
import type { AgentWorkspaceCore } from "./workspaceCore";
import type { AgentWorkspaceModels } from "./workspaceModels";

export function useAgentWorkspaceSessions(prev: AgentWorkspaceCore & Pick<AgentWorkspaceModels, "refreshLocalModels">) {
  const {
    locale,
    defaultHarnessWorkspace,
    setRightPanelOpen,
    setRightPanelTab,
    setProjects,
    sessions,
    setSessions,
    localModels,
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
    session,
    setSession,
    runningTurns,
    discardBufferedTokens,
    setMessageQueue,
    setError,
    activeTurnIds,
    attachTurn,
    refreshWorkspaceDiff,
    setTurnOutcomes,
    setHarnessProgress,
    clearHarnessProgress,
    setContextUsage,
    setLiveBrowserFrame,
    chatMenuId,
    setChatMenuId,
    setRenamingId,
    renamingDraft,
    setRenamingDraft,
    setSavedShots,
    setPermissions,
    setPermissionReq,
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
    refreshCloudProviders,
    refreshLocalModels,
  } = prev;
  useCloseOnOutsideClick(compactPopoverOpen, compactPopoverRef, setCompactPopoverOpen);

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

  useEffect(() => {
    if (defaultHarnessWorkspace && defaultHarnessWorkspace !== ".") {
      registerProject(defaultHarnessWorkspace);
    }
  }, [defaultHarnessWorkspace, registerProject]);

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

  return {
    persistSession,
    handleNewSession,
    handleSelectSession,
    handleRecoverSession,
    handleDeleteSession,
    handleTogglePinSession,
    handleStartRenameSession,
    handleCommitRenameSession,
    handleAddProject,
    handleRemoveProject,
    handlePickWorkspace,
  };
}

export type AgentWorkspaceSessions = ReturnType<typeof useAgentWorkspaceSessions>;
