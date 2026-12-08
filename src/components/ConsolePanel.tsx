import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowDownToLine,
  ChevronDown,
  ChevronUp,
  CircleAlert,
  FileSpreadsheet,
  FileText,
  RefreshCw,
  Trash2,
} from "lucide-react";
import { invoke } from "../lib/bridge";
import { useGraphStore } from "../store/useGraphStore";
import { useI18n } from "../i18n";
import { AgentDiff } from "./AgentDiff";
import type { WorkspaceMemoryFileInfo } from "../types/graph";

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
  const L = (en: string, es: string) => (locale === "es" ? es : en);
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

  const [tab, setTab] = useState<"logs" | "diff" | "reports" | "swarm">("logs");
  // The Swarm board only exists when the workflow has a Swarm node.
  const hasSwarm = nodes.some((node) => node.data.kind === "swarm");
  useEffect(() => {
    if (!hasSwarm && tab === "swarm") setTab("logs");
  }, [hasSwarm, tab]);
  const [swarmAgentFilter, setSwarmAgentFilter] = useState<string>("all");
  const [iterFilter, setIterFilter] = useState<number | "all">("all");
  const [autoScroll, setAutoScroll] = useState(true);
  const [panelHeight, setPanelHeight] = useState(230);
  const [diffText, setDiffText] = useState<string>("");
  const [loadingDiff, setLoadingDiff] = useState(false);
  const [reportFiles, setReportFiles] = useState<WorkspaceMemoryFileInfo[]>([]);
  const [selectedReportPath, setSelectedReportPath] = useState<string>("");
  const [loadingReports, setLoadingReports] = useState(false);
  const prevRunStatusRef = useRef(runStatus);

  const bodyRef = useRef<HTMLDivElement>(null);
  const lastScrollTopRef = useRef<number>(0);
  const programmaticScrollRef = useRef<boolean>(false);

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

  const iterations = useMemo(() => {
    const set = new Set<number>();
    for (const l of logs) set.add(l.iteration);
    return Array.from(set).sort((a, b) => a - b);
  }, [logs]);

  const [logQuery, setLogQuery] = useState("");
  const [streamFilter, setStreamFilter] = useState("all");
  const iteration = iterFilter !== "all" && iterations.includes(iterFilter) ? iterFilter : "all";
  const filteredLogs = useMemo(() => {
    const query = logQuery.trim().toLowerCase();
    return logs.filter(entry =>
      (iteration === "all" || entry.iteration === iteration) &&
      (streamFilter === "all" || streamFilter === entry.stream) &&
      (!query || entry.text.toLowerCase().includes(query) || entry.nodeTitle.toLowerCase().includes(query))
    );
  }, [logs, iteration, streamFilter, logQuery]);

  const lastLogLen = filteredLogs.length > 0 ? filteredLogs[filteredLogs.length - 1].text.length : 0;

  const scrollToBottom = useCallback(() => {
    const el = bodyRef.current;
    if (!el) return;
    programmaticScrollRef.current = true;
    el.scrollTop = el.scrollHeight;
    lastScrollTopRef.current = el.scrollTop;
    window.requestAnimationFrame(() => {
      programmaticScrollRef.current = false;
    });
  }, []);

  useEffect(() => {
    if (!consoleOpen || tab !== "logs" || !autoScroll) return;
    scrollToBottom();
  }, [filteredLogs, lastLogLen, consoleOpen, tab, autoScroll, scrollToBottom]);

  const handleScroll = () => {
    const el = bodyRef.current;
    if (!el || el.scrollHeight <= el.clientHeight + 8) return;
    const prevTop = lastScrollTopRef.current;
    const curTop = el.scrollTop;
    lastScrollTopRef.current = curTop;

    if (programmaticScrollRef.current) return;

    const distFromBottom = el.scrollHeight - curTop - el.clientHeight;
    // Only pause auto-scroll when the user genuinely scrolls UP (never when new log lines grow scrollHeight)
    if (curTop < prevTop - 4 && distFromBottom > 24 && autoScroll) {
      setAutoScroll(false);
    } else if (distFromBottom < 12 && !autoScroll) {
      // Re-engage auto-scroll automatically when the user scrolls back to the bottom
      setAutoScroll(true);
    }
  };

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
      setDiffText(L("Workspace diff is only available in the desktop app.", "Las diferencias del espacio de trabajo solo están disponibles en la app de escritorio."));
    } finally {
      setLoadingDiff(false);
    }
  // eslint-disable-next-line react-hooks/exhaustive-deps -- L only picks the text for the current locale, which is already a dependency
  }, [getActiveWorkspace, locale]);

  const refreshReports = useCallback(async () => {
    const workspace = getActiveWorkspace();
    setLoadingReports(true);
    try {
      const list = await invoke<WorkspaceMemoryFileInfo[]>(
        "read_workspace_memory_files",
        { workspace }
      );
      setReportFiles(list);
      if (list.length > 0) {
        setSelectedReportPath((prev) =>
          list.some((f) => f.relPath === prev) ? prev : list[0].relPath
        );
      } else {
        setSelectedReportPath("");
      }
    } catch {
      setReportFiles([]);
    } finally {
      setLoadingReports(false);
    }
  }, [getActiveWorkspace]);

  const handleClearReport = async (relPath: string) => {
    const workspace = getActiveWorkspace();
    try {
      await invoke("clear_workspace_memory_file", { workspace, relPath });
      await refreshReports();
    } catch {
      // ignore
    }
  };

  useEffect(() => {
    const prev = prevRunStatusRef.current;
    prevRunStatusRef.current = runStatus;
    if (prev === "running" && runStatus !== "running" && tab === "reports") {
      void refreshReports();
    }
  }, [runStatus, tab, refreshReports]);

  useEffect(() => {
    const onOpenReports = () => {
      setTab("reports");
      setConsoleOpen(true);
      void refreshReports();
    };
    window.addEventListener("loors:open-reports", onOpenReports);
    return () => window.removeEventListener("loors:open-reports", onOpenReports);
  }, [setConsoleOpen, refreshReports]);

  const openDiffTab = () => {
    setTab("diff");
    setConsoleOpen(true);
    void refreshDiff();
  };

  const openReportsTab = () => {
    setTab("reports");
    setConsoleOpen(true);
    void refreshReports();
  };

  const activeReport =
    reportFiles.find((f) => f.relPath === selectedReportPath) ?? reportFiles[0] ?? null;
  const [openError, setOpenError] = useState<{ runId: string; path: string } | null>(null);
  const failedNode = runStatus === "failed"
    ? nodes.find((node) => node.data.status === "error")
    : undefined;
  const canReviewChanges = runStatus === "completed" &&
    nodes.some((node) => node.data.kind === "human_gate" && node.data.status === "success");
  const documents = runStatus === "completed" ? nodes.flatMap((node) => {
    const format = node.data.kind === "create_excel" ? "Excel"
      : node.data.kind === "create_pdf" ? "PDF" : null;
    const result = nodeResults[node.id];
    if (!format || node.data.config.intermediateDocument === true ||
      result?.status !== "success" || result.value_truncated || !result.value_preview) return [];
    const workspaceEdge = edges.find((edge) => edge.target === node.id && edge.targetHandle === "workspace_ref");
    const workspaceNode = nodes.find((candidate) => candidate.id === workspaceEdge?.source && candidate.data.kind === "workspace");
    const workspace = String(workspaceNode?.data.config.path ?? "").trim()
      || String(node.data.config.workspace ?? "").trim()
      || getActiveWorkspace();
    return [{ id: node.id, runId: result.run_id, format, path: result.value_preview, workspace }];
  }) : [];

  return (
    <section
      className={`console-panel ${consoleOpen ? "open" : "collapsed"}`}
      style={consoleOpen ? { height: panelHeight } : undefined}
    >
      {consoleOpen && (
        <div
          className="console-resizer"
          title={L("Drag to resize the console", "Arrastra para cambiar la altura de la consola")}
          onMouseDown={startResize}
        />
      )}
      {(failedNode || canReviewChanges || documents.length > 0) && (
        <div className="console-outcome">
          {failedNode && (
            <div className="console-outcome-row">
              <CircleAlert size={18} className="console-outcome-error" aria-hidden="true" />
              <div className="console-outcome-copy">
                <strong>{failedNode.data.title}</strong>
                <span>{runSummary || L("Step failed", "Error en el paso")}</span>
              </div>
              <button type="button" className="console-outcome-action" onClick={() => onFocusNode(failedNode.id)}>
                {L("View step", "Ver paso")}
              </button>
            </div>
          )}
          {canReviewChanges && (
            <button type="button" className="console-outcome-action" onClick={openDiffTab}>
              {L("Review changes", "Revisar cambios")}
            </button>
          )}
          {documents.map(({ id, runId, format, path, workspace }) => {
            const Icon = format === "Excel" ? FileSpreadsheet : FileText;
            const filename = path.split(/[\\/]/).pop() || path;
            return (
              <div key={id} className="console-outcome-row">
                <Icon size={18} aria-hidden="true" />
                <div className="console-outcome-copy">
                  <strong title={path}>{filename}</strong>
                  <span>{format}</span>
                </div>
                <button
                  type="button"
                  className="console-outcome-action"
                  aria-label={`${L("Open", "Abrir")} ${filename}`}
                  onClick={async () => {
                    setOpenError(null);
                    try {
                      await invoke("open_workflow_document", { workspace, relPath: path });
                    } catch {
                      setOpenError({ runId, path });
                      onFocusNode(id);
                    }
                  }}
                >
                  {L("Open", "Abrir")}
                </button>
              </div>
            );
          })}
          {documents.some(({ runId, path }) => runId === openError?.runId && path === openError.path) && (
            <span role="alert">{L("Could not open the file. See its path in the inspector.",
              "No se pudo abrir el archivo. Consulta su ruta en el inspector.")}</span>
          )}
        </div>
      )}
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
              <span>Logs</span>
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
                <span>Diff</span>
              </button>
            )}
            <button
              type="button"
              role="tab"
              aria-selected={tab === "reports"}
              className={`console-tab ${tab === "reports" ? "active" : ""}`}
              onClick={openReportsTab}
            >
              <span>{L("Reports", "Informes")}</span>
              {reportFiles.length > 0 && (
                <span className="console-tab-count">{reportFiles.length}</span>
              )}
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
                <span>Swarm</span>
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
              aria-label={L("Filter by iteration", "Filtrar por iteración")}
              value={iteration}
              onChange={(e) =>
                setIterFilter(e.target.value === "all" ? "all" : Number(e.target.value))
              }
            >
              <option value="all">{L("All iterations", "Todas")}</option>
              {iterations.map((it) => (
                <option key={it} value={String(it)}>
                  Iter #{it}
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
                  ? L("Auto-scroll on (click to pause)", "Auto-scroll activo (clic para pausar)")
                  : L("Auto-scroll paused (click to follow)", "Auto-scroll pausado (clic para seguir)")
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
              title={L("Refresh Diff", "Actualizar Diff")}
              onClick={() => void refreshDiff()}
            >
              <RefreshCw size={14} className={loadingDiff ? "spin" : ""} />
            </button>
          ) : tab === "reports" ? (
            <>
              {activeReport && (
                <button
                  type="button"
                  className="console-icon-btn"
                  title={L("Clear selected file", "Vaciar archivo seleccionado")}
                  onClick={() => void handleClearReport(activeReport.relPath)}
                >
                  <Trash2 size={14} />
                </button>
              )}
              <button
                type="button"
                className="console-icon-btn"
                title={L("Reload reports", "Recargar informes")}
                onClick={() => void refreshReports()}
              >
                <RefreshCw size={14} className={loadingReports ? "spin" : ""} />
              </button>
            </>
          ) : (
            <button
              type="button"
              className="console-icon-btn"
              title={L("Clear logs", "Limpiar logs")}
              disabled={logs.length === 0}
              onClick={clearLogs}
            >
              <Trash2 size={14} />
            </button>
          )}

          <button
            type="button"
            className="console-icon-btn"
            title={consoleOpen ? L("Collapse console", "Contraer consola") : L("Expand console", "Expandir consola")}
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
              aria-label={L("Search messages or nodes", "Buscar mensajes o nodos")}
              placeholder={L("Search messages or nodes…", "Buscar mensajes o nodos…")} />
            <select value={streamFilter} onChange={event => setStreamFilter(event.target.value)}
              aria-label={L("Log channel", "Canal de registro")}>
              <option value="all">{L("All channels", "Todos los canales")}</option>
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
                  ? locale === "es"
                    ? "Leyendo git diff…"
                    : "Reading git diff…"
                  : diffText.trim() ||
                    (locale === "es"
                      ? "(Sin cambios en el workspace actual)"
                      : "(No changes in current workspace)")}
              </pre>
            )
          ) : tab === "reports" ? (
            loadingReports ? (
              <div className="console-empty">
                {locale === "es"
                  ? "Leyendo reportes en `.loors/`…"
                  : "Reading reports in `.loors/`…"}
              </div>
            ) : reportFiles.length === 0 ? (
              <div className="console-empty">
                {locale === "es"
                  ? "No se encontraron archivos Markdown en `.loors/` del workspace actual."
                  : "No Markdown files found in `.loors/` for the current workspace."}
              </div>
            ) : (
              <div className="reports-viewer">
                <div className="reports-file-bar">
                  {reportFiles.map((rf) => (
                    <button
                      key={rf.relPath}
                      type="button"
                      className={`iter-tab ${
                        activeReport?.relPath === rf.relPath ? "active" : ""
                      }`}
                      onClick={() => setSelectedReportPath(rf.relPath)}
                    >
                      {rf.relPath} ({Math.max(1, Math.round(rf.sizeBytes / 1024))} KB)
                    </button>
                  ))}
                </div>
                {activeReport && (
                  <pre className="diff-inline reports-pre">
                    {activeReport.content.trim() ||
                      (locale === "es" ? "(Archivo vacío)" : "(Empty file)")}
                  </pre>
                )}
              </div>
            )
          ) : tab === "swarm" ? (
            (() => {
              const agentsList = Object.values(swarmAgents);
              const workingCount = agentsList.filter((a) => a.status === "working").length;
              const queuedCount = agentsList.filter((a) => a.status === "queued").length;
              const doneCount = agentsList.filter((a) => a.status === "done").length;
              const filteredMsgs =
                swarmAgentFilter === "all"
                  ? swarmMessages
                  : swarmMessages.filter(
                      (m) =>
                        m.from === swarmAgentFilter ||
                        m.mentions.includes(swarmAgentFilter)
                    );
              if (agentsList.length === 0 && swarmMessages.length === 0) {
                return (
                  <div className="console-empty">
                    {L(
                      "Run a harness with an Agent Swarm node to watch the live roster and @mention message board here.",
                      "Ejecuta un arnés con un nodo Agent Swarm para ver aquí el equipo en vivo y la pizarra de mensajes (@menciones)."
                    )}
                  </div>
                );
              }
              return (
                <div className="swarm-console-wrap">
                  {agentsList.length > 0 && (
                    <div className="swarm-console-roster">
                      <button
                        type="button"
                        className={`swarm-agent-pill ${swarmAgentFilter === "all" ? "is-selected" : ""}`}
                        onClick={() => setSwarmAgentFilter("all")}
                      >
                        <span>
                          {L("All", "Todos")} ({swarmMessages.length})
                          {agentsList.length > 1 &&
                            ` · ${workingCount}W / ${queuedCount}Q / ${doneCount}D`}
                        </span>
                      </button>
                      {agentsList.map((ag) => (
                        <button
                          key={`${ag.nodeId}-${ag.agentId}`}
                          type="button"
                          className={`swarm-agent-pill is-${ag.status} ${
                            swarmAgentFilter === ag.agentId ? "is-selected" : ""
                          }`}
                          title={`${ag.agentName} (${ag.role}): ${ag.summary}`}
                          onClick={() =>
                            setSwarmAgentFilter((prev) =>
                              prev === ag.agentId ? "all" : ag.agentId
                            )
                          }
                        >
                          <span className="swarm-roster-dot" />
                          <strong>@{ag.agentId}</strong>
                          <span className="swarm-agent-pill-sub truncate-text">
                            {ag.summary || ag.status}
                          </span>
                        </button>
                      ))}
                    </div>
                  )}
                  <div className="swarm-board-feed">
                    {filteredMsgs.length === 0 ? (
                      <div className="console-empty">
                        {L("No board messages yet.", "Todavía no hay mensajes en la pizarra.")}
                      </div>
                    ) : (
                      filteredMsgs.map((msg) => (
                        <div key={msg.id} className="swarm-board-msg">
                          <div className="swarm-board-msg-head">
                            <span className="swarm-board-seq">#{msg.seq}</span>
                            <span className="swarm-board-from">@{msg.from}</span>
                            {msg.mentions.length > 0 && (
                              <span className="swarm-board-mentions">
                                → {msg.mentions.map((m) => `@${m}`).join(" ")}
                              </span>
                            )}
                            <span className="swarm-board-time">{msg.timestamp}</span>
                          </div>
                          <div className="swarm-board-content">{msg.content}</div>
                        </div>
                      ))
                    )}
                  </div>
                </div>
              );
            })()
          ) : filteredLogs.length === 0 ? (
            <div className="console-empty">
              {logs.length > 0 ? L("No matching entries", "Ninguna entrada coincide con los filtros")
                : runStatus === "running" ? L("Waiting for the first entry…", "Esperando el primer registro…")
                : L("Run a workflow to see its activity here.", "Ejecuta un flujo para ver su actividad aquí.")}
            </div>
          ) : (
            filteredLogs.map((entry) => (
              <div key={entry.id} className={`log-line stream-${entry.stream}`}>
                <span className="log-time">{entry.timestamp}</span>
                <span className="log-iter">#{entry.iteration}</span>
                {nodeIds.has(entry.nodeId) ? (
                  <button type="button" className="log-node log-node-link"
                    title={`${L("Center node", "Centrar nodo")} · ${entry.nodeTitle}`}
                    onClick={() => onFocusNode(entry.nodeId)}>
                    {entry.nodeTitle}
                  </button>
                ) : <span className="log-node">{entry.nodeTitle}</span>}
                <span className="log-text"><small className="log-channel">{entry.stream}</small>{entry.text}</span>
              </div>
            ))
          )}
        </div>
        </>
      )}
    </section>
  );
}
