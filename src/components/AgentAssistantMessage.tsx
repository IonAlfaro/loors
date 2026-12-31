/** One answer of the agent: its reasoning, the tools it used and its text. */

import { AgentContextMeter } from "./AgentContextMeter";
import { memo, useState, type CSSProperties, type ComponentProps } from "react";
import { Bot, Check, Copy } from "lucide-react";
import { MarkdownContent, ModelLoadInlineBar, ThinkingDisclosure, ToolCallGroup } from "./ChatActivity";
import { invoke } from "../lib/bridge";
import { Reveal } from "../lib/motion";
import { hasTextSelection, useContextMenu } from "./ContextMenu";
import type { AgentChatMessage } from "../types/graph";
import { tr, type Locale } from "../translations/translate.ts";

interface Props {
  msg: AgentChatMessage;
  sessionId: string;
  active: boolean;
  continuation: boolean;
  /** call id -> id of the message that issued it, when steps were merged into one block. */
  callOwners?: Record<string, string>;
  /** In a merged block, the reasoning of its last step and how many of the calls are its own. */
  ownThinking?: string;
  ownCalls?: number;
  ownThinkingMs?: number;
  awaitingCallId?: string;
  deferred: boolean;
  locale: Locale;
  modelPath: string;
  thinkingOpen: boolean;
  copied: boolean;
  modelLoadProgress?: ComponentProps<typeof ModelLoadInlineBar>["progress"] | null;
  expandedTools: Record<string, boolean>;
  savedShots: Record<string, string>;
  onCopy: (id: string, content: string) => void;
  onToggleThinking: (id: string, next: boolean) => void;
  onToggleTool: (id: string, next: boolean) => void;
  onUndo: (messageId: string, callId: string) => void;
}

