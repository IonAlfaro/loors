import { AgentDiff } from "../AgentDiff";
import { PanelResizer } from "../PanelResizer";
import { Folder, GitBranch, Globe, SquareTerminal, Pin, RefreshCw, Search } from "lucide-react";
import { InteractiveBrowserPane } from "../InteractiveBrowserPane";
import { WorkspaceFileTree } from "../ChatActivity";
import { useEffect, useState } from "react";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";
import { TerminalsPane } from "./TerminalsPane";
import { MIN_PANEL_WIDTH } from "./useAgentWorkspaceLayout";

const BROWSER_LINGER_MS = 6000;

/**
 * True only while the agent is actually driving the browser: a browser call is running, or
 * one produced a frame a few seconds ago. A turn that merely reads files or runs commands
 * must not lock the pane with "Agent is controlling the browser".
 */
function useAgentUsingBrowser(running: boolean, browserCallRunning: boolean, frame: unknown): boolean {
  const [lastSeen, setLastSeen] = useState(0);
  const [now, setNow] = useState(() => Date.now());
  // A frame left over from an earlier turn must not count: react to new frames only.
  useEffect(() => {
    if (frame) setLastSeen(Date.now());
  }, [frame]);
  useEffect(() => {
    if (browserCallRunning) setLastSeen(Date.now());
  }, [browserCallRunning]);
  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [running]);
  return running && (browserCallRunning || now - lastSeen < BROWSER_LINGER_MS);
}

