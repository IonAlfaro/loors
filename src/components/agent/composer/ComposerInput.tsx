/** The message box with its attachments, queued messages and dictation. */

import { useEffect, useState } from "react";
import { AgentExecutionCheckpoint } from "../../AgentExecutionCheckpoint";
import { AgentPermissionPicker } from "../../AgentPermissionPicker";
import { AgentComposerActions } from "../../AgentComposerActions";
import { AgentComposerAttachments } from "../../AgentComposerAttachments";
import { AgentComposerInput } from "../../AgentComposerInput";
import { DictationButton } from "../../DictationButton";
import { MessageQueueTray, ReasoningEffortSelect } from "../../ChatActivity";
import { invoke } from "../../../lib/bridge";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";
import type { PermissionMode } from "../../../types/graph";
import { tr } from "../../../translations/translate.ts";
import { AttachMenu } from "./AttachMenu";
import { ModelPicker } from "./ModelPicker";
import { WorkModeMenu } from "./WorkModeMenu";
import { ConversationSettings } from "./ConversationSettings";
export function ComposerInput({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const {
    locale,
    t,
    pendingAttachments,
    setPendingAttachments,
    permMenuOpen,
    setPermMenuOpen,
    session,
    input,
    setInput,
    setWorkModeMenuOpen,
    queuedMessages,
    setMessageQueue,
    stagingFiles,
    composerInputRef,
    composerPlaceholder,
    composerPrompt,
    runningTurns,
    isCurrentRunning,
    messageQueue,
    permMenuRef,
    activeSessionIdRef,
    sessionRef,
    drafts,
    dispatchingQueues,
    persistSession,
    stageExternalFiles,
    togglePinFile,
    sendTurn,
    handleStop,
  } = ctx;
  // A mode picked while a response runs cannot be saved yet (the session is locked until the turn
  // ends), so it waits here and is saved the moment the turn finishes.
  const [pendingMode, setPendingMode] = useState<{ sessionId: string; mode: PermissionMode } | null>(null);
  const pendingForSession = pendingMode?.sessionId === session.id ? pendingMode.mode : null;
  useEffect(() => {
    if (!pendingMode || pendingMode.sessionId !== session.id || isCurrentRunning) return;
    const { mode } = pendingMode;
    void persistSession({ ...sessionRef.current, permissionMode: mode }).then((saved) => {
      // A queued message may have started the next turn already; keep waiting for that one.
      if (saved) setPendingMode((current) => (current === pendingMode ? null : current));
    });
  }, [pendingMode, session.id, isCurrentRunning, persistSession, sessionRef]);
  return (
    <>
            <div className="floating-composer">
              <MessageQueueTray
                items={messageQueue}
                isBusy={isCurrentRunning}
                onRemove={(id) => {
                  if (messageQueue.some((q) => q.id === id && q.steering)) {
                    void invoke("unsteer_agent_turn", { sessionId: session.id, messageId: id }).catch(() => {});
                  }
                  setMessageQueue((prev) => prev.filter((q) => q.id !== id));
                }}
                onRunNext={() => {
                  const id = session.id;
                  if (activeSessionIdRef.current !== id || runningTurns.current.has(id)) return;
                  const next = queuedMessages.find(item => item.sessionId === id && !item.steering);
                  if (!next) return;
                  const target = sessionRef.current;
                  if (target.id !== id || !target.modelPath) return;
                  if (dispatchingQueues.current.has(id)) return;
                  dispatchingQueues.current.add(id);
                  void sendTurn(next.text, false, next.attachments ?? [], target, next).finally(() => dispatchingQueues.current.delete(id));
                }}
              />
              <AgentComposerAttachments pendingAttachments={pendingAttachments} pinnedFiles={session.pinnedFiles} stagingFiles={!!stagingFiles} locale={locale} onRemove={att => setPendingAttachments(prev => prev.filter(x => x !== att))} onUnpin={rel => void togglePinFile(rel)} />

              {!isCurrentRunning && ctx.todoItems.length === 0 && (
                <AgentExecutionCheckpoint checkpoint={session.executionCheckpoint} workspace={session.workspace}
                  locale={locale} disabled={!session.modelPath || Boolean(input.trim()) || pendingAttachments.length > 0}
                  onContinue={(command) => void sendTurn(command, false, [])} />
              )}
              <AgentComposerInput inputRef={composerInputRef} value={input} placeholder={isCurrentRunning ? t("agent.composerQueuePlaceholder") : composerPlaceholder} label={composerPlaceholder} onChange={setInput} onFiles={(files) => void stageExternalFiles(files)} onSend={() => void sendTurn(composerPrompt())} />

              <div className="composer-bar">
                <div className="composer-left">
                <AttachMenu ctx={ctx} />

                  <span className="composer-sep" aria-hidden="true" />
                  <ModelPicker ctx={ctx} />

                </div>

                <div className="composer-right">
                <div className="composer-tune-group" role="group" aria-label={tr(locale, "Effort, mode and permissions")}>
                <ReasoningEffortSelect
                  value={session.reasoningEffort ?? "medium"}
                  modelPath={session.modelPath}
                  onChange={(next) =>
                    void persistSession({ ...sessionRef.current, reasoningEffort: next })
                  }
                />
                <WorkModeMenu ctx={ctx} />
                <div className="effort-pop-wrap" ref={permMenuRef}>
                  <AgentPermissionPicker mode={session.permissionMode} pendingMode={pendingForSession} permMenuOpen={permMenuOpen} onToggle={() => { setWorkModeMenuOpen(false); setPermMenuOpen(v => !v); }} onSelect={mode => {
                    setPermMenuOpen(false);
                    if (isCurrentRunning) {
                      setPendingMode(mode === session.permissionMode ? null : { sessionId: session.id, mode });
                      return;
                    }
                    setPendingMode(null);
                    void persistSession({ ...sessionRef.current, permissionMode: mode });
                  }} />
                </div>
                </div>
                <ConversationSettings ctx={ctx} />
                  <DictationButton buttonClass="composer-plus-btn" inputRef={composerInputRef} onDictated={(place) => {
                    if (activeSessionIdRef.current === session.id) {
                      setInput(place);
                      return;
                    }
                    // Another conversation was opened meanwhile: it waits in the draft of this one.
                    const draft = drafts.current.get(session.id) ?? { text: "", attachments: [] };
                    drafts.current.set(session.id, { ...draft, text: place(draft.text) });
                  }} />
                  <AgentComposerActions running={isCurrentRunning} hasContent={Boolean(input.trim() || pendingAttachments.length)} hasModel={Boolean(session.modelPath)} locale={locale} onStop={() => void handleStop()} onSend={() => void sendTurn(composerPrompt())} />
                </div>
              </div>
            </div>
    </>
  );
}
