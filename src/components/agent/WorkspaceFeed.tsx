/** The scrolling part of a conversation. */

import { Notice } from "../Notice";
import { AgentHistory } from "../AgentHistory";
import { LoorsWordmark } from "../LoorsWordmark";
import { IsolatedChangeReview } from "../IsolatedChangeReview";
import {
  ArrowDown,
  Zap,
} from "lucide-react";
import { PermissionCard } from "./PermissionCard";
import { FileOpenerContext } from "./fileOpener";
import { TurnNav } from "./TurnNav";
import { TurnRecap } from "./TurnRecap";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";
import { TurnStatus } from "./TurnStatus";
import { Reveal, useFollowScroll } from "../../lib/motion";
import { tr } from "../../translations/translate.ts";

export function WorkspaceFeed({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, session, error, setError, gpuBusyPrompt, setGpuBusyPrompt, copiedId, expandedThinking, expandedTools, turnOutcomes, savedShots, showJumpToLatest, setShowJumpToLatest, modelLoadProgress, runningTurns, isCurrentRunning, refreshWorkspaceDiff, permissionReq, feedRef, stickToBottomRef, activeSessionIdRef, sendTurn, handlePermission, retryUserMessage, fromUserMessage, assistantCopy, assistantUndo, assistantToggleThinking, assistantToggleTool, fileOpener } = ctx;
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
                </div>
              )}

              <FileOpenerContext.Provider value={fileOpener}>
                <AgentHistory key={`history:${session.id}`} sessionId={session.id} messages={session.messages} running={isCurrentRunning} locale={locale} modelPath={session.modelPath} expandedThinking={expandedThinking} copiedId={copiedId} modelLoadProgress={modelLoadProgress} awaitingCallId={permissionReq?.callId} expandedTools={expandedTools} savedShots={savedShots} onRetry={retryUserMessage} onFrom={fromUserMessage} onCopy={assistantCopy} onToggleThinking={assistantToggleThinking} onToggleTool={assistantToggleTool} onUndo={assistantUndo} />
              </FileOpenerContext.Provider>

              <IsolatedChangeReview key={`review:${session.id}`} sessionId={session.id} running={isCurrentRunning}
                awaitingReview={Boolean(session.messages[session.messages.length - 1]?.toolCalls?.some(call => call.status === "pending_review"))}
                locale={locale} onApplied={() => {
                  void refreshWorkspaceDiff(session.id, session.workspace);
                }} onContinue={() => {
                  if (activeSessionIdRef.current !== session.id || runningTurns.current.has(session.id)) return;
                  // Preserve queued messages; continuation is a separate
                  // explicit instruction. The backend supplies the receipt.
                  void sendTurn(session.executionCheckpoint ? "/resume" : (tr(locale, "Continue after isolated review. Verify the current state of the files.")), false, []);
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
                    <span>{tr(locale, "A harness is using the local model right now. Cloud models don't wait: pick one to chat at the same time.")}</span>
                  </div>
                  <div className="permission-actions">
                    <button
                      type="button"
                      className="btn-primary"
                      onClick={() => void sendTurn(gpuBusyPrompt, true)}
                    >
                      {tr(locale, "Stop the harness and send now")}
                    </button>
                    <button
                      type="button"
                      className="btn-secondary"
                      onClick={() => setGpuBusyPrompt(null)}
                    >
                      {tr(locale, "Wait")}
                    </button>
                  </div>
                </div>
              )}

              {error && (
                <Notice onDismiss={() => setError(null)} dismissLabel={tr(locale, "Dismiss error")}>{error}</Notice>
              )}
              {!isCurrentRunning && turnOutcomes[session.id] && turnOutcomes[session.id].status !== "completed" && (
                <div className="agent-turn-status" role="status">
                  <strong>{({
                    needs_input: tr(locale, "Input required"),
                    blocked: tr(locale, "Blocked"),
                    incomplete: tr(locale, "Incomplete work"),
                    unverified: tr(locale, "Not verified"),
                    cancelled: tr(locale, "Cancelled"),
                    step_limit: tr(locale, "Iteration limit"),
                    error: tr(locale, "Execution error"),
                  } as Record<string, string>)[turnOutcomes[session.id].status] ?? turnOutcomes[session.id].status}</strong>
                  {turnOutcomes[session.id].summary && <span>{turnOutcomes[session.id].summary}</span>}
                </div>
              )}
              <TurnRecap key={`recap:${session.id}`} ctx={ctx} />
            </div>
          </div>

          <div className={`agent-jump-latest${showJumpToLatest ? " is-shown" : ""}`} inert={!showJumpToLatest || undefined}>
            <button type="button" className="btn-secondary btn-xs" onClick={followFeed}>
              <ArrowDown size={14} /> {tr(locale, "Jump to latest")}
            </button>
          </div>
          <TurnStatus ctx={ctx} />
    </>
  );
}
