// The agent composer, attachments and settings.

import { useEffect, useState } from "react";
import { AgentExecutionCheckpoint } from "../../AgentExecutionCheckpoint";
import { AgentModelList } from "../../AgentModelList";
import { AgentModelSearch } from "../../AgentModelSearch";
import { AgentModelPickerTrigger } from "../../AgentModelPickerTrigger";
import { AgentComposerActions } from "../../AgentComposerActions";
import { AgentComposerAttachments } from "../../AgentComposerAttachments";
import { AgentComposerInput } from "../../AgentComposerInput";
import { DictationButton } from "../../DictationButton";
import { Check, FileText, Paperclip, Plus, Search } from "lucide-react";
import { MessageQueueTray } from "../../ChatActivity";
import { type AgentCommand, type RuntimeBackendKind } from "../../../types/graph";
import { invoke } from "../../../lib/bridge";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";
import type { PermissionMode } from "../../../types/graph";
import { ConversationSettings } from "./ConversationSettings";
import { ComposerTuneMenu } from "./ComposerTuneMenu";
import { tr, type Locale } from "../../../translations/translate.ts";


/** Short name of a runtime backend for the chips. */
function backendShortName(bk: RuntimeBackendKind): string {
  return bk === "vulkan" ? "Vulkan" : bk === "metal" ? "Metal" : bk === "rocm" ? "ROCm" : bk === "auto" ? "Auto" : bk.toUpperCase();
}

/** The commands that come with Loors are described in the language of the interface. */
function describeCommand(command: AgentCommand, locale: Locale): string {
  if (command.source !== "loors") return command.description;
  if (command.name === "review") return tr(locale, "Review changes and report the problems they bring");
  if (command.name === "init") return tr(locale, "Write or improve the AGENTS.md of the project");
  return command.description;
}

