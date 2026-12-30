/** Agent Mode state, part 4: what the components read, derived from the other parts. */

import { useCallback, useEffect, useMemo, useRef } from "react";
import { invoke } from "../../../lib/bridge";
import { type AgentChatMessage, type AgentSession, type PendingAgentQuestion } from "../../../types/graph";
import { normWs, summarizeSession } from "../agentHelpers";
import { useAgentContextMeter } from "../useAgentContextMeter";
import type { AgentWorkspaceCore } from "./workspaceCore";
import type { AgentWorkspaceSessions } from "./workspaceSessions";
import type { AgentWorkspaceTurns } from "./workspaceTurns";
import { tr } from "../../../translations/translate.ts";

export function useAgentWorkspaceView(prev: AgentWorkspaceCore & AgentWorkspaceSessions & AgentWorkspaceTurns) {
  const {
    locale,
    t,
    rightPanelOpen,
    setRightPanelOpen,
    projects,
    sessions,
    compactDraft,
    setCompactDraft,
    wsMenuOpen,
    setWsMenuOpen,
    permMenuOpen,
    setPermMenuOpen,
    setQuestions,
    session,
    setSession,
    workModeMenuOpen,
    setWorkModeMenuOpen,
    workModeMenuRef,
    workModeButtonRef,
    runningTurns,
    runningSessionIds,
    isCurrentRunning,
    setError,
    setCopiedId,
    setExpandedThinking,
    setExpandedTools,
    rightPanelTab,
    setRightPanelTab,
    setSelectedPreviewFile,
    setSelectedPreviewContent,
    previewRequestId,
    refreshWorkspaceDiff,
    contextUsage,
    contextProfile,
    setPermissions,
    permissionReq,
    wsMenuRef,
    permMenuRef,
    activeSessionIdRef,
    sessionRef,
    showSession,
    persistSession,
    sendTurn,
  } = prev;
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

  /** Undoes several edits, newest first; stops at the first that cannot be undone. */
  const undoEdits = async (edits: { messageId: string; callId: string }[]) => {
    const id = session.id;
    try {
      for (const edit of edits) {
        const updated = await invoke<AgentSession>("undo_agent_tool_call", { sessionId: id, ...edit });
        if (activeSessionIdRef.current === updated.id) showSession(updated);
      }
    } catch (err) {
      if (activeSessionIdRef.current === id) setError(String(err));
    }
    if (activeSessionIdRef.current === id) await refreshWorkspaceDiff(id, session.workspace);
  };

  const handleOpenRightTab = async (tab: "files" | "diff" | "browser" | "terminals") => {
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
      if (current()) setSelectedPreviewContent(`${tr(locale, "Error reading file")}: ${String(err)}`);
    }
  };

  const openFile = (path: string) => {
    setRightPanelOpen(true);
    setRightPanelTab("files");
    void handlePreviewWorkspaceFile(path);
  };

  const copyText = async (id: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedId(id);
      setTimeout(() => setCopiedId((current) => current === id ? null : current), 1500);
    } catch { setCopiedId(null); }
  };

  const {
    lastUsage,
    usage,
    profile,
    localApiModel,
    cloudContext,
    effectiveMaxTokens,
    modelDefaultCompact,
    inheritedCompact,
    configuredCompactTokens,
    effectiveCompactTokens,
    compactKey,
    shownCompactTokens,
    compactPct,
    commitCompactThreshold,
    usedPct,
    poolChats,
    poolUsedTokens,
    poolPct,
    formatTokens,
    contextLabel,
    contextLevel,
    contextHint,
    compactTokens,
    compactLabel,
  } = useAgentContextMeter({
    session,
    contextUsage,
    contextProfile,
    isCurrentRunning,
    runningSessionIds,
    compactDraft,
    setCompactDraft,
    sessionRef,
    runningTurns,
    persistSession,
    locale,
  });
  useEffect(() => {
    if (!wsMenuOpen) return;
    const onDown = (e: MouseEvent) => {
      if (wsMenuRef.current && !wsMenuRef.current.contains(e.target as Node)) {
        setWsMenuOpen(false);
      }
    };
    window.addEventListener("mousedown", onDown);
    return () => window.removeEventListener("mousedown", onDown);
  }, [wsMenuOpen, setWsMenuOpen, wsMenuRef]);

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
  }, [workModeMenuOpen, setWorkModeMenuOpen, workModeButtonRef, workModeMenuRef]);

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
  }, [permMenuOpen, permMenuRef, setPermMenuOpen]);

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
  }, [sessions, runningSessionIds, runningTurns]);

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
  }, [sessionRef]);
  const assistantActions = useRef({ copyText, handleUndoToolCall, openFile });
  assistantActions.current = { copyText, handleUndoToolCall, openFile };
  const assistantCopy = useCallback((id: string, content: string) => { void assistantActions.current.copyText(id, content); }, []);
  const assistantUndo = useCallback((id: string, callId: string) => { void assistantActions.current.handleUndoToolCall(id, callId); }, []);
  const fileOpener = useMemo(() => (session.workspace && session.workspace !== "."
    ? { workspace: session.workspace, open: (path: string) => assistantActions.current.openFile(path) } : null), [session.workspace]);
  const assistantToggleThinking = useCallback((id: string, next: boolean) => setExpandedThinking(p => ({ ...p, [id]: next })), [setExpandedThinking]);
  const assistantToggleTool = useCallback((id: string, next: boolean) => setExpandedTools(p => ({ ...p, [id]: next })), [setExpandedTools]);
  return {
    handlePermission,
    answerQuestion,
    handleUndoToolCall,
    undoEdits,
    fileOpener,
    handleOpenRightTab,
    handlePreviewWorkspaceFile,
    copyText,
    lastUsage,
    usage,
    profile,
    localApiModel,
    cloudContext,
    effectiveMaxTokens,
    modelDefaultCompact,
    inheritedCompact,
    configuredCompactTokens,
    effectiveCompactTokens,
    compactKey,
    shownCompactTokens,
    compactPct,
    commitCompactThreshold,
    usedPct,
    poolChats,
    poolUsedTokens,
    poolPct,
    formatTokens,
    contextLabel,
    contextLevel,
    contextHint,
    compactTokens,
    compactLabel,
    projectLabels,
    activeWsShort,
    sidebarSessions,
    orphanSessions,
    retryUserMessageRef,
    retryUserMessage,
    assistantActions,
    assistantCopy,
    assistantUndo,
    assistantToggleThinking,
    assistantToggleTool,
  };
}

export type AgentWorkspaceView = ReturnType<typeof useAgentWorkspaceView>;
