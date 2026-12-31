import { useEffect, type Dispatch, type MutableRefObject, type SetStateAction } from "react";
import { invoke, listen, ignoreFailure} from "../../lib/bridge";
import {
  type AgentArtifactPreview,
  type AgentChatEvent,
  type AgentSession,
  type AgentTodoItem,
  type AgentWorker,
  type BrowserFrameEvent,
  type PendingAgentQuestion,
} from "../../types/graph";
import { saveAgentAuxMap } from "./agentHelpers";
import { type QueuedMessageItem } from "../ChatActivity";
import { clearLiveOutput, setLiveOutput } from "./liveOutputStore";
import { clearPromptProgress, setPromptProgress } from "./promptProgressStore";

export type PermissionRequest = {
  requestId: string;
  callId: string;
  toolName: string;
  summary: string;
  preview: string;
  /** What "always allow" would allow, as the session keeps it and as it is shown. */
  allowances: string[];
  always: string[];
  /** The worker that wants to do it, when it is not the agent itself. */
  askedBy?: string;
};

/** What the server needs to say for a panel to show a turn that was already running. */
export type AttachedTurn = {
  turnId: string;
  /** The conversation as it was before the turn wrote in it; `events` write the rest. */
  session: AgentSession;
  events: AgentChatEvent[];
  seq: number;
  request: AgentChatEvent | null;
  elapsedMs: number;
};
/** Shows a running turn from its beginning and goes on with its live events; `null` if it has ended. */
export type AttachTurn = (id: string, turnId: string) => Promise<AttachedTurn | null>;

type TurnFinished = Extract<AgentChatEvent, { type: "turn_finished" }>;
type HarnessProgress = Extract<AgentChatEvent, { type: "harness_progress" }>;
type ContextUsage = Extract<AgentChatEvent, { type: "context_usage" }>;

/** The refs and setters the live event stream writes to; all of them are stable for the hook's life. */
export interface AgentEventStreamDeps {
  runningTurns: MutableRefObject<Map<string, AgentSession>>;
  discardBufferedTokens: MutableRefObject<(id: string) => void>;
  activeTurnIds: MutableRefObject<Map<string, string>>;
  attachTurn: MutableRefObject<AttachTurn>;
  activeSessionIdRef: MutableRefObject<string>;
  sessionRef: MutableRefObject<AgentSession>;
  todosBySession: MutableRefObject<Map<string, AgentTodoItem[]>>;
  artifactsBySession: MutableRefObject<Map<string, AgentArtifactPreview>>;
  showSession: (next: AgentSession) => void;
  setPermissionReq: (request: PermissionRequest | null, id?: string) => void;
  setPendingQuestion: (question: PendingAgentQuestion | null, id?: string) => void;
  clearHarnessProgress: (id: string) => void;
  refreshWorkspaceDiff: (id: string, workspace: string) => Promise<void>;
  setHarnessProgress: Dispatch<SetStateAction<Record<string, HarnessProgress>>>;
  setWorkers: Dispatch<SetStateAction<Record<string, AgentWorker[]>>>;
  /** Leaves only the workers whose changes are still to be taken. */
  settleWorkers: (id: string) => void;
  setContextUsage: Dispatch<SetStateAction<Record<string, ContextUsage>>>;
  setSelectedQuestionOpts: Dispatch<SetStateAction<string[]>>;
  setCustomQuestionAnswer: Dispatch<SetStateAction<string>>;
  setTurnOutcomes: Dispatch<SetStateAction<Record<string, TurnFinished>>>;
  setMessageQueue: Dispatch<SetStateAction<(QueuedMessageItem & { sessionId: string })[]>>;
  setPermissions: Dispatch<SetStateAction<Record<string, PermissionRequest>>>;
  setQuestions: Dispatch<SetStateAction<Record<string, PendingAgentQuestion>>>;
  setTodoItems: Dispatch<SetStateAction<AgentTodoItem[]>>;
  setActiveArtifact: Dispatch<SetStateAction<AgentArtifactPreview | null>>;
  setArtifactExpanded: Dispatch<SetStateAction<boolean>>;
  setSavedShots: Dispatch<SetStateAction<Record<string, string>>>;
  setLiveBrowserFrame: Dispatch<SetStateAction<BrowserFrameEvent | null>>;
  /** Brings the browser tab of the side panel into view when the agent starts using the browser. */
  showBrowserPanel: () => void;
}

