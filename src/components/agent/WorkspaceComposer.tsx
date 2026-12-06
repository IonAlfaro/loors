import { AgentExecutionCheckpoint } from "../AgentExecutionCheckpoint";
import { AgentLimitSettings } from "../AgentLimitSettings";
import { AgentPermissionPicker } from "../AgentPermissionPicker";
import { AgentModelList } from "../AgentModelList";
import { AgentModelSearch } from "../AgentModelSearch";
import { AgentModelPickerTrigger } from "../AgentModelPickerTrigger";
import { AgentComposerActions } from "../AgentComposerActions";
import { AgentComposerAttachments } from "../AgentComposerAttachments";
import { AgentComposerInput } from "../AgentComposerInput";
import {
  Check,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Copy,
  FileText,
  Folder,
  Paperclip,
  Plus,
  Search,
  Settings,
  X,
} from "lucide-react";
import { MarkdownContent, MessageQueueTray, ReasoningEffortSelect } from "../ChatActivity";
import { type RuntimeBackendKind } from "../../types/graph";
import { saveAgentAuxMap, normWs } from "./agentHelpers";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";

export function WorkspaceComposer({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, t, projects, localModels, modelPickerOpen, setModelPickerOpen, modelPickerQuery, setModelPickerQuery, pendingAttachments, setPendingAttachments, attachMenuOpen, setAttachMenuOpen, compactPopoverOpen, setCompactPopoverOpen, setCompactDraft, wsMenuOpen, setWsMenuOpen, permMenuOpen, setPermMenuOpen, todoItems, setTodoItems, todoCollapsed, setTodoCollapsed, selectedQuestionOpts, setSelectedQuestionOpts, customQuestionAnswer, setCustomQuestionAnswer, activeArtifact, setActiveArtifact, artifactExpanded, setArtifactExpanded, skills, session, input, setInput, workMode, setWorkMode, workModeMenuOpen, setWorkModeMenuOpen, queuedMessages, setMessageQueue, pinnedModels, hiddenModels, showHiddenModels, setShowHiddenModels, collapsedModelGroups, setCollapsedModelGroups, copiedId, pinQuery, pinResults, cloudProviders, installedBackends, selectedBackend, setSelectedBackend, openTuningModal, setActiveModelPath, todosBySession, artifactsBySession, stagingFiles, composerInputRef, workModeMenuRef, workModeButtonRef, workModeLabel, workModes, activeWorkMode, WorkModeIcon, composerPlaceholder, composerPrompt, runningTurns, isCurrentRunning, messageQueue, pendingQuestion, modelPickerRef, attachMenuRef, compactPopoverRef, wsMenuRef, permMenuRef, activeSessionIdRef, sessionRef, dispatchingQueues, activeModelMeta, groupedPickerModels, persistSession, togglePinModel, toggleHideModel, handlePickWorkspace, handlePickAttachFiles, stageExternalFiles, handleSearchPin, togglePinFile, sendTurn, handleStop, answerQuestion, copyText, usage, effectiveMaxTokens, modelDefaultCompact, inheritedCompact, compactKey, shownCompactTokens, compactPct, commitCompactThreshold, usedPct, formatTokens, contextLabel, contextLevel, contextHint, compactTokens, compactLabel, activeWsShort } = ctx;
  return (
    <>
          <div className="composer-wrap">
            {pendingQuestion && (
              <div
                style={{
                  marginBottom: 8,
                  padding: "12px 14px",
                  borderRadius: 10,
                  background: "var(--bg-surface-1)",
                  border: "1px solid var(--accent)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                  <strong style={{ fontSize: 13 }}>{pendingQuestion.question}</strong>
                  <button
                    type="button"
                    className="icon-btn"
                    title="Dismiss"
                    onClick={() => {
                      void answerQuestion(session.id, pendingQuestion, []);
                    }}
                  >
                    <X size={14} />
                  </button>
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                  {pendingQuestion.options.map((opt) => {
                    const selected = selectedQuestionOpts.includes(opt);
                    return (
                      <button
                        key={opt}
                        type="button"
                        className={selected ? "btn-primary btn-xs" : "btn-secondary btn-xs"}
                        onClick={() => {
                          if (!pendingQuestion.allowMultiple) {
                            void answerQuestion(session.id, pendingQuestion, [opt]);
                          } else {
                            setSelectedQuestionOpts((prev) =>
                              prev.includes(opt) ? prev.filter((x) => x !== opt) : [...prev, opt]
                            );
                          }
                        }}
                      >
                        {opt}
                      </button>
                    );
                  })}
                </div>
                <div className="u-row-6">
                  <input
                    type="text"
                    placeholder="Or type a custom answer..."
                    value={customQuestionAnswer}
                    onChange={(e) => setCustomQuestionAnswer(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && (customQuestionAnswer.trim() || selectedQuestionOpts.length > 0)) {
                        const answers = [
                          ...selectedQuestionOpts,
                          ...(customQuestionAnswer.trim() ? [customQuestionAnswer.trim()] : []),
                        ];
                        void answerQuestion(session.id, pendingQuestion, answers);
                      }
                    }}
                    style={{ flex: 1, fontSize: 12, padding: "5px 8px", borderRadius: 6, background: "var(--bg-surface-2)", border: "1px solid var(--border-subtle)", color: "var(--text-primary)" }}
                  />
                  <button
                    type="button"
                    className="btn-primary btn-xs"
                    disabled={selectedQuestionOpts.length === 0 && !customQuestionAnswer.trim()}
                    onClick={() => {
                      const answers = [
                        ...selectedQuestionOpts,
                        ...(customQuestionAnswer.trim() ? [customQuestionAnswer.trim()] : []),
                      ];
                      void answerQuestion(session.id, pendingQuestion, answers);
                    }}
                  >
                    Send
                  </button>
                </div>
              </div>
            )}
            {activeArtifact && (
              <div className={`agent-artifact-card ${artifactExpanded ? "expanded" : ""}`}>
                <div className="agent-artifact-head">
                  <button
                    type="button"
                    className="agent-artifact-toggle"
                    title={activeArtifact.path || activeArtifact.title}
                    onClick={() => setArtifactExpanded((v) => !v)}
                  >
                    {artifactExpanded ? (
                      <ChevronDown size={14} className="agent-artifact-chev" />
                    ) : (
                      <ChevronRight size={14} className="agent-artifact-chev" />
                    )}
                    <FileText size={14} className="agent-artifact-icon" />
                    <span className="agent-artifact-title truncate-text">
                      {activeArtifact.title}
                    </span>
                    <span className="agent-artifact-badge">
                      {activeArtifact.kind === "markdown" ? "MD" : activeArtifact.kind}
                    </span>
                  </button>
                  <div className="agent-artifact-actions">
                    <button
                      type="button"
                      className="agent-artifact-btn"
                      title={
                        copiedId === "artifact-copy"
                          ? locale === "es"
                            ? "¡Copiado!"
                            : "Copied!"
                          : locale === "es"
                            ? "Copiar contenido"
                            : "Copy content"
                      }
                      onClick={() => copyText("artifact-copy", activeArtifact.content)}
                    >
                      {copiedId === "artifact-copy" ? (
                        <>
                          <Check size={12} className="u-success" />
                          <span>{locale === "es" ? "Copiado" : "Copied"}</span>
                        </>
                      ) : (
                        <>
                          <Copy size={12} />
                          <span>{locale === "es" ? "Copiar" : "Copy"}</span>
                        </>
                      )}
                    </button>
                    <button
                      type="button"
                      className="agent-artifact-close"
                      title={locale === "es" ? "Cerrar artefacto" : "Dismiss artifact"}
                      onClick={() => { artifactsBySession.current.delete(session.id); saveAgentAuxMap("loors_agent_artifacts_v1", artifactsBySession.current); setActiveArtifact(null); }}
                    >
                      <X size={14} />
                    </button>
                  </div>
                </div>
                {artifactExpanded && (
                  <div className="agent-artifact-body">
                    {activeArtifact.kind === "html" ? (
                      <iframe
                        title={activeArtifact.title}
                        sandbox="allow-scripts"
                        srcDoc={activeArtifact.content}
                        className="agent-artifact-iframe"
                      />
                    ) : (
                      <div className="agent-artifact-md">
                        <MarkdownContent text={activeArtifact.content} />
                      </div>
                    )}
                  </div>
                )}
              </div>
            )}
            {todoItems.length > 0 && (
              <div
                style={{
                  marginBottom: 8,
                  padding: "8px 12px",
                  borderRadius: 10,
                  background: "var(--bg-surface-1)",
                  border: "1px solid var(--border-subtle)",
                  fontSize: 12,
                }}
              >
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 8,
                    cursor: "pointer",
                  }}
                  onClick={() => setTodoCollapsed((v) => !v)}
                >
                  <strong style={{ fontSize: 11.5, color: "var(--text-primary)" }}>
                    Tasks ({todoItems.filter((i) => i.status === "done").length}/{todoItems.length})
                  </strong>
                  <div className="u-row-6 u-items-center">
                    <button
                      type="button"
                      className="icon-btn"
                      style={{ width: 20, height: 20 }}
                      title="Clear checklist"
                      onClick={(e) => {
                        e.stopPropagation();
                        todosBySession.current.delete(session.id); saveAgentAuxMap("loors_agent_todos_v1", todosBySession.current);
                        setTodoItems([]);
                      }}
                    >
                      <X size={12} />
                    </button>
                  </div>
                </div>
                {!todoCollapsed && (
                  <div style={{ display: "flex", flexDirection: "column", gap: 4, marginTop: 6 }}>
                    {todoItems.map((item, idx) => {
                      const done = item.status === "done";
                      const active = item.status === "in_progress";
                      const failed = item.status === "failed";
                      return (
                        <div
                          key={`${idx}-${item.title}`}
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 7,
                            color: done
                              ? "var(--text-muted)"
                              : failed
                                ? "var(--danger)"
                                : active
                                  ? "var(--text-primary)"
                                  : "var(--text-secondary)",
                            textDecoration: done ? "line-through" : "none",
                          }}
                        >
                          <span
                            style={{
                              width: 14,
                              display: "inline-flex",
                              justifyContent: "center",
                              color: done
                                ? "var(--success)"
                                : active
                                  ? "var(--accent-fg)"
                                  : failed
                                    ? "var(--danger)"
                                    : "var(--text-muted)",
                              fontWeight: 700,
                            }}
                          >
                            {done ? "✓" : active ? "●" : failed ? "✕" : "○"}
                          </span>
                          <span>{item.title}</span>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            )}
            <div className="agent-composer-shell">
            <div className="floating-composer">
              <MessageQueueTray
                items={messageQueue}
                isBusy={isCurrentRunning}
                onRemove={(id) =>
                  setMessageQueue((prev) => prev.filter((q) => q.id !== id))
                }
                onRunNext={() => {
                  const id = session.id;
                  if (activeSessionIdRef.current !== id || runningTurns.current.has(id)) return;
                  const next = queuedMessages.find(item => item.sessionId === id);
                  if (!next) return;
                  const target = sessionRef.current;
                  if (target.id !== id || !target.modelPath) return;
                  if (dispatchingQueues.current.has(id)) return;
                  dispatchingQueues.current.add(id);
                  void sendTurn(next.text, false, next.attachments ?? [], target, next).finally(() => dispatchingQueues.current.delete(id));
                }}
              />
              <AgentComposerAttachments pendingAttachments={pendingAttachments} pinnedFiles={session.pinnedFiles} stagingFiles={!!stagingFiles} locale={locale} onRemove={att => setPendingAttachments(prev => prev.filter(x => x !== att))} onUnpin={rel => void togglePinFile(rel)} />

              {!isCurrentRunning && (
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
                            {locale === "es"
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

                        <AgentModelList modelPath={session.modelPath} cloudProviders={cloudProviders} localModels={localModels} groupedPickerModels={groupedPickerModels} modelPickerQuery={modelPickerQuery} pinnedModels={pinnedModels} hiddenModels={hiddenModels} showHiddenModels={showHiddenModels} collapsedModelGroups={collapsedModelGroups} locale={locale} onSelect={path => { if (runningTurns.current.has(session.id)) return; void persistSession({ ...sessionRef.current, modelPath: path }).then(saved => { if (saved && activeSessionIdRef.current === session.id && sessionRef.current.modelPath === path) setActiveModelPath(path); }); setModelPickerOpen(false); }} onToggleGroup={key => setCollapsedModelGroups(prev => ({ ...prev, [key]: !prev[key] }))} togglePinModel={togglePinModel} toggleHideModel={toggleHideModel} />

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
                                    ? "Auto"
                                    : bk === "vulkan"
                                      ? "Vulkan"
                                      : bk === "metal"
                                        ? "Metal"
                                        : bk === "rocm"
                                          ? "ROCm"
                                          : bk.toUpperCase()}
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
                </div>

                <div className="composer-right">
                <div className="effort-pop-wrap" ref={permMenuRef}>
                  <AgentPermissionPicker mode={session.permissionMode} permMenuOpen={permMenuOpen} onToggle={() => { setWorkModeMenuOpen(false); setPermMenuOpen(v => !v); }} onSelect={mode => { setPermMenuOpen(false); void persistSession({ ...sessionRef.current, permissionMode: mode }); }} />
                </div>
                <div className="composer-model-wrap" ref={compactPopoverRef}>
                  <button
                    type="button"
                    className={`ctx-trigger-btn tabular-nums ${compactPopoverOpen ? "active" : ""}`}
                    aria-expanded={compactPopoverOpen}
                    aria-label={locale === "es" ? "Ajustes de la conversación" : "Conversation settings"}
                    title={usage ? `${contextLabel} · ≈ ${formatTokens(usage.used_tokens)} / ${formatTokens(effectiveMaxTokens)} tokens` : contextLabel}
                    onClick={() => setCompactPopoverOpen((v) => !v)}
                  >
                    <Settings size={14} aria-hidden="true" />
                  </button>

                  {compactPopoverOpen && (
                    <div className="compact-popover cs-popover" role="dialog" aria-label={locale === "es" ? "Ajustes de la conversación" : "Conversation settings"}>
                      <div className="cs-title">{locale === "es" ? "Ajustes de la conversación" : "Conversation settings"}</div>

                      <section className="cs-section" data-level={contextLevel} title={contextHint}>
                        <div className="cs-section-label">{contextLabel}</div>
                        <div className="cs-usage tabular-nums">
                          <span className="cs-usage-num">{usage ? formatTokens(usage.used_tokens) : "—"}</span>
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
                                    ? locale === "es" ? "Guía antigua de arneses" : "Legacy harness guide"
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
                  <AgentComposerActions running={isCurrentRunning} hasContent={Boolean(input.trim() || pendingAttachments.length)} hasModel={Boolean(session.modelPath)} locale={locale} onStop={() => void handleStop()} onSend={() => void sendTurn(composerPrompt())} />
                </div>
              </div>
            </div>
              <div className="composer-meta-row">
              <div className="effort-pop-wrap composer-project-row" ref={wsMenuRef}>
                <button
                  type="button"
                  className={`composer-env-pill ${!session.workspace || session.workspace === "." ? "is-none" : ""}`}
                  title={session.workspace && session.workspace !== "." ? session.workspace : (locale === "es" ? "Sin proyecto enlazado" : "No linked project")}
                  onClick={() => setWsMenuOpen((v) => !v)}
                >
                  <Folder size={12} />
                  <span className="truncate-text" style={{ maxWidth: 160 }}>
                    {activeWsShort}
                  </span>
                  <ChevronUp size={12} className="effort-pill-chev" />
                </button>

                {wsMenuOpen && (
                  <div className="effort-popover" role="menu" style={{ minWidth: 220 }}>
                    <div className="effort-popover-title">
                      {locale === "es"
                        ? "Proyecto de esta conversación"
                        : "Conversation workspace"}
                    </div>
                    <button
                      type="button"
                      role="menuitem"
                      className={`effort-pop-item ${!session.workspace || session.workspace === "." ? "active" : ""}`}
                      onClick={() => {
                        setWsMenuOpen(false);
                        void persistSession({ ...session, workspace: "", pinnedFiles: [] });
                      }}
                    >
                      <div className="effort-pop-item-text">
                        <span className="effort-pop-item-label">
                          {locale === "es" ? "Sin proyecto" : "No project"}
                        </span>
                        <span className="effort-pop-item-desc">
                          {locale === "es" ? "Conversación libre" : "General chat"}
                        </span>
                      </div>
                      {(!session.workspace || session.workspace === ".") && (
                        <Check size={12} className="u-accent-fg u-shrink-0" />
                      )}
                    </button>
                    {projects.map((p) => {
                      const name = p.split(/[\\/]/).filter(Boolean).pop() || p;
                      const active = normWs(session.workspace) === normWs(p);
                      return (
                        <button
                          key={p}
                          type="button"
                          role="menuitem"
                          className={`effort-pop-item ${active ? "active" : ""}`}
                          title={p}
                          onClick={() => {
                            setWsMenuOpen(false);
                            void persistSession({ ...session, workspace: p, pinnedFiles: [] });
                          }}
                        >
                          <div className="effort-pop-item-text">
                            <span className="effort-pop-item-label truncate-text">{name}</span>
                          </div>
                          {active && (
                            <Check size={12} className="u-accent-fg u-shrink-0" />
                          )}
                        </button>
                      );
                    })}
                    <button
                      type="button"
                      role="menuitem"
                      className="effort-pop-item"
                      onClick={() => {
                        setWsMenuOpen(false);
                        void handlePickWorkspace();
                      }}
                    >
                      <div className="effort-pop-item-text">
                        <span className="effort-pop-item-label u-accent-fg">
                          {locale === "es"
                            ? "+ Elegir otra carpeta…"
                            : "+ Choose another folder…"}
                        </span>
                      </div>
                    </button>
                  </div>
                )}
              </div>
              {effectiveMaxTokens > 0 && (
                <div className="composer-ctx-meter tabular-nums" data-level={contextLevel}
                  title={`${contextLabel}: ${usage ? formatTokens(usage.used_tokens) : "—"} / ${formatTokens(effectiveMaxTokens)} tokens\n${contextHint}`}>
                  <span className="composer-ctx-label">{contextLabel}</span>
                  <span className="composer-ctx-bar" aria-hidden="true">
                    <span className="context-fill" style={{ width: `${Math.min(100, usedPct)}%` }} />
                    <span className="context-marker" style={{ left: `${compactPct}%` }} />
                  </span>
                  <span className="composer-ctx-num">{usage ? compactTokens(usage.used_tokens) : "—"} / {compactTokens(effectiveMaxTokens)}</span>
                  {usage && <span className="composer-ctx-pct">{Math.round(usedPct)}%</span>}
                </div>
              )}
              </div>
            </div>

          </div>
    </>
  );
}
