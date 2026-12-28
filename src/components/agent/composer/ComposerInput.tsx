import { useEffect, useState } from "react";
import { AgentExecutionCheckpoint } from "../../AgentExecutionCheckpoint";
import { AgentLimitSettings } from "../../AgentLimitSettings";
import { AgentPermissionPicker } from "../../AgentPermissionPicker";
import { AgentModelList } from "../../AgentModelList";
import { AgentModelSearch } from "../../AgentModelSearch";
import { AgentModelPickerTrigger } from "../../AgentModelPickerTrigger";
import { AgentComposerActions } from "../../AgentComposerActions";
import { AgentComposerAttachments } from "../../AgentComposerAttachments";
import { AgentComposerInput } from "../../AgentComposerInput";
import { DictationButton } from "../../DictationButton";
import { Check, ChevronUp, FileText, Paperclip, Plus, Search, Settings } from "lucide-react";
import { MessageQueueTray, ReasoningEffortSelect } from "../../ChatActivity";
import { type RuntimeBackendKind } from "../../../types/graph";
import { invoke } from "../../../lib/bridge";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";
import type { PermissionMode } from "../../../types/graph";
import { ProviderUsageSection } from "./ProviderUsageSection";
import { cloudProviderOf, useProviderUsage } from "./providerUsage";


