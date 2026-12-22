import { Notice } from "../Notice";
import { AgentHistory } from "../AgentHistory";
import { LoorsWordmark } from "../LoorsWordmark";
import { IsolatedChangeReview } from "../IsolatedChangeReview";
import {
  ArrowDown,
  Zap,
} from "lucide-react";
import { PermissionCard } from "./PermissionCard";
import { StarterPrompts } from "./StarterPrompts";
import { FileOpenerContext } from "./fileOpener";
import { TurnNav } from "./TurnNav";
import { TurnRecap } from "./TurnRecap";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";
import { TurnStatus } from "./TurnStatus";
import { Reveal, useFollowScroll } from "../../lib/motion";

export function WorkspaceFeed({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, session, error, setError, gpuBusyPrompt, setGpuBusyPrompt, copiedId, expandedThinking, expandedTools, turnOutcomes, savedShots, showJumpToLatest, setShowJumpToLatest, modelLoadProgress, runningTurns, isCurrentRunning, refreshWorkspaceDiff, permissionReq, feedRef, stickToBottomRef, activeSessionIdRef, sendTurn, handlePermission, retryUserMessage, assistantCopy, assistantUndo, assistantToggleThinking, assistantToggleTool, fileOpener } = ctx;
  const followFeed = useFollowScroll({
    feedRef, stickRef: stickToBottomRef, resetKey: session.id, active: isCurrentRunning,
    onStickChange: (stuck) => setShowJumpToLatest(!stuck),
  });
  return (
    <>
          <TurnNav key={`nav:${session.id}`} feedRef={feedRef} messages={session.messages} locale={locale}
            onLeaveEnd={() => { stickToBottomRef.current = false; setShowJumpToLatest(true); }} />
          <div
            className={`agent-feed-scroll${session.messages.length === 0 ? " is-empty" : ""}`}
            ref={feedRef}
          >
            <div className="agent-feed-inner">
              {session.messages.length === 0 && (
                <div className="agent-zero-minimal">
                  <LoorsWordmark className="agent-zero-logo" />
                  <StarterPrompts key={session.workspace} ctx={ctx} />
                </div>
              )}

              <FileOpenerContext.Provider value={fileOpener}>
                <AgentHistory key={`history:${session.id}`} sessionId={session.id} messages={session.messages} running={isCurrentRunning} locale={locale} modelPath={session.modelPath} expandedThinking={expandedThinking} copiedId={copiedId} modelLoadProgress={modelLoadProgress} awaitingCallId={permissionReq?.callId} expandedTools={expandedTools} savedShots={savedShots} onRetry={retryUserMessage} onCopy={assistantCopy} onToggleThinking={assistantToggleThinking} onToggleTool={assistantToggleTool} onUndo={assistantUndo} />
              </FileOpenerContext.Provider>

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
              <Reveal open={Boolean(permissionReq)} appear className="reveal--feed">
                {permissionReq && <PermissionCard key={permissionReq.requestId} request={permissionReq} locale={locale}
                  argsJson={session.messages.flatMap((m) => m.toolCalls).find((call) => call.id === permissionReq.callId)?.argsJson}
                  onDecide={(approved, always) => void handlePermission(approved, always)} />}
              </Reveal>

              {gpuBusyPrompt && (
                <div className="permission-card" style={{ borderColor: "color-mix(in srgb, var(--accent) 50%, transparent)" }}>
                  <div className="permission-head">
                    <Zap size={16} className="u-accent-fg" />
                    <span>{locale === "es" ? "Un arnés está usando el modelo local ahora mismo. Los modelos en la nube no esperan: elige uno para chatear a la vez." : "A harness is using the local model right now. Cloud models don't wait: pick one to chat at the same time."}</span>
                  </div>
                  <div className="permission-actions">
                    <button
                      type="button"
                      className="btn-primary"
                      onClick={() => void sendTurn(gpuBusyPrompt, true)}
                    >
                      {locale === "es" ? "Detener el arnés y enviar ahora" : "Stop the harness and send now"}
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
                <Notice onDismiss={() => setError(null)} dismissLabel={locale === "es" ? "Descartar error" : "Dismiss error"}>{error}</Notice>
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
              <TurnRecap key={`recap:${session.id}`} ctx={ctx} />
            </div>
          </div>

          <div className={`agent-jump-latest${showJumpToLatest ? " is-shown" : ""}`} inert={!showJumpToLatest || undefined}>
            <button type="button" className="btn-secondary btn-xs" onClick={followFeed}>
              <ArrowDown size={14} /> {locale === "es" ? "Ir al último mensaje" : "Jump to latest"}
            </button>
          </div>
          <TurnStatus ctx={ctx} />
    </>
  );
}
