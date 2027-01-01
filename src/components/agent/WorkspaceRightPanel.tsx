/** The panel beside a conversation: files, changes, browser and terminals. */

import { AgentDiff } from "../AgentDiff";
import { ModalBackdrop } from "../ModalBackdrop";
import { X, FileCode2, GitCompareArrows, Copy } from "lucide-react";
import { WorkspaceCodeView } from "./WorkspaceCodeView";
import "./WorkspacePreview.css";
import { PanelResizer } from "../PanelResizer";
import { Folder, GitBranch, Globe, SquareTerminal, Pin, RefreshCw, Search } from "lucide-react";
import { InteractiveBrowserPane } from "../InteractiveBrowserPane";
import { WorkspaceFileTree } from "../ChatActivity";
import { useEffect, useState } from "react";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";
import { TerminalsPane } from "./TerminalsPane";
import { MIN_PANEL_WIDTH } from "./useAgentWorkspaceLayout";
import { tr } from "../../translations/translate.ts";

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
  const [diffPreview, setDiffPreview] = useState<{ path: string; diff: string; sessionId: string; workspace: string } | null>(null);
  const visibleDiff = diffPreview?.sessionId === session.id && diffPreview.workspace === session.workspace ? diffPreview : null;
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
                label={tr(locale, "Resize right panel")}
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
                <div className="workbench-tab-group" role="tablist" aria-label={tr(locale, "Project panel")}>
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
                      <span>{tr(locale, "Changes")} · {activeWsShort}</span>
                    </>
                  )}
                </div>
                {rightPanelTab === "files" && session.workspace && session.workspace !== "." && (
                  <div className="workbench-file-controls">
                    {fileScanState === "ready" && (
                      <span className="workbench-file-count tabular-nums">
                        {workspaceFiles.length >= 5000 ? "5000+" : workspaceFiles.length.toLocaleString(locale)}{" "}
                        {(workspaceFiles.length === 1 ? tr(locale, "file") : tr(locale, "files"))}
                      </span>
                    )}
                    <button type="button" className="icon-btn"
                      aria-label={tr(locale, "Refresh files")}
                      title={tr(locale, "Refresh files")}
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
                      aria-label={tr(locale, "Filter files")}
                      placeholder={
                        tr(locale, "Filter project files…")
                      }
                      value={fileFilter}
                      onChange={(e) => {
                        const q = e.target.value;
                        setFileFilter(q);
                      }}
                    />
                  </div>

                    <div className="workbench-files-list">
                      {(!session.workspace || session.workspace === ".") ? (
                        <div className="muted-empty" style={{ padding: 14 }}>
                          {tr(locale, "Select a project on the left to browse its file tree.")}
                        </div>
                      ) : fileScanState !== "ready" || workspaceFiles.length === 0 ? (
                        <div className="workbench-files-state" role="status">
                          {fileScanState === "loading"
                            ? (tr(locale, "Loading files…"))
                            : fileScanState === "error"
                              ? (tr(locale, "Could not load files."))
                              : fileFilter.trim()
                                ? (tr(locale, "No results for “{fileFilter}”.", { fileFilter: fileFilter.trim() }))
                                : (tr(locale, "There are no files to display in this folder."))}
                          {fileScanState === "error" && (
                            <button type="button" className="btn-mini" onClick={() => setFileScanRevision(value => value + 1)}>
                              {tr(locale, "Retry")}
                            </button>
                          )}
                          {fileScanState === "ready" && fileFilter.trim() && (
                            <button type="button" className="btn-mini" onClick={() => setFileFilter("")}>
                              {tr(locale, "Clear filter")}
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
                </div>
              )}

              {rightPanelTab === "diff" && (
                <div className="workbench-pane">
                  <div className="workbench-subbar">
                    <span>
                      {tr(locale, "Uncommitted repository changes")}
                    </span>
                    <button
                      type="button"
                      className="btn-mini"
                      onClick={() => {
                        void refreshWorkspaceDiff(activeSessionIdRef.current, sessionRef.current.workspace);
                      }}
                    >
                      <RefreshCw size={12} />
                      <span>{tr(locale, "Refresh")}</span>
                    </button>
                  </div>
                  <div className="agent-diff-body">
                    {gitDiffText.trim() ? (
                      <AgentDiff diff={gitDiffText} locale={locale}
                        onOpenFile={(path, diff) => setDiffPreview({ path, diff, sessionId: session.id, workspace: session.workspace })} />
                    ) : (
                      <div className="muted-empty" style={{ padding: 14 }}>
                        {tr(locale, "No pending Git changes. File diffs will appear here automatically when the agent edits files.")}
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
          {selectedPreviewFile && (
            <ModalBackdrop label={selectedPreviewFile} onClose={() => setSelectedPreviewFile(null)} className="workspace-preview-dialog">
              <div className="workspace-preview-header">
                <FileCode2 size={18} className="workspace-preview-icon" />
                <span className="workspace-preview-path" title={selectedPreviewFile}>{selectedPreviewFile}</span>
                <button type="button" className="icon-btn" aria-label={tr(locale, "Copy")}
                  title={tr(locale, "Copy")} onClick={() => { void navigator.clipboard?.writeText(selectedPreviewContent).catch(() => {}); }}>
                  <Copy size={15} />
                </button>
                <button type="button" className="btn-mini"
                  onClick={() => togglePinFile(selectedPreviewFile)}
                  title={tr(locale, "Pin file to chat context")}>
                  <Pin size={14} />
                  {session.pinnedFiles.includes(selectedPreviewFile) ? tr(locale, "Pinned") : tr(locale, "Pin")}
                </button>
                <button type="button" className="icon-btn" aria-label={tr(locale, "Close")} onClick={() => setSelectedPreviewFile(null)}><X size={18} /></button>
              </div>
              <div className="workspace-preview-tab"><FileCode2 size={14} />{selectedPreviewFile.split("/").pop()}</div>
              <WorkspaceCodeView path={selectedPreviewFile} content={selectedPreviewContent} />
            </ModalBackdrop>
          )}
          {visibleDiff && (
            <ModalBackdrop label={visibleDiff.path} onClose={() => setDiffPreview(null)} className="workspace-preview-dialog">
              <div className="workspace-preview-header">
                <GitCompareArrows size={18} className="workspace-preview-icon" />
                <span className="workspace-preview-path" title={visibleDiff.path}>{visibleDiff.path}</span>
                <button type="button" className="icon-btn" aria-label={tr(locale, "Close")} onClick={() => setDiffPreview(null)}><X size={18} /></button>
              </div>
              <div className="workspace-preview-tab"><GitCompareArrows size={14} />{visibleDiff.path.split("/").pop()}</div>
              <div className="workspace-preview-diff"><AgentDiff diff={visibleDiff.diff} locale={locale} /></div>
            </ModalBackdrop>
          )}
    </>
  );
}
