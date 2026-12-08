import { AgentContextMeter } from "./AgentContextMeter";
import { memo, type CSSProperties, type ComponentProps } from "react";
import { Bot, Check, Copy, RefreshCw } from "lucide-react";
import { MarkdownContent, ModelLoadInlineBar, ThinkingDisclosure, ToolCallGroup } from "./ChatActivity";
import { invoke } from "../lib/bridge";
import { hasTextSelection, useContextMenu } from "./ContextMenu";
import type { AgentChatMessage } from "../types/graph";

interface Props {
  msg: AgentChatMessage;
  sessionId: string;
  active: boolean;
  continuation: boolean;
  /** call id -> id of the message that issued it, when steps were merged into one block. */
  callOwners?: Record<string, string>;
  deferred: boolean;
  locale: string;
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

export const AgentAssistantMessage = memo(function AgentAssistantMessage({ msg, sessionId, active, continuation, callOwners, deferred, locale, modelPath, thinkingOpen, copied, modelLoadProgress, expandedTools, savedShots, onCopy, onToggleThinking, onToggleTool, onUndo }: Props) {
  const contextMenu = useContextMenu();
  const historyStyle: CSSProperties | undefined = deferred ? { contentVisibility: "auto", containIntrinsicSize: "auto 160px" } : undefined;
                const isLastMsg = active;
                const hasMetrics = [msg.tokensPerSecond, msg.promptTokens, msg.prefillMs, msg.generationMs, msg.inferenceMs].some(value => value != null);
                const isThinkingLive =
                  active &&
                  isLastMsg &&
                  !msg.content &&
                  !msg.toolCalls.length;
                const thinkOpen = thinkingOpen;
                const es = locale === "es";
                // Cloud URIs are "cloud::provider::model"; local models are file paths.
                const modelLabel = modelPath.startsWith("cloud::")
                  ? modelPath.split("::").slice(2).join("::")
                  : modelPath.split(/[\\/]/).pop()?.replace(/\.gguf$/i, "").replace(/-\d{5}-of-\d{5}$/i, "") || (es ? "Agente Loors" : "Loors Agent");
                const seconds = (ms: number) => (ms < 10_000 ? `${(ms / 1000).toFixed(1)} s` : `${Math.round(ms / 1000)} s`);

                const toolsNode = msg.toolCalls.length > 0 ? (

                      <ToolCallGroup
                        collapseSuccessful
                        calls={msg.toolCalls}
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

                return (
                  <div style={historyStyle} className={`agent-assistant-row${continuation ? " agent-assistant-continuation" : ""}`}
                    onContextMenu={(event) => {
                      if (hasTextSelection()) return;
                      contextMenu.open(event, [{
                        id: "copy", icon: <Copy size={14} />, label: es ? "Copiar mensaje" : "Copy message",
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
                        <summary>{es ? "Métricas" : "Metrics"}</summary>
                        <div className="message-metrics-values">
                      {msg.tokensPerSecond != null && <span className="agent-model-tag">{msg.tokensPerSecond.toFixed(1)} tok/s</span>}
                      <AgentContextMeter tokens={msg.promptTokens} capacity={msg.contextCapacity} locale={locale} />
                      {msg.prefillMs != null && <span className="agent-model-tag" title={es ? "Procesado del prompt" : "Prompt processing"}>Prefill {seconds(msg.prefillMs)}</span>}
                      {msg.generationMs != null && <span className="agent-model-tag" title={es ? "Generación" : "Generation"}>Gen {seconds(msg.generationMs)}</span>}
                      {msg.inferenceMs != null && <span className="agent-model-tag" title={es ? "Duración de inferencia / primer fragmento" : "Inference duration / first chunk"}>{seconds(msg.inferenceMs)}{msg.firstTokenMs != null ? ` · TTFT ${seconds(msg.firstTokenMs)}` : ""}</span>}
                        </div>
                      </details>}
                      {msg.content && (
                        <button
                          type="button"
                          className="micro-action-btn"
                          onClick={() => onCopy(msg.id, msg.content)}
                        >
                          {copied ? <Check size={12} /> : <Copy size={12} />}
                          <span>{copied ? (locale === "es" ? "Copiado" : "Copied") : (locale === "es" ? "Copiar" : "Copy")}</span>
                        </button>
                      )}
                    </div>

                    {msg.thinking && (
                      <ThinkingDisclosure
                        text={msg.thinking}
                        isStreaming={isThinkingLive}
                        open={thinkOpen}
                        onToggle={() =>
                          onToggleThinking(msg.id, !thinkOpen)
                        }
                      />
                    )}

                    {callOwners && toolsNode}

                    {msg.content ? (
                      <div className="agent-assistant-body">
                        <MarkdownContent text={msg.content} streaming={active && isLastMsg && !msg.toolCalls.length} />
                      </div>
                    ) : (
                      active &&
                      active && !msg.toolCalls.length && (
                        modelLoadProgress &&
                        (modelLoadProgress.stage === "unloading" ||
                          modelLoadProgress.stage === "starting" ||
                          modelLoadProgress.stage === "loading") ? (
                          <ModelLoadInlineBar progress={modelLoadProgress} />
                        ) : (
                          <div className="agent-typing-hint">
                            <RefreshCw size={12} className="spin" />
                            <span>{locale === "es" ? "Generando respuesta…" : "Generating response…"}</span>
                          </div>
                        )
                      )
                    )}
                    {!callOwners && toolsNode}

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