export function ComposerInput({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const {
    locale,
    t,
    localModels,
    modelPickerOpen,
    setModelPickerOpen,
    modelPickerQuery,
    setModelPickerQuery,
    pendingAttachments,
    setPendingAttachments,
    attachMenuOpen,
    setAttachMenuOpen,
    session,
    input,
    setInput,
    workMode,
    setWorkMode,
    queuedMessages,
    setMessageQueue,
    pinnedModels,
    hiddenModels,
    showHiddenModels,
    setShowHiddenModels,
    collapsedModelGroups,
    setCollapsedModelGroups,
    pinQuery,
    pinResults,
    cloudProviders,
    installedBackends,
    autoBackend,
    selectedBackend,
    setSelectedBackend,
    openTuningModal,
    setActiveModelPath,
    stagingFiles,
    composerInputRef,
    workModes,
    composerPlaceholder,
    composerPrompt,
    runningTurns,
    isCurrentRunning,
    messageQueue,
    modelPickerRef,
    attachMenuRef,
    activeSessionIdRef,
    sessionRef,
    drafts,
    dispatchingQueues,
    activeModelMeta,
    groupedPickerModels,
    persistSession,
    togglePinModel,
    toggleHideModel,
    handlePickAttachFiles,
    stageExternalFiles,
    handleSearchPin,
    findProjectFiles,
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
              <AgentComposerInput inputRef={composerInputRef} value={input} placeholder={isCurrentRunning ? t("agent.composerQueuePlaceholder") : composerPlaceholder} label={composerPlaceholder} onChange={setInput} onFiles={(files) => void stageExternalFiles(files)} onSend={() => void sendTurn(composerPrompt())}
                loadCommands={() => invoke<AgentCommand[]>("list_agent_commands", { workspace: session.workspace || "" })}
                findFiles={(query) => findProjectFiles(query)}
                describe={(command) => describeCommand(command, locale)} />

              <div className="composer-bar">
                <div className="composer-left">
                <div className="composer-model-wrap" ref={attachMenuRef}>
                  <button
                    type="button"
                    className={`composer-plus-btn ${attachMenuOpen ? "active" : ""}`}
                    aria-label={tr(locale, "Attach files")}
                    title={tr(locale, "Attach files")}
                    aria-expanded={attachMenuOpen}
                    onClick={() => setAttachMenuOpen((v) => !v)}
                  >
                    <Plus size={14} />
                  </button>

                  {attachMenuOpen && (
                    <div className="composer-pin-popover">
                      <button
                        type="button"
                        className="attach-menu-action"
                        onClick={() => {
                          setAttachMenuOpen(false);
                          void handlePickAttachFiles();
                        }}
                      >
                        <Paperclip size={14} />
                        <span>
                          {tr(locale, "Choose files…")}
                        </span>
                      </button>
                      <p className="attachment-help">
                        {tr(locale, "Drop files into the chat or paste a screenshot with Ctrl+V.")}
                      </p>
                      <div className="model-pop-search">
                        <Search size={14} />
                        <input
                          type="text"
                          autoFocus
                          placeholder={
                            tr(locale, "Pin a project file…")
                          }
                          value={pinQuery}
                          onChange={(e) => void handleSearchPin(e.target.value)}
                        />
                      </div>
                      <div className="composer-pin-results">
                        {pinResults.length === 0 ? (
                          <div className="muted-empty" style={{ padding: 10 }}>
                            {!session.workspace || session.workspace === "."
                              ? (tr(locale, "This conversation has no project. Pick one in the sidebar to pin its files."))
                              : tr(locale, "No matching files in this project.")}
                          </div>
                        ) : (
                          pinResults.map((rel) => {
                            const pinned = session.pinnedFiles.includes(rel);
                            return (
                              <button
                                key={rel}
                                type="button"
                                className={`pin-result-item ${pinned ? "is-pinned" : ""}`}
                                onClick={() => togglePinFile(rel)}
                              >
                                <FileText size={12} />
                                <span className="truncate-text u-flex-1">
                                  {rel}
                                </span>
                                {pinned && <Check size={12} />}
                              </button>
                            );
                          })
                        )}
                      </div>
                    </div>
                  )}
                </div>

                  <span className="composer-sep" aria-hidden="true" />
                  <div className="composer-model-wrap" ref={modelPickerRef}>
                    <AgentModelPickerTrigger modelPath={session.modelPath} cloudProviders={cloudProviders} activeModelMeta={activeModelMeta} chooseLabel={t("agent.chooseModel")} modelPickerOpen={modelPickerOpen} onToggle={() => setModelPickerOpen(prev => !prev)} />

                    {modelPickerOpen && (
                      <div className="model-popover">
                        <AgentModelSearch query={modelPickerQuery} onQuery={setModelPickerQuery} hiddenCount={hiddenModels.length} showHidden={showHiddenModels} onToggleHidden={() => setShowHiddenModels(v => !v)} onClose={() => setModelPickerOpen(false)} label={t("agent.searchModel")} locale={locale} />

                        <AgentModelList modelPath={session.modelPath} cloudProviders={cloudProviders} localModels={localModels} groupedPickerModels={groupedPickerModels} modelPickerQuery={modelPickerQuery} pinnedModels={pinnedModels} hiddenModels={hiddenModels} showHiddenModels={showHiddenModels} collapsedModelGroups={collapsedModelGroups} locale={locale} onSelect={path => { if (runningTurns.current.has(session.id)) return; void persistSession({ ...sessionRef.current, modelPath: path }).then(saved => { if (saved && activeSessionIdRef.current === session.id && sessionRef.current.modelPath === path) setActiveModelPath(path); }); setModelPickerOpen(false); }} onToggleGroup={(key, collapsed) => setCollapsedModelGroups(prev => ({ ...prev, [key]: collapsed }))} togglePinModel={togglePinModel} toggleHideModel={toggleHideModel} onOpenSettings={path => { setModelPickerOpen(false); openTuningModal(path); }} />

                        <div className="model-pop-runtime-bar">
                          <span className="model-pop-runtime-label">{tr(locale, "Runtime")}</span>
                          <div className="model-pop-runtime-chips">
                            {(["auto", ...installedBackends] as RuntimeBackendKind[])
                              .filter((v, i, arr) => arr.indexOf(v) === i)
                              .map((bk) => (
                                <button
                                  key={bk}
                                  type="button"
                                  className={`runtime-chip-btn ${selectedBackend === bk ? "active" : ""}`}
                                  onClick={() => setSelectedBackend(bk)}
                                >
                                  {bk === "auto"
                                    ? autoBackend ? `Auto · ${backendShortName(autoBackend)}` : "Auto"
                                    : backendShortName(bk)}
                                </button>
                              ))}
                          </div>
                        </div>

                        <div className="model-pop-footer u-row-6">
                          <button
                            type="button"
                            className="model-pop-hub-btn u-flex-1"
                            onClick={() => {
                              setModelPickerOpen(false);
                              window.dispatchEvent(
                                new CustomEvent("loors:open-models-modal")
                              );
                            }}
                          >
                            {t("agent.localModelsBtn")}
                          </button>
                          <button
                            type="button"
                            className="model-pop-hub-btn u-flex-1"
                            onClick={() => {
                              setModelPickerOpen(false);
                              window.dispatchEvent(
                                new CustomEvent("loors:open-models-modal", {
                                  detail: { tab: "cloud" },
                                })
                              );
                            }}
                          >
                            {t("agent.cloudApisBtn")}
                          </button>
                        </div>
                      </div>
                    )}
                  </div>

                </div>

                <div className="composer-right">
                <ComposerTuneMenu
                  workMode={workMode}
                  workModes={workModes}
                  onWorkMode={setWorkMode}
                  effort={session.reasoningEffort ?? "medium"}
                  modelPath={session.modelPath}
                  onEffort={(next) => void persistSession({ ...sessionRef.current, reasoningEffort: next })}
                  permission={session.permissionMode}
                  pendingPermission={pendingForSession}
                  onPermission={(mode) => {
                    if (isCurrentRunning) {
                      setPendingMode(mode === session.permissionMode ? null : { sessionId: session.id, mode });
                      return;
                    }
                    setPendingMode(null);
                    void persistSession({ ...sessionRef.current, permissionMode: mode });
                  }}
                />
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
