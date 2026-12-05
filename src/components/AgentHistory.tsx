import { memo, useMemo, useState, useRef, useLayoutEffect, type ComponentProps } from "react";
import { AgentUserMessage } from "./AgentUserMessage";
import { AgentAssistantMessage } from "./AgentAssistantMessage";
import type { AgentChatMessage } from "../types/graph";

type AssistantProps = ComponentProps<typeof AgentAssistantMessage>;
interface Props {
  messages: AgentChatMessage[];
  sessionId: string;
  running: boolean;
  locale: string;
  modelPath: string;
  expandedThinking: Record<string, boolean>;
  copiedId: string | null;
  modelLoadProgress: AssistantProps["modelLoadProgress"];
  expandedTools: AssistantProps["expandedTools"];
  savedShots: AssistantProps["savedShots"];
  onRetry: (msg: AgentChatMessage) => void;
  onCopy: AssistantProps["onCopy"];
  onToggleThinking: AssistantProps["onToggleThinking"];
  onToggleTool: AssistantProps["onToggleTool"];
  onUndo: AssistantProps["onUndo"];
}

export const AgentHistory = memo(function AgentHistory(props: Props) {
  const { messages, sessionId, running, locale, modelPath, expandedThinking, copiedId, modelLoadProgress, expandedTools, savedShots, onRetry, onCopy, onToggleThinking, onToggleTool, onUndo } = props;
  const lastUserIndex = useMemo(() => {
    for (let i = messages.length - 1; i >= 0; i--) if (messages[i].role === "user") return i;
    return -1;
  }, [messages]);
  // Consecutive tool-only steps collapse into one block: a single Activity
  // card and one reasoning row, instead of a heading + card per step.
  const rows = useMemo(() => {
    const out: { msg: AgentChatMessage; index: number; owners?: Record<string, string> }[] = [];
    let i = 0;
    while (i < messages.length) {
      const first = messages[i];
      if (first.role !== "assistant") { out.push({ msg: first, index: i }); i++; continue; }
      let j = i;
      while (j + 1 < messages.length && messages[j].role === "assistant" && !messages[j].content && messages[j + 1].role === "assistant") j++;
      if (j === i) { out.push({ msg: first, index: i }); i++; continue; }
      const run = messages.slice(i, j + 1);
      const owners: Record<string, string> = {};
      for (const m of run) for (const c of m.toolCalls) owners[c.id] = m.id;
      const lastMsg = run[run.length - 1];
      out.push({
        index: i,
        owners,
        msg: { ...lastMsg, id: first.id, timestamp: first.timestamp, thinking: run.map(m => m.thinking).filter(Boolean).join("\n"), toolCalls: run.flatMap(m => m.toolCalls) },
      });
      i = j + 1;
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
    }}>{locale === "es" ? "Cargar mensajes anteriores" : "Load older messages"} ({start})</button>
  </div>}
  <div ref={anchor} style={{ height: 0 }} aria-hidden="true" />
  {rows.slice(start).map(({ msg, index, owners }, offset) => {
    const idx = start + offset;
    const deferred = idx < rows.length - 20;
    const last = idx === rows.length - 1;
    if (msg.role === "user") return <AgentUserMessage key={msg.id} msg={msg} locale={locale} canRetry={index === lastUserIndex && !running && !messages.slice(index + 1).some(m => m.toolCalls.length > 0)} deferred={deferred} onRetry={onRetry} />;
    return <AgentAssistantMessage key={msg.id} msg={msg} sessionId={sessionId} active={running && last} continuation={index > 0 && messages[index - 1].role === "assistant"} callOwners={owners} deferred={deferred} locale={locale} modelPath={modelPath} thinkingOpen={expandedThinking[msg.id] ?? false} copied={copiedId === msg.id} modelLoadProgress={last ? modelLoadProgress : null} expandedTools={expandedTools} savedShots={savedShots} onCopy={onCopy} onToggleThinking={onToggleThinking} onToggleTool={onToggleTool} onUndo={onUndo} />;
  })}</>;
});
