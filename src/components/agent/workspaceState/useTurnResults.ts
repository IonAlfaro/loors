/** How turns end, and following those that were already running when the page opened. */

import { useEffect, useRef } from "react";
import { ignoreFailure, invoke, isTauriDesktop, listen } from "../../../lib/bridge";
import type { AgentSession } from "../../../types/graph";
import { summarizeSession } from "../agentHelpers";
import { startTurnClock, stopTurnClock } from "../turnClock";
import type { AgentWorkspaceCore } from "./workspaceCore";
import type { AgentWorkspaceFiles } from "./workspaceFiles";
import type { AgentWorkspaceModels } from "./workspaceModels";
import type { AgentWorkspaceSessions } from "./workspaceSessions";

export function useTurnResults({
  prev,
}: {
  prev: AgentWorkspaceCore & AgentWorkspaceModels & AgentWorkspaceSessions & AgentWorkspaceFiles;
}) {
  const {
    discardBufferedTokens,
    completedTurns,
    pausedQueues,
    setSessions,
    activeSessionIdRef,
    showSession,
    setMessageQueue,
    activeTurnIds,
    setUnreadChats,
    turnErrors,
    runningTurns,
    clearHarnessProgress,
    setRunningSessionIds,
    setAgentStatus,
    setPermissionReq,
    setPendingQuestion,
    refreshSessions,
    attachTurn,
    sessionRef,
    stickToBottomRef,
    setError,
    deletedSessions,
  } = prev;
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

  return { turnResult, acceptResult, settleTurn };
}