/** Short name of a runtime backend for the chips. */
function backendShortName(bk: RuntimeBackendKind): string {
  return bk === "vulkan" ? "Vulkan" : bk === "metal" ? "Metal" : bk === "rocm" ? "ROCm" : bk === "auto" ? "Auto" : bk.toUpperCase();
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
    compactPopoverOpen,
    setCompactPopoverOpen,
    setCompactDraft,
    permMenuOpen,
    setPermMenuOpen,
    skills,
    session,
    input,
    setInput,
    workMode,
    setWorkMode,
    workModeMenuOpen,
    setWorkModeMenuOpen,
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
    workModeMenuRef,
    workModeButtonRef,
    workModeLabel,
    workModes,
    activeWorkMode,
    WorkModeIcon,
    composerPlaceholder,
    composerPrompt,
    runningTurns,
    isCurrentRunning,
    messageQueue,
    modelPickerRef,
    attachMenuRef,
    compactPopoverRef,
    permMenuRef,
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
    togglePinFile,
    sendTurn,
    handleStop,
    usage,
    effectiveMaxTokens,
    modelDefaultCompact,
    inheritedCompact,
    compactKey,
    shownCompactTokens,
    compactPct,
    commitCompactThreshold,
    usedPct,
    formatTokens,
    contextLabel,
    contextLevel,
    contextHint,
    compactLabel,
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
  const usageProviderId = cloudProviderOf(session.modelPath);
  const usageProvider = cloudProviders.find((provider) => provider.id === usageProviderId);
  const providerUsage = useProviderUsage(usageProviderId, compactPopoverOpen ? 5000 : 30000);
  const limitReached = Boolean(providerUsage?.limitReached);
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
                <div className="composer-model-wrap" ref={attachMenuRef}>
                  <button
                    type="button"
                    className={`composer-plus-btn ${attachMenuOpen ? "active" : ""}`}
                    aria-label={locale === "es" ? "Adjuntar archivos" : "Attach files"}
                    title={locale === "es" ? "Adjuntar archivos" : "Attach files"}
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
                          {locale === "es"
                            ? "Elegir archivos…"
                            : "Choose files…"}
                        </span>
                      </button>
                      <p className="attachment-help">
                        {locale === "es"
                          ? "Arrastra archivos al chat o pega una captura con Ctrl+V."
                          : "Drop files into the chat or paste a screenshot with Ctrl+V."}
                      </p>
                      <div className="model-pop-search">
                        <Search size={14} />
                        <input
                          type="text"
                          autoFocus
                          placeholder={
                            locale === "es"
                              ? "Fijar archivo del proyecto…"
                              : "Pin a project file…"
                          }
                          value={pinQuery}
                          onChange={(e) => void handleSearchPin(e.target.value)}
                        />
                      </div>
                      <div className="composer-pin-results">
                        {pinResults.length === 0 ? (
                          <div className="muted-empty" style={{ padding: 10 }}>
                            {!session.workspace || session.workspace === "."
                              ? (locale === "es"
                                ? "Esta conversación no tiene proyecto. Elige uno en la barra lateral para fijar sus archivos."
                                : "This conversation has no project. Pick one in the sidebar to pin its files.")
                              : locale === "es"
                                ? "Sin archivos que coincidan en el proyecto."
                                : "No matching files in this project."}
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

                        <AgentModelList modelPath={session.modelPath} cloudProviders={cloudProviders} localModels={localModels} groupedPickerModels={groupedPickerModels} modelPickerQuery={modelPickerQuery} pinnedModels={pinnedModels} hiddenModels={hiddenModels} showHiddenModels={showHiddenModels} collapsedModelGroups={collapsedModelGroups} locale={locale} onSelect={path => { if (runningTurns.current.has(session.id)) return; void persistSession({ ...sessionRef.current, modelPath: path }).then(saved => { if (saved && activeSessionIdRef.current === session.id && sessionRef.current.modelPath === path) setActiveModelPath(path); }); setModelPickerOpen(false); }} onToggleGroup={(key, collapsed) => setCollapsedModelGroups(prev => ({ ...prev, [key]: collapsed }))} togglePinModel={togglePinModel} toggleHideModel={toggleHideModel} />

                        <div className="model-pop-runtime-bar">
                          <span className="model-pop-runtime-label">Runtime</span>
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

                        {session.modelPath && (
                          <button
                            type="button"
                            className="model-pop-tuning"
                            onClick={() => {
                              setModelPickerOpen(false);
                              openTuningModal(session.modelPath);
                            }}
                          >
                            <Settings size={14} />
                            {locale === "es" ? "Ajustes de inferencia" : "Inference settings"}
                          </button>
                        )}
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
                <div className="composer-tune-group" role="group" aria-label={locale === "es" ? "Esfuerzo, modo y permisos" : "Effort, mode and permissions"}>
                <ReasoningEffortSelect
                  value={session.reasoningEffort ?? "medium"}
                  modelPath={session.modelPath}
                  onChange={(next) =>
                    void persistSession({ ...sessionRef.current, reasoningEffort: next })
                  }
                />
                <div className="effort-pop-wrap" ref={workModeMenuRef}>
                  <button
                    ref={workModeButtonRef}
                    type="button"
                    className={`composer-env-pill ${workModeMenuOpen ? "is-open" : ""}`}
                    aria-label={`${workModeLabel}: ${activeWorkMode.label}`}
                    aria-expanded={workModeMenuOpen}
                    title={workModeLabel}
                    onClick={() => {
                      setPermMenuOpen(false);
                      setWorkModeMenuOpen((open) => !open);
                    }}
                  >
                    <WorkModeIcon size={12} />
                    <span>{activeWorkMode.label}</span>
                    <ChevronUp size={12} className="effort-pill-chev" />
                  </button>
                  {workModeMenuOpen && (
                    <div className="effort-popover composer-work-mode-menu" role="group" aria-label={workModeLabel}>
                      <div className="effort-popover-title">{workModeLabel}</div>
                      {workModes.map(({ id, label, icon: Icon, description }) => (
                        <button key={id} type="button" aria-pressed={id === workMode}
                          className={`effort-pop-item ${id === workMode ? "active" : ""}`}
                          onClick={() => {
                            setWorkMode(id);
                            setWorkModeMenuOpen(false);
                            workModeButtonRef.current?.focus();
                          }}>
                          <Icon size={14} />
                          <span className="effort-pop-item-text">
                            <span className="effort-pop-item-label">{label}</span>
                            <span className="effort-pop-item-desc">{description}</span>
                          </span>
                          {id === workMode && <Check size={12} />}
                        </button>
                      ))}
                    </div>
                  )}
                </div>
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
                <div className="composer-model-wrap" ref={compactPopoverRef}>
                  <button
                    type="button"
                    className={`ctx-trigger-btn tabular-nums ${compactPopoverOpen ? "active" : ""} ${limitReached ? "has-limit" : ""}`}
                    aria-expanded={compactPopoverOpen}
                    aria-label={locale === "es" ? "Ajustes de la conversación" : "Conversation settings"}
                    title={usage ? `${contextLabel} · ≈ ${formatTokens(usage.used_tokens)} / ${formatTokens(effectiveMaxTokens)} tokens` : contextLabel}
                    onClick={() => setCompactPopoverOpen((v) => !v)}
                  >
                    <Settings size={14} aria-hidden="true" />
                    {limitReached && <span className="ctx-limit-dot" aria-hidden="true" />}
                  </button>

                  {compactPopoverOpen && (
                    <div className="compact-popover cs-popover" role="dialog" aria-label={locale === "es" ? "Ajustes de la conversación" : "Conversation settings"}>
                      <div className="cs-title">{locale === "es" ? "Ajustes de la conversación" : "Conversation settings"}</div>

                      <section className="cs-section" data-level={contextLevel} title={contextHint}>
                        <div className="cs-section-label">{contextLabel}</div>
                        <div className="cs-usage tabular-nums">
                          <span className="cs-usage-num">{formatTokens(usage?.used_tokens ?? 0)}</span>
                          {effectiveMaxTokens > 0 && <span className="cs-usage-max">/ {formatTokens(effectiveMaxTokens)} tokens</span>}
                          {effectiveMaxTokens > 0 && usage && <span className="cs-usage-pct">{Math.round(usedPct)}%</span>}
                        </div>
                        <div className="context-track" aria-hidden="true">
                          <span className="context-fill" style={{ width: `${Math.min(100, usedPct)}%` }} />
                          {effectiveMaxTokens > 0 && (
                            <span className="context-marker" style={{ left: `${compactPct}%` }} />
                          )}
                        </div>
                        {effectiveMaxTokens > 0 && (
                          <div className="cs-compact">
                            <div className="cs-row">
                              <label className="cs-row-title" htmlFor="session-compaction">{compactLabel}</label>
                              <span className="cs-readout tabular-nums">{Math.round(compactPct)}% · {formatTokens(shownCompactTokens)}</span>
                            </div>
                            <input
                              id="session-compaction"
                              className="context-threshold-slider"
                              type="range"
                              min={1}
                              max={effectiveMaxTokens}
                              step={1}
                              value={Math.max(1, shownCompactTokens)}
                              aria-valuetext={`${Math.round(compactPct)}% · ${formatTokens(shownCompactTokens)} tokens`}
                              disabled={isCurrentRunning}
                              onChange={(event) => setCompactDraft({ key: compactKey, tokens: event.currentTarget.valueAsNumber })}
                              onPointerUp={(event) => commitCompactThreshold(event.currentTarget.valueAsNumber)}
                              onKeyUp={(event) => commitCompactThreshold(event.currentTarget.valueAsNumber)}
                              onBlur={(event) => commitCompactThreshold(event.currentTarget.valueAsNumber)}
                            />
                            <div className="cs-row">
                              <span className="cs-desc">{locale === "es" ? "Al llegar aquí se resume el historial." : "History is summarized when it reaches this point."}</span>
                              <button
                                type="button"
                                className={`sheet-pill-toggle ${inheritedCompact ? "active" : ""}`}
                                aria-pressed={inheritedCompact}
                                disabled={isCurrentRunning}
                                onClick={() => {
                                  setCompactDraft(null);
                                  void persistSession({ ...sessionRef.current, compactAtTokens: 0 });
                                }}
                              >
                                {modelDefaultCompact ? (locale === "es" ? "Del modelo" : "Model default") : "Auto · 75%"}
                              </button>
                            </div>
                          </div>
                        )}
                      </section>

                      {usageProviderId && (
                        <ProviderUsageSection usage={providerUsage} provider={usageProvider} locale={locale} />
                      )}

                      <section className="cs-section">
                        <label className="cs-row cs-switch-row">
                          <span className="cs-row-text">
                            <span className="cs-row-title">{locale === "es" ? "Búsqueda en el proyecto (RAG)" : "Project search (RAG)"}</span>
                            <span className="cs-desc">{locale === "es"
                              ? "Añade un mapa del proyecto y permite buscar fragmentos relevantes en sus archivos."
                              : "Adds a project map and lets the agent search for relevant snippets in its files."}</span>
                          </span>
                          <input
                            type="checkbox"
                            className="cs-switch"
                            role="switch"
                            checked={session.useRag}
                            onChange={(e) => void persistSession({ ...session, useRag: e.target.checked })}
                          />
                        </label>
                      </section>

                      <AgentLimitSettings
                        key={session.id}
                        limits={session.agentLimits}
                        disabled={isCurrentRunning}
                        onSave={(agentLimits) => {
                          const current = sessionRef.current;
                          if (current.id === session.id) void persistSession({ ...current, agentLimits });
                        }}
                      />

                      {skills.length > 0 && (
                        <section className="cs-section">
                          <div className="cs-section-label">{locale === "es" ? "Skills de la conversación" : "Conversation skills"}</div>
                          <div className="cs-skills">
                            {skills.map((sk) => {
                              const checked = session.enabledSkills.includes(sk.path);
                              return (
                                <label key={sk.path} className="cs-row cs-switch-row" title={sk.description}>
                                  <span className="cs-row-title truncate-text">{sk.name === "architect-loopy"
                                    ? locale === "es" ? "Guía antigua de flujos de trabajo" : "Legacy workflow guide"
                                    : sk.name}</span>
                                  <input
                                    type="checkbox"
                                    className="cs-switch"
                                    role="switch"
                                    checked={checked}
                                    onChange={() => {
                                      const next = checked
                                        ? session.enabledSkills.filter((p) => p !== sk.path)
                                        : [...session.enabledSkills, sk.path];
                                      void persistSession({ ...session, enabledSkills: next });
                                    }}
                                  />
                                </label>
                              );
                            })}
                          </div>
                        </section>
                      )}
                    </div>
                  )}
                </div>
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
