import { AgentHistory } from "../AgentHistory";
import { IsolatedChangeReview } from "../IsolatedChangeReview";
import {
  ArrowDown,
  ArrowUpRight,
  AlertCircle,
  Boxes,
  FileText,
  FolderOpen,
  GitBranch,
  Globe,
  Shield,
  X,
  Zap,
} from "lucide-react";
import { useEffect, useState } from "react";
import { canAlwaysAllow } from "./agentHelpers";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";

// Same glyph cycle as the Claude CLI spinner.
const SPINNER_FRAMES = ["·", "✢", "✳", "∗", "✻", "✽", "✻", "∗", "✳", "✢"];

function TurnSpinner() {
  const [frame, setFrame] = useState(0);
  useEffect(() => {
    const timer = window.setInterval(() => setFrame((f) => (f + 1) % SPINNER_FRAMES.length), 120);
    return () => window.clearInterval(timer);
  }, []);
  return <span className="agent-turn-spinner" aria-hidden="true">{SPINNER_FRAMES[frame]}</span>;
}

// Mounted for the whole running turn, so it counts from the turn's start.
function TurnElapsed() {
  const [start] = useState(() => Date.now());
  const [now, setNow] = useState(start);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const secs = Math.floor((now - start) / 1000);
  if (secs < 2) return null;
  const label = secs < 60 ? `${secs}s` : `${Math.floor(secs / 60)}m ${secs % 60}s`;
  return <span className="agent-turn-elapsed">({label})</span>;
}

