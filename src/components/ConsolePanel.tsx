/** The console under the canvas: log, changed files, past runs and the swarm board. */

import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ArrowDownToLine,
  ChevronDown,
  ChevronUp,
  RefreshCw,
  Trash2,
} from "lucide-react";
import { invoke } from "../lib/bridge";
import { useGraphStore } from "../store/useGraphStore";
import { useI18n } from "../i18n";
import { SwarmBoard } from "./console/SwarmBoard";
import { AgentDiff } from "./AgentDiff";
import { RunHistory } from "./RunHistory";
import { useContextMenu } from "./ContextMenu";
import { tr, translator } from "../translations/translate.ts";
import { useConsoleLogs } from "./console/useConsoleLogs";
import { RunOutcome } from "./console/RunOutcome";
import { LogLine } from "./console/LogLine";

const STATUS_LABELS: Record<string, { en: string; es: string }> = {
  idle: { en: "Ready", es: "Listo" },
  running: { en: "Running", es: "Ejecutando" },
  completed: { en: "Done", es: "Completado" },
  exhausted: { en: "Limit reached", es: "Límite alcanzado" },
  failed: { en: "Failed", es: "Error" },
  cancelled: { en: "Stopped", es: "Detenido" },
};

export function ConsolePanel({ onFocusNode }: { onFocusNode: (id: string) => void }) {
  const { locale } = useI18n();
  const L = translator(locale);
  const nodes = useGraphStore((s) => s.nodes);
  const edges = useGraphStore((s) => s.edges);
  const nodeIds = useMemo(() => new Set(nodes.map((node) => node.id)), [nodes]);
  const runStatus = useGraphStore((s) => s.runStatus);
  const nodeResults = useGraphStore((s) => s.nodeResults);
  const currentIteration = useGraphStore((s) => s.currentIteration);
  const maxIterations = useGraphStore((s) => s.maxIterations);
  const runSummary = useGraphStore((s) => s.runSummary);
  const activeActivity = useGraphStore((s) => s.activeActivity);
  const statusLabel = STATUS_LABELS[runStatus]?.[locale] ?? runStatus;
  const statusDetail = runStatus === "running" ? activeActivity : runSummary;
  const logs = useGraphStore((s) => s.logs);
  const swarmAgents = useGraphStore((s) => s.swarmAgents);
  const swarmMessages = useGraphStore((s) => s.swarmMessages);
  const consoleOpen = useGraphStore((s) => s.consoleOpen);
  const setConsoleOpen = useGraphStore((s) => s.setConsoleOpen);
  const clearLogs = useGraphStore((s) => s.clearLogs);
  const contextMenu = useContextMenu();

  const [tab, setTab] = useState<"logs" | "diff" | "swarm" | "history">("logs");
  // The Swarm board only exists when the workflow has a Swarm node.
  const hasSwarm = nodes.some((node) => node.data.kind === "swarm");
  useEffect(() => {
    if (!hasSwarm && tab === "swarm") setTab("logs");
  }, [hasSwarm, tab]);
  const [swarmAgentFilter, setSwarmAgentFilter] = useState<string>("all");
  const [panelHeight, setPanelHeight] = useState(230);
  const [diffText, setDiffText] = useState<string>("");
  const [loadingDiff, setLoadingDiff] = useState(false);

  const startResize = (e: React.MouseEvent) => {
    e.preventDefault();
    const startY = e.clientY;
    const startH = panelHeight;
    const onMove = (ev: MouseEvent) => {
      const next = Math.min(520, Math.max(120, startH + (startY - ev.clientY)));
      setPanelHeight(next);
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  const {
    iterations,
    iteration,
    setIterFilter,
    autoScroll,
    setAutoScroll,
    scrollToBottom,
    logQuery,
    streamFilter,
    setLogQuery,
    setStreamFilter,
    filteredLogs,
    bodyRef,
    handleScroll,
  } = useConsoleLogs({ logs, consoleOpen, tab });

  const getActiveWorkspace = useCallback(() => {
    const inputNode = nodes.find((n) => n.data.kind === "task_input");
    return String(inputNode?.data.config.workspace ?? ".");
  }, [nodes]);

  const refreshDiff = useCallback(async () => {
    const workspace = getActiveWorkspace();
    setLoadingDiff(true);
    try {
      const diff = await invoke<string>("get_workspace_diff", { workspace });
      setDiffText(diff);
    } catch {
      setDiffText(L("Workspace diff is only available in the desktop app."));
    } finally {
      setLoadingDiff(false);
    }
  // eslint-disable-next-line react-hooks/exhaustive-deps -- L only picks the text for the current locale, which is already a dependency
  }, [getActiveWorkspace, locale]);

  const openDiffTab = () => {
    setTab("diff");
    setConsoleOpen(true);
    void refreshDiff();
  };

  return (
    <section
      className={`console-panel ${consoleOpen ? "open" : "collapsed"}`}
      style={consoleOpen ? { height: panelHeight } : undefined}
    >
      {contextMenu.menu}
      {consoleOpen && (
        <div
          className="console-resizer"
          title={L("Drag to resize the console")}
          onMouseDown={startResize}
        />
      )}
      <RunOutcome
        onFocusNode={onFocusNode}
        locale={locale}
        L={L}
        nodes={nodes}
        edges={edges}
        runStatus={runStatus}
        nodeResults={nodeResults}
        runSummary={runSummary}
        getActiveWorkspace={getActiveWorkspace}
        openDiffTab={openDiffTab}
      />
      <div className="console-bar">
        <div className="console-left">
          <div className="console-tabs" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={tab === "logs"}
              className={`console-tab ${tab === "logs" ? "active" : ""}`}
              onClick={() => {
                setTab("logs");
                setConsoleOpen(true);
              }}
            >
              <span>{L("Logs")}</span>
              {logs.length > 0 && <span className="console-tab-count">{logs.length}</span>}
            </button>
            {tab === "diff" && (
              <button
                type="button"
                role="tab"
                aria-selected={tab === "diff"}
                className={`console-tab ${tab === "diff" ? "active" : ""}`}
                onClick={openDiffTab}
              >
                <span>{L("Diff")}</span>
              </button>
            )}
            <button
              type="button"
              role="tab"
              aria-selected={tab === "history"}
              className={`console-tab ${tab === "history" ? "active" : ""}`}
              onClick={() => {
                setTab("history");
                setConsoleOpen(true);
              }}
            >
              <span>{L("History")}</span>
            </button>
            {hasSwarm && (
              <button
                type="button"
                role="tab"
                aria-selected={tab === "swarm"}
                className={`console-tab ${tab === "swarm" ? "active" : ""}`}
                onClick={() => {
                  setTab("swarm");
                  setConsoleOpen(true);
                }}
              >
                <span>{L("Team")}</span>
                {swarmMessages.length > 0 && (
                  <span className="console-tab-count">{swarmMessages.length}</span>
                )}
              </button>
            )}
          </div>

          <span className="console-sep" aria-hidden="true" />

          <div className={`console-status console-status-${runStatus}`} title={statusDetail || undefined}>
            <span className="console-status-dot" />
            <span className="console-status-text">
              {statusLabel}
            </span>
            {currentIteration > 0 && (
              <span className="console-status-meta">
                · #{currentIteration}
                {maxIterations ? `/${maxIterations}` : ""}
              </span>
            )}
            {statusDetail && (
              <span className="console-status-summary">· {statusDetail}</span>
            )}
          </div>
        </div>

        <div className="console-right">
          {tab === "logs" && iterations.length > 1 && (
            <select
              className="console-iter-select"
              aria-label={L("Filter by iteration")}
              value={iteration}
              onChange={(e) =>
                setIterFilter(e.target.value === "all" ? "all" : Number(e.target.value))
              }
            >
              <option value="all">{L("All iterations")}</option>
              {iterations.map((it) => (
                <option key={it} value={String(it)}>
                  {L("Iteration {number}", { number: it })}
                </option>
              ))}
            </select>
          )}

          {tab === "logs" && logs.length > 0 && (
            <button
              type="button"
              className={`console-icon-btn ${autoScroll ? "active" : ""}`}
              aria-pressed={autoScroll}
              title={
                autoScroll
                  ? L("Auto-scroll on (click to pause)")
                  : L("Auto-scroll paused (click to follow)")
              }
              onClick={() => {
                const next = !autoScroll;
                setAutoScroll(next);
                if (next) {
                  scrollToBottom();
                }
              }}
            >
              <ArrowDownToLine size={14} />
            </button>
          )}

          {tab === "diff" ? (
            <button
              type="button"
              className="console-icon-btn"
              title={L("Refresh Diff")}
              onClick={() => void refreshDiff()}
            >
              <RefreshCw size={14} className={loadingDiff ? "spin" : ""} />
            </button>
                    ) : (
            <button
              type="button"
              className="console-icon-btn"
              title={L("Clear logs")}
              disabled={logs.length === 0}
              onClick={clearLogs}
            >
              <Trash2 size={14} />
            </button>
          )}

          <button
            type="button"
            className="console-icon-btn"
            title={consoleOpen ? L("Collapse console") : L("Expand console")}
            onClick={() => setConsoleOpen(!consoleOpen)}
          >
            {consoleOpen ? <ChevronDown size={14} /> : <ChevronUp size={14} />}
          </button>
        </div>
      </div>

      {consoleOpen && (
        <>
        {tab === "logs" && (logs.length > 0 || logQuery !== "" || streamFilter !== "all") && (
          <div className="log-filters">
            <input type="search" value={logQuery} onChange={event => setLogQuery(event.target.value)}
              aria-label={L("Search messages or nodes")}
              placeholder={L("Search messages or nodes…")} />
            <select value={streamFilter} onChange={event => setStreamFilter(event.target.value)}
              aria-label={L("Log channel")}>
              <option value="all">{L("All channels")}</option>
              {["system", "stdout", "stderr", "agent", "thinking"].map(stream =>
                <option key={stream} value={stream}>{stream}</option>
              )}
            </select>
            <span>{filteredLogs.length} / {logs.length}</span>
          </div>
        )}
        <div className="console-body" ref={bodyRef} onScroll={handleScroll}>
          {tab === "diff" ? (
            !loadingDiff && /^diff --git /m.test(diffText) ? (
              <AgentDiff diff={diffText} locale={locale} />
            ) : (
              <pre className="diff-inline">
                {loadingDiff
                  ? tr(locale, "Reading git diff…")
                  : diffText.trim() ||
                    (tr(locale, "(No changes in current workspace)"))}
              </pre>
            )
          ) : tab === "history" ? (
            <RunHistory onFocusNode={onFocusNode} />
          ) : tab === "swarm" ? (
            <SwarmBoard agents={swarmAgents} messages={swarmMessages} filter={swarmAgentFilter} setFilter={setSwarmAgentFilter} L={L} />
          ) : filteredLogs.length === 0 ? (
            <div className="console-empty">
              {logs.length > 0 ? L("No matching entries")
                : runStatus === "running" ? L("Waiting for the first entry…")
                : L("Run a workflow to see its activity here.")}
            </div>
          ) : (
            filteredLogs.map((entry) => (
              <LogLine
                key={entry.id}
                onFocusNode={onFocusNode}
                locale={locale}
                L={L}
                nodeIds={nodeIds}
                clearLogs={clearLogs}
                contextMenu={contextMenu}
                filteredLogs={filteredLogs}
                entry={entry}
              />
            ))
          )}
        </div>
        </>
      )}
    </section>
  );
}