export function WorkspaceRightPanel({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, t, handleOpenRightTab, setRightPanelWidth, setDiffPanelWidth, setBrowserPanelWidth, session, rightPanelTab, workspaceFiles, fileScanState, setFileScanRevision, fileFilter, setFileFilter, selectedPreviewFile, setSelectedPreviewFile, selectedPreviewContent, gitDiffText, liveBrowserFrame, browserExpanded, setBrowserExpanded, rightPanelOpen, setRightPanelOpen, running, browserPanel, diffPanel, activePanelWidth, refreshWorkspaceDiff, activeSessionIdRef, sessionRef, togglePinFile, handlePreviewWorkspaceFile, activeWsShort } = ctx;
  const lastCalls = session.messages[session.messages.length - 1]?.toolCalls ?? [];
  const agentUsingBrowser = useAgentUsingBrowser(
    running,
    lastCalls.some((call) => call.name === "browser_action" && call.status === "running"),
    liveBrowserFrame,
  );
  return (
    <>
          {rightPanelOpen && (
            <>
              {!(browserPanel && browserExpanded) && (
              <PanelResizer
                key={rightPanelTab}
                label={locale === "es" ? "Ajustar panel derecho" : "Resize right panel"}
                side="right"
                width={activePanelWidth}
                min={browserPanel ? 420 : MIN_PANEL_WIDTH}
                max={browserPanel ? 980 : 680}
                defaultWidth={browserPanel ? 580 : diffPanel ? 420 : MIN_PANEL_WIDTH}
                storageKey={browserPanel ? "loors_agent_browser_w" : diffPanel ? "loors_agent_diff_w" : "loors_agent_right_w"}
                onResize={browserPanel ? setBrowserPanelWidth : diffPanel ? setDiffPanelWidth : setRightPanelWidth}
              />
              )}
              <aside
                className={`agent-workbench-drawer ${rightPanelTab === "browser" ? "browser-mode" : ""} ${rightPanelTab === "browser" && browserExpanded ? "expanded" : ""}`}
                style={browserPanel && browserExpanded ? undefined : {
                  width: `max(${MIN_PANEL_WIDTH}px, min(${activePanelWidth}px, ${browserPanel ? 58 : diffPanel ? 46 : 34}vw, calc(100vw - 660px)))`,
                  minWidth: 0,
                }}
              >
              <div className="workbench-panel-heading">
                <div className="workbench-tab-group" role="tablist" aria-label={locale === "es" ? "Panel del proyecto" : "Project panel"}>
                  {([
                    ["files", Folder, t("agent.files")],
                    ["diff", GitBranch, t("agent.diff")],
                    ["browser", Globe, t("agent.browser")],
                    ["terminals", SquareTerminal, t("agent.terminals")],
                  ] as const).map(([tab, Icon, label]) => (
                    <button
                      key={tab}
                      type="button"
                      role="tab"
                      className={`workbench-tab-btn ${rightPanelTab === tab ? "active" : ""}`}
                      aria-selected={rightPanelTab === tab}
                      title={label}
                      onClick={() => { if (rightPanelTab !== tab) void handleOpenRightTab(tab); }}
                    >
                      <Icon size={14} />
                      <span>{label}</span>
                      {((tab === "browser" && liveBrowserFrame) || (tab === "terminals" && ctx.runningTasks > 0)) && <span className="mode-live-dot" />}
                    </button>
                  ))}
                </div>
              </div>
              {rightPanelTab !== "browser" && rightPanelTab !== "terminals" && (
              <div className="workbench-drawer-head">
                <div className="workbench-drawer-title">
                  {rightPanelTab === "files" && (
                    <>
                      <Folder size={14} />
                      <span>
                        {activeWsShort}
                      </span>
                    </>
                  )}
                  {rightPanelTab === "diff" && (
                    <>
                      <GitBranch size={14} />
                      <span>{locale === "es" ? "Cambios" : "Changes"} · {activeWsShort}</span>
                    </>
                  )}
                </div>
                {rightPanelTab === "files" && session.workspace && session.workspace !== "." && (
                  <div className="workbench-file-controls">
                    {fileScanState === "ready" && (
                      <span className="workbench-file-count tabular-nums">
                        {workspaceFiles.length >= 5000 ? "5000+" : workspaceFiles.length.toLocaleString(locale)}{" "}
                        {locale === "es" ? (workspaceFiles.length === 1 ? "archivo" : "archivos") : (workspaceFiles.length === 1 ? "file" : "files")}
                      </span>
                    )}
                    <button type="button" className="icon-btn"
                      aria-label={locale === "es" ? "Actualizar archivos" : "Refresh files"}
                      title={locale === "es" ? "Actualizar archivos" : "Refresh files"}
                      onClick={() => setFileScanRevision(value => value + 1)}>
                      <RefreshCw size={14} />
                    </button>
                  </div>
                )}
              </div>
              )}

              {rightPanelTab === "terminals" && <TerminalsPane sessionId={session.id} locale={locale} />}

              {rightPanelTab === "files" && (
                <div className="workbench-pane">
                  <div className="workbench-search-bar">
                    <Search size={12} />
                    <input
                      type="text"
                      aria-label={locale === "es" ? "Filtrar archivos" : "Filter files"}
                      placeholder={
                        locale === "es"
                          ? "Filtrar archivos del proyecto…"
                          : "Filter project files…"
                      }
                      value={fileFilter}
                      onChange={(e) => {
                        const q = e.target.value;
                        setFileFilter(q);
                      }}
                    />
                  </div>

                  {selectedPreviewFile ? (
                    <div className="workbench-file-preview">
                      <div className="workbench-file-preview-head">
                        <button
                          type="button"
                          className="btn-mini"
                          onClick={() => setSelectedPreviewFile(null)}
                          title={locale === "es" ? "Volver al árbol de archivos" : "Back to file tree"}
                        >
                          ← {locale === "es" ? "Archivos" : "Files"}
                        </button>
                        <span className="truncate-text" title={selectedPreviewFile} style={{ flex: 1, fontSize: 11.5, fontWeight: 600 }}>
                          {selectedPreviewFile}
                        </span>
                        <button
                          type="button"
                          className={`btn-mini ${session.pinnedFiles.includes(selectedPreviewFile) ? "btn-active" : ""}`}
                          onClick={() => togglePinFile(selectedPreviewFile)}
                          title={locale === "es" ? "Fijar archivo al contexto del chat" : "Pin file to chat context"}
                        >
                          <Pin size={12} />
                          <span>
                            {session.pinnedFiles.includes(selectedPreviewFile) ? (locale === "es" ? "Fijado" : "Pinned") : (locale === "es" ? "Fijar" : "Pin")}
                          </span>
                        </button>
                      </div>
                      <pre className="workbench-code-pre">{selectedPreviewContent}</pre>
                    </div>
                  ) : (
                    <div className="workbench-files-list">
                      {(!session.workspace || session.workspace === ".") ? (
                        <div className="muted-empty" style={{ padding: 14 }}>
                          {locale === "es"
                          ? "Elige un proyecto a la izquierda para ver su árbol de archivos."
                          : "Select a project on the left to browse its file tree."}
                        </div>
                      ) : fileScanState !== "ready" || workspaceFiles.length === 0 ? (
                        <div className="workbench-files-state" role="status">
                          {fileScanState === "loading"
                            ? (locale === "es" ? "Cargando archivos…" : "Loading files…")
                            : fileScanState === "error"
                              ? (locale === "es" ? "No se pudieron cargar los archivos." : "Could not load files.")
                              : fileFilter.trim()
                                ? (locale === "es" ? `Sin resultados para «${fileFilter.trim()}».` : `No results for “${fileFilter.trim()}”.`)
                                : (locale === "es" ? "No hay archivos para mostrar en esta carpeta." : "There are no files to display in this folder.")}
                          {fileScanState === "error" && (
                            <button type="button" className="btn-mini" onClick={() => setFileScanRevision(value => value + 1)}>
                              {locale === "es" ? "Reintentar" : "Retry"}
                            </button>
                          )}
                          {fileScanState === "ready" && fileFilter.trim() && (
                            <button type="button" className="btn-mini" onClick={() => setFileFilter("")}>
                              {locale === "es" ? "Limpiar filtro" : "Clear filter"}
                            </button>
                          )}
                        </div>
                      ) : (
                        <WorkspaceFileTree
                          files={workspaceFiles}
                          pinnedFiles={session.pinnedFiles}
                          filterActive={fileFilter.trim().length > 0}
                          onOpenFile={(rel) => void handlePreviewWorkspaceFile(rel)}
                          onTogglePin={togglePinFile}
                        />
                      )}
                    </div>
                  )}
                </div>
              )}

              {rightPanelTab === "diff" && (
                <div className="workbench-pane">
                  <div className="workbench-subbar">
                    <span>
                      {locale === "es"
                        ? "Cambios sin confirmar en el repositorio"
                        : "Uncommitted repository changes"}
                    </span>
                    <button
                      type="button"
                      className="btn-mini"
                      onClick={() => {
                        void refreshWorkspaceDiff(activeSessionIdRef.current, sessionRef.current.workspace);
                      }}
                    >
                      <RefreshCw size={12} />
                      <span>{locale === "es" ? "Actualizar" : "Refresh"}</span>
                    </button>
                  </div>
                  <div className="agent-diff-body">
                    {gitDiffText.trim() ? (
                      <AgentDiff diff={gitDiffText} locale={locale} />
                    ) : (
                      <div className="muted-empty" style={{ padding: 14 }}>
                        {locale === "es"
                          ? "Sin cambios pendientes en Git. Cuando el agente edite archivos verás el diff aquí automáticamente."
                          : "No pending Git changes. File diffs will appear here automatically when the agent edits files."}
                      </div>
                    )}
                  </div>
                </div>
              )}

              {rightPanelTab === "browser" && (
                <InteractiveBrowserPane
                  sessionId={session.id}
                  agentFrame={liveBrowserFrame}
                  agentBusy={agentUsingBrowser}
                  expanded={browserExpanded}
                  onToggleExpand={() => setBrowserExpanded((v) => !v)}
                  onClosePane={() => setRightPanelOpen(false)}
                />
              )}
            </aside>
            </>
          )}
    </>
  );
}
