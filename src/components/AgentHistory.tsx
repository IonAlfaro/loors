/** The messages of a conversation. */

import { memo, useMemo, useState, useRef, useLayoutEffect, type ComponentProps } from "react";
import { AgentUserMessage, type FromMessage } from "./AgentUserMessage";
import { AgentAssistantMessage } from "./AgentAssistantMessage";
import type { AgentChatMessage } from "../types/graph";
import { tr, type Locale } from "../translations/translate.ts";

type AssistantProps = ComponentProps<typeof AgentAssistantMessage>;
interface Props {
  messages: AgentChatMessage[];
  sessionId: string;
  running: boolean;
  locale: Locale;
  modelPath: string;
  expandedThinking: Record<string, boolean>;
  copiedId: string | null;
  modelLoadProgress: AssistantProps["modelLoadProgress"];
  /** The call waiting for the user's permission, if any. */
  awaitingCallId?: string;
  expandedTools: AssistantProps["expandedTools"];
  savedShots: AssistantProps["savedShots"];
  onRetry: (msg: AgentChatMessage) => void;
  onFrom?: (msg: AgentChatMessage, where: FromMessage) => void;
  onCopy: AssistantProps["onCopy"];
  onToggleThinking: AssistantProps["onToggleThinking"];
  onToggleTool: AssistantProps["onToggleTool"];
  onUndo: AssistantProps["onUndo"];
}

interface Row {
  msg: AgentChatMessage;
  index: number;
  owners?: Record<string, string>;
  /** Of the last step of a merged block: its reasoning and how many of the calls are its own. */
  ownThinking?: string;
  ownCalls?: number;
  ownThinkingMs?: number;
}

export const AgentHistory = memo(function AgentHistory(props: Props) {
  const { messages, sessionId, running, locale, modelPath, expandedThinking, copiedId, modelLoadProgress, awaitingCallId, expandedTools, savedShots, onRetry, onFrom, onCopy, onToggleThinking, onToggleTool, onUndo } = props;
  const lastUserIndex = useMemo(() => {
    for (let i = messages.length - 1; i >= 0; i--) if (messages[i].role === "user") return i;
    return -1;
  }, [messages]);
  const lastEditIndex = useMemo(() => messages.reduce((last, m, at) => (m.toolCalls.some((call) => call.filePath && call.status === "success" && !call.undone) ? at : last), -1), [messages]);
  // Consecutive tool-only steps collapse into one block: a single Activity
  // card and one reasoning row, instead of a heading + card per step.
  // A block whose steps did not change keeps its object, so only the live one draws again.
  const merged = useRef(new Map<string, { run: AgentChatMessage[]; row: Row }>());
  const rows = useMemo(() => {
    const out: Row[] = [];
    let i = 0;
    while (i < messages.length) {
      const first = messages[i];
      if (first.role !== "assistant") { out.push({ msg: first, index: i }); i++; continue; }
      let j = i;
      while (j + 1 < messages.length && messages[j].role === "assistant" && !messages[j].content && messages[j + 1].role === "assistant") j++;
      if (j === i) { out.push({ msg: first, index: i }); i++; continue; }
      const run = messages.slice(i, j + 1);
      i = j + 1;
      const known = merged.current.get(first.id);
      if (known && known.run.length === run.length && known.run.every((m, k) => m === run[k])) { out.push(known.row); continue; }
      const owners: Record<string, string> = {};
      for (const m of run) for (const c of m.toolCalls) owners[c.id] = m.id;
      const lastMsg = run[run.length - 1];
      const row: Row = {
        index: messages.indexOf(first),
        owners,
        ownThinking: lastMsg.thinking,
        ownCalls: lastMsg.toolCalls.length,
        ownThinkingMs: lastMsg.thinkingMs ?? 0,
        msg: { ...lastMsg, id: first.id, timestamp: first.timestamp, thinking: run.map(m => m.thinking).filter(Boolean).join("\n"), thinkingMs: run.some(m => m.thinking && m.thinkingMs == null) ? null : run.reduce((ms, m) => ms + (m.thinkingMs ?? 0), 0), toolCalls: run.flatMap(m => m.toolCalls) },
      };
      merged.current.set(first.id, { run, row });
      out.push(row);
    }
    return out;
  }, [messages]);
  const [limit, setLimit] = useState(80);
  const anchor = useRef<HTMLDivElement>(null);
  const pendingAnchor = useRef<{ element: HTMLElement; top: number } | null>(null);
  const start = Math.max(0, rows.length - limit);
  useLayoutEffect(() => {
    const pending = pendingAnchor.current;
    if (pending) {
      pendingAnchor.current = null;
      const delta = pending.element.getBoundingClientRect().top - pending.top;
      let parent = pending.element.parentElement;
      while (parent && !/auto|scroll/.test(getComputedStyle(parent).overflowY)) parent = parent.parentElement;
      if (parent) parent.scrollTop += delta;
    }
  }, [limit]);
  return <>{start > 0 && <div style={{ textAlign: "center", padding: "12px" }}>
    <button type="button" className="btn-secondary" onClick={() => {
      const first = anchor.current?.nextElementSibling;
      if (first instanceof HTMLElement) pendingAnchor.current = { element: first, top: first.getBoundingClientRect().top };
      setLimit(n => n + 80);
    }}>{tr(locale, "Load older messages")} ({start})</button>
  </div>}
  <div ref={anchor} style={{ height: 0 }} aria-hidden="true" />
  {rows.slice(start).map(({ msg, index, owners, ownThinking, ownCalls, ownThinkingMs }, offset) => {
    const idx = start + offset;
    const deferred = idx < rows.length - 20;
    const last = idx === rows.length - 1;
    if (msg.role === "user") return <AgentUserMessage key={`user:${index}`} index={index} live={running} msg={msg} locale={locale} canRetry={index === lastUserIndex && !running && !messages.slice(index + 1).some(m => m.toolCalls.length > 0)} deferred={deferred} onRetry={onRetry} onFrom={running ? undefined : onFrom} editsAfter={index < lastEditIndex} />;
    return <AgentAssistantMessage key={msg.id} msg={msg} sessionId={sessionId} active={running && last} continuation={index > 0 && messages[index - 1].role === "assistant"} callOwners={owners} ownThinking={ownThinking} ownCalls={ownCalls} ownThinkingMs={ownThinkingMs} awaitingCallId={running && last ? awaitingCallId : undefined} deferred={deferred} locale={locale} modelPath={modelPath} thinkingOpen={expandedThinking[msg.id] ?? false} copied={copiedId === msg.id} modelLoadProgress={last ? modelLoadProgress : null} expandedTools={expandedTools} savedShots={savedShots} onCopy={onCopy} onToggleThinking={onToggleThinking} onToggleTool={onToggleTool} onUndo={onUndo} />;
  })}</>;
});
