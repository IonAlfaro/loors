/** Agent Mode state, part 3: sending, queueing and stopping turns. */

import { startTurnClock, stopTurnClock } from "../turnClock";
import { useEffect, useRef } from "react";
import { ignoreFailure, invoke, isTauriDesktop, listen } from "../../../lib/bridge";
import { type QueuedMessageItem } from "../../ChatActivity";
import { type AgentChatMessage, type AgentSession } from "../../../types/graph";
import { makeSessionId, summarizeSession } from "../agentHelpers";
import { BG_NOTICE_MARKER, MAX_BG_WAKE_UPS, useBackgroundTasks } from "../backgroundTasks";
import type { AgentWorkspaceCore } from "./workspaceCore";
import type { AgentWorkspaceFiles } from "./workspaceFiles";
import type { AgentWorkspaceModels } from "./workspaceModels";
import type { AgentWorkspaceSessions } from "./workspaceSessions";
import { tr } from "../../../translations/translate.ts";

export function useAgentWorkspaceTurns(prev: AgentWorkspaceCore & AgentWorkspaceModels & AgentWorkspaceSessions & AgentWorkspaceFiles) {
  const {
    locale,
    selectedBackend,
    setAgentStatus,
    setSessions,
    setModelPickerOpen,
    pendingAttachments,
    setPendingAttachments,
    setPendingQuestion,
    setInput,
    runningTurns,
    discardBufferedTokens,
    runningSessionIds,
    setRunningSessionIds,
    queuedMessages,
    setMessageQueue,
    setError,
    setGpuBusyPrompt,
    activeTurnIds,
    attachTurn,
    setTurnOutcomes,
    setUnreadChats,
    clearHarnessProgress,
    setPermissionReq,
    stickToBottomRef,
    activeSessionIdRef,
    sessionRef,
    pausedQueues,
    dispatchingQueues,
    completedTurns,
    turnErrors,
    drafts,
    pendingSaves,
    deletedSessions,
    showSession,
    registerProject,
    refreshSessions,
  } = prev;
  const wakeUps = useRef(new Map<string, number>());
  /** Chats whose composer is waiting for a save before sending: pressing Enter again sends nothing. */
  const waitingToSend = useRef(new Set<string>());
  /** Whether a turn found running was already opened: only once, on arriving. */
  const openedRunning = useRef(false);

  /**
   * How a turn that this page is not waiting for ends. The server goes on with it when the
   * connection drops, so `lost`, what broke the wait, only counts if it does not know the turn.
   */
  const turnResult = async (id: string, turnId: string, lost?: unknown): Promise<AgentSession> => {
    if (isTauriDesktop()) throw lost;
    for (let failures = 0; ;) {
      let answer: { running?: boolean; error?: string; session?: AgentSession } | null;
      try {
        answer = await invoke("wait_agent_turn", { sessionId: id, turnId });
        failures = 0;
      } catch (error) {
        // About a minute without the server.
        if (++failures > 24) throw lost ?? error;
        await new Promise((resolve) => setTimeout(resolve, 2500));
        continue;
      }
      if (!answer) throw lost ?? new Error("The turn stopped unexpectedly.");
      if (answer.error) throw new Error(answer.error);
      if (answer.session) return answer.session;
    }
  };

  const acceptResult = (id: string, updated: AgentSession) => {
    discardBufferedTokens.current(id);
    completedTurns.current.set(id, updated);
    // A paused isolated turn requires explicit user continuation: do not drain the
    // rest of the queue until the user resumes.
    if ((updated.executionCheckpoint as { awaitingApproval?: boolean } | null)?.awaitingApproval === true ||
        updated.messages[updated.messages.length - 1]?.toolCalls?.some(call => call.status === "pending_review")) {
      pausedQueues.current.add(id);
    }
    setSessions((prev) => [summarizeSession(updated), ...prev.filter((summary) => summary.id !== id)]);
    if (activeSessionIdRef.current === id) showSession(updated);
  };

  const settleTurn = (id: string) => {
    // Messages for the agent that it never read become the next turn; those it read are
    // already in the conversation.
    const delivered = new Set((completedTurns.current.get(id)?.messages ?? []).map((m) => m.id));
    setMessageQueue((prev) => prev
      .filter((item) => !(item.sessionId === id && item.steering && delivered.has(item.id)))
      .map((item) => item.sessionId === id && item.steering ? { ...item, steering: undefined } : item));
    discardBufferedTokens.current(id);
    activeTurnIds.current.delete(id);
    stopTurnClock(id);
    if (activeSessionIdRef.current !== id) {
      setUnreadChats((prev) => ({ ...prev, [id]: turnErrors.current.has(id) ? "failed" : "unread" }));
    }
    runningTurns.current.delete(id);
    clearHarnessProgress(id);
    setRunningSessionIds([...runningTurns.current.keys()]);
    const otherTurn = runningTurns.current.values().next().value;
    setAgentStatus(Boolean(otherTurn), otherTurn?.title ?? null);
    setPermissionReq(null, id);
    setPendingQuestion(null, id);
    refreshSessions();
  };

  /** Shows and follows a turn that was running before this page was opened. */
  const followTurn = async (id: string, turnId: string) => {
    activeTurnIds.current.set(id, turnId);
    const turn = await attachTurn.current(id, turnId).catch(() => null);
    if (!turn) {
      if (activeTurnIds.current.get(id) === turnId) activeTurnIds.current.delete(id);
      refreshSessions();
      return;
    }
    startTurnClock(id, turn.elapsedMs);
    setRunningSessionIds([...runningTurns.current.keys()]);
    setAgentStatus(true, turn.session.title);
    if (!openedRunning.current && activeSessionIdRef.current !== id && sessionRef.current.messages.length === 0) {
      showSession(runningTurns.current.get(id) ?? turn.session);
      stickToBottomRef.current = true;
    }
    openedRunning.current = true;
    try {
      acceptResult(id, await turnResult(id, turnId));
    } catch (err) {
      const persisted = await invoke<AgentSession>("load_agent_session", { id }).catch(() => turn.session);
      discardBufferedTokens.current(id);
      pausedQueues.current.add(id);
      completedTurns.current.set(id, persisted);
      turnErrors.current.set(id, String(err));
      if (activeSessionIdRef.current === id) {
        showSession(persisted);
        setError(String(err));
      }
    } finally {
      settleTurn(id);
    }
  };

  const resumeTurns = async () => {
    const turns = await invoke<{ sessionId: string; turnId: string | null }[]>("list_agent_turns");
    await Promise.all(turns.map(async ({ sessionId, turnId }) => {
      if (!turnId || deletedSessions.current.has(sessionId)) return;
      const known = activeTurnIds.current.get(sessionId);
      // One of this page's: what was missed is shown again.
      if (known === turnId) await attachTurn.current(sessionId, turnId);
      else if (!known) await followTurn(sessionId, turnId);
    }));
  };
  const resumeLatest = useRef(resumeTurns);
  useEffect(() => { resumeLatest.current = resumeTurns; });
  // On opening the web panel, and each time its connection to the server opens or loses events:
  // this view may load before or after the first one.
  useEffect(() => {
    if (isTauriDesktop()) return;
    let closed = false;
    const resume = () => {
      if (!closed) void resumeLatest.current().catch(ignoreFailure("looking for running turns"));
    };
    resume();
    const unlisten: (() => void)[] = [];
    for (const event of ["loors://events-connected", "loors://events-missed"]) {
      listen(event, resume)
        .then((fn) => { if (closed) fn(); else unlisten.push(fn); })
        .catch(ignoreFailure("connection listener"));
    }
    return () => { closed = true; unlisten.forEach((fn) => fn()); };
  }, []);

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
    if (!trimmed.startsWith(BG_NOTICE_MARKER)) wakeUps.current.delete(id);
    const pending = pendingSaves.current.get(id);
    if (pending) {
      const fromComposer = !explicitAttachments;
      if (fromComposer) {
        if (waitingToSend.current.has(id)) return;
        waitingToSend.current.add(id);
      }
      try {
        curSession = await pending;
        // A newer save may have been queued while awaiting the first one.
        while (pendingSaves.current.has(id) && pendingSaves.current.get(id) !== pending) {
          const latest = pendingSaves.current.get(id)!;
          curSession = await latest;
          if (pendingSaves.current.get(id) === latest) break;
        }
      } catch {
        return;
      } finally {
        if (fromComposer) waitingToSend.current.delete(id);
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
      // Plain text reaches the running agent at its next step; attachments and commands
      // (/plan, /approve…) wait for a turn of their own.
      const steering = attachmentsToSend.length === 0 && !trimmed.startsWith("/");
      const itemId = `u-${makeSessionId()}`;
      setMessageQueue((prev) => [
        ...prev,
        {
          id: itemId,
          text: trimmed,
          attachments: attachmentsToSend.length > 0 ? [...attachmentsToSend] : undefined,
          sessionId: id,
          steering: steering || undefined,
        },
      ]);
      if (!explicitAttachments) {
        setInput("");
        setPendingAttachments([]);
      }
      if (steering) {
        const accepted = await invoke<boolean>("steer_agent_turn", { sessionId: id, messageId: itemId, text: trimmed })
          .catch(() => false);
        // The turn was ending: keep it as an ordinary queued message.
        if (!accepted) setMessageQueue((prev) => prev.map((item) => item.id === itemId ? { ...item, steering: undefined } : item));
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
      attachmentsToSend[0]?.split(/[\\/]/).pop() ?? (tr(locale, "Attachment"));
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
    startTurnClock(id);
    setUnreadChats((prev) => {
      if (!prev[id]) return prev;
      const next = { ...prev };
      delete next[id];
      return next;
    });
    runningTurns.current.set(id, nextSession);
    // The message is in the conversation now, so it leaves the queue tray right away
    // (it is put back below if the backend never accepted it).
    if (queuedItem) setMessageQueue(prev => prev.filter(item => item.id !== queuedItem.id));
    setRunningSessionIds([...runningTurns.current.keys()]);
    setAgentStatus(true, nextSession.title);
    if (id === activeSessionIdRef.current) {
      showSession(nextSession);
      stickToBottomRef.current = true;
      if (!explicitAttachments) {
        // Sent again after the memory was busy: what was typed after it stays.
        setInput((typed) => forceStopHarness && typed.startsWith(trimmed) ? typed.slice(trimmed.length).trimStart() : "");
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
      }).catch((lost) => turnResult(id, turnId, lost));
      acceptResult(id, updated);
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
      if (queuedItem && needsRetry) setMessageQueue(prev => prev.some(item => item.id === queuedItem.id) ? prev : [queuedItem, ...prev]);
      const unsent = needsRetry && !queuedItem && !retryMessage;
      const isNotice = trimmed.startsWith(BG_NOTICE_MARKER);
      if (unsent && isNotice) {
        // The user did not write it: it waits in the queue, not in their composer.
        setMessageQueue(prev => [...prev, { id: userMsg.id, text: trimmed, sessionId: id }]);
      } else if (unsent) {
        // It goes back to the composer, before anything typed there meanwhile.
        const typed = drafts.current.get(id);
        if (!typed) {
          drafts.current.set(id, { text: trimmed, attachments: attachmentsToSend });
        } else if (!explicitAttachments) {
          drafts.current.set(id, {
            text: typed.text.trim() && typed.text.trim() !== trimmed ? `${trimmed}\n\n${typed.text}` : trimmed,
            attachments: [...new Set([...attachmentsToSend, ...typed.attachments])],
          });
        }
      }
      if (activeSessionIdRef.current === id) {
        showSession(persisted);
        const draft = drafts.current.get(id);
        if (unsent && !isNotice && draft) {
          setInput(draft.text);
          setPendingAttachments(draft.attachments);
        }
        // The backend says __GPU_BUSY_HARNESS__; older builds said __GPU_BUSY_WORKFLOW__.
        if (msg.includes("__GPU_BUSY_HARNESS__") || msg.includes("__GPU_BUSY_WORKFLOW__")) {
          setGpuBusyPrompt(trimmed);
        } else {
          setError(msg);
        }
      }
      turnErrors.current.set(id, msg);
    } finally {
      settleTurn(id);
    }
  };

  useEffect(() => {
    const waiting = new Set(queuedMessages.map((message) => message.sessionId));
    for (const [id, completed] of completedTurns.current) {
      if (!waiting.has(id)) {
        completedTurns.current.delete(id);
      } else if (!pausedQueues.current.has(id) && !runningTurns.current.has(id)) {
        const next = queuedMessages.find((message) => message.sessionId === id && !message.steering);
        if (!next) continue;
        const target = activeSessionIdRef.current === id ? sessionRef.current : completed;
        if (target.id !== id || !target.modelPath) continue;
        if (dispatchingQueues.current.has(id)) continue;
        dispatchingQueues.current.add(id);
        void sendTurn(next.text, false, next.attachments ?? [], target, next).finally(() => dispatchingQueues.current.delete(id));
      }
    }
  // eslint-disable-next-line react-hooks/exhaustive-deps -- sendTurn changes every render; the queue is drained when turns finish or the queue changes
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
  const deliverTaskNotice = async (id: string, message: string) => {
    if (deletedSessions.current.has(id)) return;
    if (!runningTurns.current.has(id)) {
      const used = wakeUps.current.get(id) ?? 0;
      if (used >= MAX_BG_WAKE_UPS) return;
      wakeUps.current.set(id, used + 1);
    }
    const target = activeSessionIdRef.current === id
      ? sessionRef.current
      : await invoke<AgentSession>("load_agent_session", { id }).catch(() => null);
    if (target) await sendTurn(message, false, [], target);
  };
  const runningTasks = useBackgroundTasks(prev.session.id, deliverTaskNotice);

  return {
    sendTurn,
    handleStop,
    runningTasks,
  };
}

export type AgentWorkspaceTurns = ReturnType<typeof useAgentWorkspaceTurns>;
