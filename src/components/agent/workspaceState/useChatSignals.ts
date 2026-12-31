/** What each conversation is waiting for or has to show: questions, permissions, results and context. */

import { type RefObject, useEffect, useState } from "react";
import type { AgentChatEvent, AgentSession, ModelTuningProfile, PendingAgentQuestion } from "../../../types/graph";
import type { PermissionRequest } from "../useAgentEventStream";

export function useChatSignals({ session, activeSessionIdRef }: { session: AgentSession; activeSessionIdRef: RefObject<string> }) {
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

  return {
    setSelectedQuestionOpts,
    setCustomQuestionAnswer,
    questions,
    setQuestions,
    setPendingQuestion,
    selectedQuestionOpts,
    customQuestionAnswer,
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
    permissions,
    setPermissions,
    pendingQuestion,
    permissionReq,
    setPermissionReq,
  };
}