/**
 * Listens to the live agent-chat and browser-frame events for the lifetime of the workspace.
 * Tokens are batched into one render every 40 ms. The listeners are installed once, so `deps`
 * must only hold refs and setters, or functions that only use them.
 */
export function useAgentEventStream(deps: AgentEventStreamDeps) {
  useEffect(() => {
    const {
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
      setWorkers,
      settleWorkers,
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
      showBrowserPanel,
      setLiveBrowserFrame,
    } = deps;
    let cancelled = false;
    const browserShownThisTurn = new Set<string>();
    let unlistenAgent: (() => void) | undefined;
    let unlistenBrowser: (() => void) | undefined;
    let renderTimer: ReturnType<typeof setTimeout> | undefined;
    const pendingTokens = new Map<string, Map<string, { content: string; thinking: string }>>();
    // The backend sends its own measure with the finished turn; this one is for while it runs.
    const thinkingSince = new Map<string, number>();
    /** Live events of a turn whose beginning is still being asked for. */
    const holding = new Map<string, AgentChatEvent[]>();
    /** Showing what already happened: it is not timed, nor worth a look at the files each time. */
    let replaying = false;
    discardBufferedTokens.current = (id) => { pendingTokens.delete(id); };
    const thoughtFor = (id: string, added: string) => {
      const since = thinkingSince.get(id);
      return added && since !== undefined ? Date.now() - since : undefined;
    };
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
            messages.push({ id, role: "assistant", content: chunk.content, thinking: chunk.thinking, thinkingMs: thoughtFor(id, chunk.thinking), toolCalls: [], timestamp: Math.floor(Date.now() / 1000) });
          } else {
            const m = messages[idx];
            messages[idx] = { ...m, content: m.content + chunk.content, thinking: (m.thinking ?? "") + chunk.thinking, thinkingMs: thoughtFor(id, chunk.thinking) ?? m.thinkingMs };
          }
        }
        const next = { ...current, messages };
        runningTurns.current.set(sessionId, next);
        if (publish && !cancelled && sessionId === activeSessionIdRef.current) showSession(next);
      }
      pendingTokens.clear();
    };

    /** Shows a permission or a question the agent is waiting on; `false` for any other event. */
    const showRequest = (p: AgentChatEvent): boolean => {
      if (p.type === "permission_requested") {
        setPermissionReq({
          callId: p.call_id,
          requestId: p.request_id,
          toolName: p.tool_name,
          summary: p.summary,
          preview: p.preview,
          allowances: p.allowances,
          always: p.always,
          askedBy: p.asked_by,
        }, p.session_id);
        return true;
      }
      if (p.type === "question_requested") {
        setPendingQuestion({
          callId: p.call_id,
          requestId: p.request_id,
          question: p.question,
          options: p.options,
          allowMultiple: p.allow_multiple,
        }, p.session_id);
        if (p.session_id === activeSessionIdRef.current) {
          setSelectedQuestionOpts([]);
          setCustomQuestionAnswer("");
        }
        return true;
      }
      return false;
    };

    const handleEvent = (p: AgentChatEvent) => {
      if (!runningTurns.current.has(p.session_id) || p.turn_id !== activeTurnIds.current.get(p.session_id)) return;
      if (p.type === "tool_output") {
        setLiveOutput(p.call_id, p.tail);
        return;
      }
      if (p.type === "tool_finished") clearLiveOutput(p.call.id);
      if (p.type !== "token" && pendingTokens.size) flushTokens();
      if (p.type === "prompt_progress") {
        setPromptProgress(p.session_id, { processed: p.processed, total: p.total, cache: p.cache });
        return;
      }
      if (p.type === "token" || p.type === "turn_finished" || p.type === "tool_started") clearPromptProgress(p.session_id);
      if (p.type === "harness_progress") {
        setHarnessProgress(prev => ({ ...prev, [p.session_id]: p }));
        return;
      }
      if (p.type === "worker_updated") {
        setWorkers((prev) => {
          const known = prev[p.session_id] ?? [];
          const at = known.findIndex((worker) => worker.id === p.worker.id);
          const next = at < 0 ? [...known, p.worker] : known.map((worker, i) => i === at ? p.worker : worker);
          return { ...prev, [p.session_id]: next };
        });
        return;
      }
      if (p.type === "context_usage") {
        setContextUsage((prev) => ({ ...prev, [p.session_id]: p }));
        return;
      }
      const visible = p.session_id === activeSessionIdRef.current;
      if (showRequest(p)) return;
      if (p.type === "turn_finished") {
        browserShownThisTurn.delete(p.session_id);
        for (const m of runningTurns.current.get(p.session_id)?.messages ?? []) thinkingSince.delete(m.id);
        setTurnOutcomes(prev => ({ ...prev, [p.session_id]: p }));
        clearHarnessProgress(p.session_id);
        settleWorkers(p.session_id);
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

      if (!visible && p.type !== "token" && p.type !== "tool_started" && p.type !== "tool_finished" && p.type !== "todo_updated" && p.type !== "artifact_updated" && p.type !== "user_message_injected") return;

      if (p.type === "user_message_injected") {
        // It leaves the queue tray and joins the conversation where the agent read it.
        setMessageQueue((prev) => prev.filter((item) => item.id !== p.message.id));
        updateTurn((prev) => prev.messages.some((m) => m.id === p.message.id)
          ? prev
          : { ...prev, messages: [...prev.messages, p.message] });
      } else if (p.type === "todo_updated") {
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
        if (p.is_thinking) {
          if (!replaying && !thinkingSince.has(p.message_id)) thinkingSince.set(p.message_id, Date.now());
          chunk.thinking += p.token;
        }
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
          if (!cancelled && !replaying && activeSessionIdRef.current === eventSessionId) void refreshWorkspaceDiff(eventSessionId, workspace);
        }
      }
    };

    attachTurn.current = async (id, turnId) => {
      const held: AgentChatEvent[] = [];
      holding.set(id, held);
      const current = () => !cancelled && activeTurnIds.current.get(id) === turnId;
      try {
        const turn = await invoke<AttachedTurn | null>("attach_agent_turn", { sessionId: id });
        if (!turn || turn.turnId !== turnId || !current()) return null;
        pendingTokens.delete(id);
        runningTurns.current.set(id, turn.session);
        const visible = id === activeSessionIdRef.current;
        if (visible) showSession(turn.session);
        replaying = true;
        try { turn.events.forEach(handleEvent); } finally { replaying = false; }
        setPermissionReq(null, id);
        setPendingQuestion(null, id);
        if (turn.request) showRequest(turn.request);
        held.splice(0).filter((event) => (event.seq ?? 0) > turn.seq).forEach(handleEvent);
        if (visible) void refreshWorkspaceDiff(id, turn.session.workspace);
        return turn;
      } finally {
        if (holding.get(id) === held) holding.delete(id);
        if (current()) held.forEach(handleEvent);
      }
    };

    listen<AgentChatEvent>("loors://agent-chat-event", (ev) => {
      if (cancelled) return;
      const held = holding.get(ev.payload.session_id);
      if (held) held.push(ev.payload);
      else handleEvent(ev.payload);
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlistenAgent = fn;
      })
      .catch(ignoreFailure("agent event listener"));

    listen<BrowserFrameEvent>("loors://browser-frame", (ev) => {
      if (!cancelled && ev.payload.session_id === activeSessionIdRef.current) {
        setLiveBrowserFrame(ev.payload);
        // Show the page once per turn, so it can be followed live; closing it is respected until the next turn.
        if (!browserShownThisTurn.has(ev.payload.session_id)) {
          browserShownThisTurn.add(ev.payload.session_id);
          showBrowserPanel();
        }
      }
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlistenBrowser = fn;
      })
      .catch(ignoreFailure("browser event listener"));

    return () => {
      cancelled = true;
      flushTokens(false);
      discardBufferedTokens.current = () => {};
      attachTurn.current = async () => null;
      if (unlistenAgent) unlistenAgent();
      if (unlistenBrowser) unlistenBrowser();
    };
  // eslint-disable-next-line react-hooks/exhaustive-deps -- one subscription for the life of the view; what changes is read through refs
  }, []);
}