export const AgentAssistantMessage = memo(function AgentAssistantMessage({ msg, sessionId, active, continuation, callOwners, ownThinking, ownCalls, ownThinkingMs, awaitingCallId, deferred, locale, modelPath, thinkingOpen, copied, modelLoadProgress, expandedTools, savedShots, onCopy, onToggleThinking, onToggleTool, onUndo }: Props) {
  const contextMenu = useContextMenu();
  const [entering] = useState(active);
  const historyStyle: CSSProperties | undefined = deferred ? { contentVisibility: "auto", containIntrinsicSize: "auto 160px" } : undefined;
                const hasMetrics = [msg.tokensPerSecond, msg.promptTokens, msg.prefillMs, msg.generationMs, msg.inferenceMs].some(value => value != null);
                // What the last step said and did comes after its text; earlier steps come before it.
                const own = msg.content ? ownCalls ?? msg.toolCalls.length : 0;
                const callsBefore = msg.toolCalls.slice(0, msg.toolCalls.length - own);
                const callsAfter = msg.toolCalls.slice(msg.toolCalls.length - own);
                const stepThinking = callOwners ? ownThinking ?? "" : msg.thinking;
                const isThinkingLive = active && !msg.content && !(callOwners ? ownCalls : msg.toolCalls.length) && Boolean(stepThinking);
                // Reasoning that follows tools is shown where the work is happening, below them,
                // and joins the block's reasoning when it ends.
                const tailThinking = isThinkingLive && callsBefore.length > 0;
                const headThinking = tailThinking ? msg.thinking.slice(0, msg.thinking.length - stepThinking.length).trimEnd() : msg.thinking;
                const thinkOpen = thinkingOpen;
                // Cloud URIs are "cloud::provider::model"; local models are file paths.
                const modelLabel = modelPath.startsWith("cloud::")
                  ? modelPath.split("::").slice(2).join("::")
                  : modelPath.split(/[\\/]/).pop()?.replace(/\.gguf$/i, "").replace(/-\d{5}-of-\d{5}$/i, "") || (tr(locale, "Loors Agent"));
                const seconds = (ms: number) => (ms < 10_000 ? `${(ms / 1000).toFixed(1)} s` : `${Math.round(ms / 1000)} s`);

                const tools = (calls: typeof msg.toolCalls, live: boolean) => calls.length > 0 ? (

                      <ToolCallGroup
                        collapseSuccessful
                        live={live}
                        awaitingCallId={awaitingCallId}
                        calls={calls}
                        expandedTools={expandedTools}
                        onToggleTool={(id, next) =>
                          onToggleTool(id, next)
                        }
                        extras={(call) => ({
                          shotB64: call.screenshotPath
                            ? savedShots[call.screenshotPath]
                            : undefined,
                          onUndo: () => void onUndo(callOwners?.[call.id] ?? msg.id, call.id),
                          onDownload: async (path) => {
                            const base64 = await invoke<string>("read_generated_document", {
                              sessionId,
                              messageId: callOwners?.[call.id] ?? msg.id,
                              callId: call.id,
                            });
                            const bytes = Uint8Array.from(atob(base64), (character) => character.charCodeAt(0));
                            const url = URL.createObjectURL(new Blob([bytes]));
                            const link = document.createElement("a");
                            link.href = url;
                            link.download = path.split(/[\\/]/).pop() || "document";
                            document.body.append(link);
                            link.click();
                            link.remove();
                            setTimeout(() => URL.revokeObjectURL(url), 1000);
                          },
                        })}
                      />
                    
                ) : null;

                const copyButton = msg.content && (
                        <button
                          type="button"
                          className="micro-action-btn"
                          onClick={() => onCopy(msg.id, msg.content)}
                        >
                          {copied ? <Check size={12} /> : <Copy size={12} />}
                          <span>{copied ? (tr(locale, "Copied")) : (tr(locale, "Copy"))}</span>
                        </button>
                      );

                return (
                  <div style={historyStyle} className={`agent-assistant-row${continuation ? " agent-assistant-continuation" : ""}${entering ? " is-entering" : ""}`}
                    onContextMenu={(event) => {
                      if (hasTextSelection()) return;
                      contextMenu.open(event, [{
                        id: "copy", icon: <Copy size={14} />, label: tr(locale, "Copy message"),
                        disabled: !msg.content, onSelect: () => onCopy(msg.id, msg.content),
                      }]);
                    }}>
                    {contextMenu.menu}
                    <div className="agent-assistant-head">
                      {!continuation && (
                        <span className="agent-model-tag agent-model-name" title={modelPath || undefined}>
                          <span className="agent-avatar" aria-hidden="true"><Bot size={12} /></span>
                          <span>{modelLabel}</span>
                        </span>
                      )}
                      {hasMetrics && <details className="message-metrics">
                        <summary>{tr(locale, "Metrics")}</summary>
                        <div className="message-metrics-values">
                      {msg.tokensPerSecond != null && <span className="agent-model-tag">{msg.tokensPerSecond.toFixed(1)} tok/s</span>}
                      <AgentContextMeter tokens={msg.promptTokens} capacity={msg.contextCapacity} locale={locale} />
                      {msg.prefillMs != null && <span className="agent-model-tag" title={tr(locale, "Prompt processing")}>{tr(locale, "Prefill")} {seconds(msg.prefillMs)}</span>}
                      {msg.generationMs != null && <span className="agent-model-tag" title={tr(locale, "Generation")}>{tr(locale, "Gen")} {seconds(msg.generationMs)}</span>}
                      {msg.inferenceMs != null && <span className="agent-model-tag" title={tr(locale, "Inference duration / first chunk")}>{seconds(msg.inferenceMs)}{msg.firstTokenMs != null ? ` · TTFT ${seconds(msg.firstTokenMs)}` : ""}</span>}
                        </div>
                      </details>}
                      {!continuation && copyButton}
                    </div>

                    {headThinking && (
                      <ThinkingDisclosure
                        text={headThinking}
                        ms={msg.thinkingMs == null ? undefined : msg.thinkingMs - (tailThinking ? ownThinkingMs ?? 0 : 0)}
                        isStreaming={isThinkingLive && !tailThinking}
                        open={thinkOpen}
                        onToggle={() =>
                          onToggleThinking(msg.id, !thinkOpen)
                        }
                      />
                    )}

                    {tools(callsBefore, active && !msg.content)}

                    <Reveal open={tailThinking} appear>
                      <ThinkingDisclosure text={stepThinking} isStreaming open={false} onToggle={() => onToggleThinking(msg.id, !thinkOpen)} />
                    </Reveal>

                    {msg.content ? (
                      <div className="agent-assistant-body">
                        {continuation && copyButton}
                        <MarkdownContent text={msg.content} streaming={active && !callsAfter.length} />
                      </div>
                    ) : (
                      active && !msg.toolCalls.length && modelLoadProgress &&
                        (modelLoadProgress.stage === "unloading" ||
                          modelLoadProgress.stage === "starting" ||
                          modelLoadProgress.stage === "loading") && (
                          <ModelLoadInlineBar progress={modelLoadProgress} />
                        )
                    )}
                    {tools(callsAfter, active)}

                  </div>
                );
}, (previous, next) => {
  // Shared maps change when any tool expands or screenshot arrives.
  // Only invalidate rows whose own tool entries changed.
  const { expandedTools: oldTools, savedShots: oldShots, ...oldProps } = previous;
  const { expandedTools: newTools, savedShots: newShots, ...newProps } = next;
  for (const key of Object.keys(oldProps) as (keyof typeof oldProps)[]) {
    if (!Object.is(oldProps[key], newProps[key])) return false;
  }
  for (const call of next.msg.toolCalls) {
    if (oldTools[call.id] !== newTools[call.id]) return false;
    if (call.screenshotPath && oldShots[call.screenshotPath] !== newShots[call.screenshotPath]) return false;
  }
  return true;
});