export function WorkspaceFeed({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, t, session, setInput, error, setError, gpuBusyPrompt, setGpuBusyPrompt, copiedId, expandedThinking, expandedTools, turnOutcomes, harnessProgress, savedShots, showJumpToLatest, setShowJumpToLatest, modelLoadProgress, composerInputRef, runningTurns, isCurrentRunning, refreshWorkspaceDiff, permissionReq, feedRef, stickToBottomRef, activeSessionIdRef, sendTurn, handlePermission, retryUserMessage, assistantCopy, assistantUndo, assistantToggleThinking, assistantToggleTool } = ctx;
  return (
    <>
          <div
            className={`agent-feed-scroll${session.messages.length === 0 ? " is-empty" : ""}`}
            ref={feedRef}
            onScroll={() => {
              const el = feedRef.current;
              if (!el) return;
              stickToBottomRef.current =
                el.scrollHeight - el.scrollTop - el.clientHeight < 48;
              setShowJumpToLatest(!stickToBottomRef.current);
            }}
          >
            <div className="agent-feed-inner">
              {session.messages.length === 0 && (
                <div className="agent-zero-minimal">
                  <h2>{t("agent.heroTitle")}</h2>
                  <p>{locale === "es" ? "Escribe una tarea o parte de una idea." : "Write a task or start with an idea."}</p>
                  <div className="zero-suggestions">
                    {(session.workspace && session.workspace !== "."
                      ? [
                          { label: locale === "es" ? "Explorar el proyecto" : "Explore project", prompt: t("suggest.ws1"), Icon: FolderOpen },
                          { label: locale === "es" ? "Revisar cambios" : "Review changes", prompt: t("suggest.ws2"), Icon: GitBranch },
                          { label: locale === "es" ? "Revisar rendimiento" : "Review performance", prompt: t("suggest.ws3"), Icon: Zap },
                        ]
                      : [
                          { label: locale === "es" ? "Investigar un tema" : "Research a topic", prompt: t("suggest.free1"), Icon: Globe },
                          { label: locale === "es" ? "Diseñar una solución" : "Design a solution", prompt: t("suggest.free2"), Icon: Boxes },
                          { label: locale === "es" ? "Analizar un archivo" : "Analyze a file", prompt: t("suggest.free3"), Icon: FileText },
                        ]
                    ).map(({ label, prompt, Icon }) => (
                      <button
                        key={prompt}
                        type="button"
                        className="zero-suggestion-btn"
                        title={prompt}
                        onClick={() => {
                          setInput((draft) => draft.trim() ? `${draft}\n\n${prompt}` : prompt);
                          composerInputRef.current?.focus();
                        }}
                      >
                        <Icon size={16} aria-hidden="true" />
                        <span>{label}</span>
                        <ArrowUpRight size={12} aria-hidden="true" />
                      </button>
                    ))}
                  </div>
                </div>
              )}

              <AgentHistory key={`history:${session.id}`} sessionId={session.id} messages={session.messages} running={isCurrentRunning} locale={locale} modelPath={session.modelPath} expandedThinking={expandedThinking} copiedId={copiedId} modelLoadProgress={modelLoadProgress} expandedTools={expandedTools} savedShots={savedShots} onRetry={retryUserMessage} onCopy={assistantCopy} onToggleThinking={assistantToggleThinking} onToggleTool={assistantToggleTool} onUndo={assistantUndo} />

              <IsolatedChangeReview key={`review:${session.id}`} sessionId={session.id} running={isCurrentRunning}
                awaitingReview={Boolean(session.messages[session.messages.length - 1]?.toolCalls?.some(call => call.status === "pending_review"))}
                spanish={locale === "es"} onApplied={() => {
                  void refreshWorkspaceDiff(session.id, session.workspace);
                }} onContinue={() => {
                  if (activeSessionIdRef.current !== session.id || runningTurns.current.has(session.id)) return;
                  // Preserve queued messages; continuation is a separate
                  // explicit instruction. The backend supplies the receipt.
                  void sendTurn(session.executionCheckpoint ? "/resume" : (locale === "es"
                    ? "Continúa tras revisar las propuestas aisladas. Comprueba el estado actual de los archivos."
                    : "Continue after isolated review. Verify the current state of the files."), false, []);
                }} />

              {/* Interactive Permission Approval Card */}
              {permissionReq && (
                <div className="permission-card">
                  <div className="permission-head">
                    <Shield size={16} className="u-warning" />
                    <span>
                      {locale === "es" ? "Permiso requerido:" : "Permission required:"} <strong>{permissionReq.toolName}</strong>
                    </span>
                  </div>
                  <pre className="permission-preview">{permissionReq.preview}</pre>
                  <div className="permission-actions">
                    <button
                      type="button"
                      className="btn-primary"
                      onClick={() => void handlePermission(true, false)}
                    >
                      {locale === "es" ? "Aprobar 1 vez" : "Approve once"}
                    </button>
                    {canAlwaysAllow(permissionReq.toolName) && (
                      <button
                        type="button"
                        className="btn-secondary"
                        onClick={() => void handlePermission(true, true)}
                      >
                        {locale === "es"
                          ? `Permitir siempre ${permissionReq.toolName} en esta sesión`
                          : `Always allow ${permissionReq.toolName} in this session`}
                      </button>
                    )}
                    <button
                      type="button"
                      className="btn-danger"
                      onClick={() => void handlePermission(false, false)}
                    >
                      {locale === "es" ? "Rechazar" : "Reject"}
                    </button>
                  </div>
                </div>
              )}

              {gpuBusyPrompt && (
                <div className="permission-card" style={{ borderColor: "color-mix(in srgb, var(--accent) 50%, transparent)" }}>
                  <div className="permission-head">
                    <Zap size={16} className="u-accent-fg" />
                    <span>{locale === "es" ? "El arnés está usando llama-server (GPU) ahora mismo" : "A harness is using llama-server (GPU) right now"}</span>
                  </div>
                  <div className="permission-actions">
                    <button
                      type="button"
                      className="btn-primary"
                      onClick={() => void sendTurn(gpuBusyPrompt, true)}
                    >
                      {locale === "es" ? "Detener arnés y enviar ahora" : "Stop harness and send now"}
                    </button>
                    <button
                      type="button"
                      className="btn-secondary"
                      onClick={() => setGpuBusyPrompt(null)}
                    >
                      {locale === "es" ? "Esperar" : "Wait"}
                    </button>
                  </div>
                </div>
              )}

              {error && (
                <div className="hw-error" role="alert">
                  <AlertCircle size={14} aria-hidden="true" className="hw-error-icon" />
                  <span className="hw-error-text">{error}</span>
                  <button
                    type="button"
                    className="hw-error-close"
                    aria-label={locale === "es" ? "Descartar error" : "Dismiss error"}
                    onClick={() => setError(null)}
                  >
                    <X size={12} aria-hidden="true" />
                  </button>
                </div>
              )}
              {isCurrentRunning && harnessProgress[session.id] && (
                <div className="agent-turn-status is-running" role="status">
                  <TurnSpinner />
                  <span className="agent-turn-status-label is-shimmer">{({
                    reasoning: locale === "es" ? "Razonando" : "Reasoning",
                    executing: locale === "es" ? "Ejecutando herramientas" : "Executing tools",
                    verifying: locale === "es" ? "Verificando" : "Verifying",
                    recovering: locale === "es" ? "Replanteando estrategia" : "Recovering strategy",
                  } as Record<string, string>)[harnessProgress[session.id].phase] ?? harnessProgress[session.id].phase}…</span>
                  <TurnElapsed />
                  {harnessProgress[session.id].task_title && (
                    <span className="agent-turn-status-detail" title={harnessProgress[session.id].task_title ?? undefined}>
                      {harnessProgress[session.id].task_title}
                    </span>
                  )}
                </div>
              )}
              {!isCurrentRunning && turnOutcomes[session.id] && turnOutcomes[session.id].status !== "completed" && (
                <div className="agent-turn-status" role="status">
                  <strong>{({
                    needs_input: locale === "es" ? "Necesita información" : "Input required",
                    blocked: locale === "es" ? "Ejecución bloqueada" : "Blocked",
                    incomplete: locale === "es" ? "Trabajo incompleto" : "Incomplete work",
                    unverified: locale === "es" ? "Sin verificar" : "Not verified",
                    cancelled: locale === "es" ? "Cancelado" : "Cancelled",
                    step_limit: locale === "es" ? "Límite de iteraciones" : "Iteration limit",
                    error: locale === "es" ? "Error de ejecución" : "Execution error",
                  } as Record<string, string>)[turnOutcomes[session.id].status] ?? turnOutcomes[session.id].status}</strong>
                  {turnOutcomes[session.id].summary && <span>{turnOutcomes[session.id].summary}</span>}
                </div>
              )}
            </div>
          </div>

          {showJumpToLatest && (
            <div className="agent-jump-latest">
              <button type="button" className="btn-secondary btn-xs" onClick={() => {
                stickToBottomRef.current = true;
                setShowJumpToLatest(false);
                const el = feedRef.current;
                if (el) el.scrollTop = el.scrollHeight;
              }}><ArrowDown size={14} /> {locale === "es" ? "Ir al último mensaje" : "Jump to latest"}</button>
            </div>
          )}
    </>
  );
}
