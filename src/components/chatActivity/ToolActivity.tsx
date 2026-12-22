import { AgentDiff } from "../AgentDiff";
import { memo, useEffect, useMemo, useRef, useState } from "react";
import { useI18n } from "../../i18n";
import { Reveal, useSmoothText } from "../../lib/motion";
import { useLiveOutput } from "../agent/liveOutputStore";
import { useFileOpener } from "../agent/fileOpener";
import { viewablePath } from "../../lib/filePaths";
import { AlertCircle, Check, ChevronRight, ChevronUp, Clock, Copy, Download, LoaderCircle, Shield, Undo2 } from "lucide-react";
import { ActivityToolItem, isDocumentTool, summarizeToolArgs, getToolPresentation, CATEGORY_LABELS_ES, CATEGORY_LABELS_EN, formatDuration, summarizeToolGroup } from "./toolPresentation";

/** Number of tool rows kept visible when a group is collapsed. */
export const GROUP_VISIBLE_TAIL = 3;

/** Tools whose target is a file that is still there to be read. */
const FILE_TOOLS = new Set(["read_file", "write_file", "edit_file"]);

const FAILED = ["error", "rejected", "denied", "cancelled", "timeout"];

export function ToolCallGroup({
  calls,
  expandedTools,
  onToggleTool,
  extras,
  collapseSuccessful = false,
  live = false,
  awaitingCallId,
}: {
  calls: ActivityToolItem[];
  expandedTools: Record<string, boolean>;
  onToggleTool: (id: string, next: boolean) => void;
  extras?: (call: ActivityToolItem) => { shotB64?: string; onUndo?: () => void; onDownload?: (path: string) => Promise<void> };
  collapseSuccessful?: boolean;
  /** The agent is still adding to this group: its latest calls stay in view until it moves on. */
  live?: boolean;
  /** The call that waits for the user's permission. */
  awaitingCallId?: string;
}) {
  const { locale } = useI18n();
  const [groupOpen, setGroupOpen] = useState(false);
  // Rows that arrive while the group is on screen come in moving; a loaded history does not.
  const [watched] = useState(live);

  if (calls.length === 0) return null;

  const isEs = locale === "es";
  const labels = isEs ? CATEGORY_LABELS_ES : CATEGORY_LABELS_EN;
  const running = calls.filter((c) => c.status === "running").length;
  const failed = calls.filter((c) => FAILED.includes(c.status)).length;
  const pending = calls.some((c) => c.status === "pending_review");
  const totalMs = calls.reduce((acc, c) => acc + (c.durationMs ?? 0), 0);
  const tail = new Set(calls.slice(-GROUP_VISIBLE_TAIL).map((call) => call.id));
  // A single call says more on its own row than behind a summary of one.
  const stays = (call: ActivityToolItem) => calls.length === 1 || (collapseSuccessful
    ? (live && tail.has(call.id)) || call.status !== "success" || Boolean(isDocumentTool(call.name) && call.filePath && !call.undone)
    : tail.has(call.id));
  const hiddenCount = calls.filter((call) => !stays(call)).length;
  const grouped = hiddenCount > 0;

  return (
    <div className={`activity-tool-group${grouped ? "" : " is-plain"}${grouped && groupOpen ? " is-open" : ""}${live || running > 0 ? " is-running" : ""}`}>
      <Reveal open={grouped} appear={watched}>
        <button
          type="button"
          className="activity-tool-group-head"
          aria-expanded={groupOpen}
          onClick={() => setGroupOpen((v) => !v)}
          title={
            groupOpen
              ? isEs
                ? "Contraer actividad"
                : "Collapse activity"
              : isEs
                ? "Expandir toda la actividad"
                : "Expand all activity"
          }
        >
          <span className={`activity-tool-group-chev chev${groupOpen ? " is-down" : ""}`}><ChevronRight size={12} /></span>
          {running > 0 ? (
            <LoaderCircle size={12} className="spin" />
          ) : failed > 0 ? (
            <AlertCircle size={12} className="is-failed" />
          ) : pending ? (
            <Clock size={12} className="is-pending" />
          ) : (
            <Check size={12} />
          )}
          <span className="activity-tool-group-title">
            {live || running > 0 ? (isEs ? "Trabajando" : "Working") : isEs ? "Actividad" : "Activity"}
          </span>
          <span className="activity-tool-group-summary truncate-text">
            {summarizeToolGroup(calls, labels)}
          </span>
          <span className="activity-tool-group-meta">
            {failed > 0 && (
              <em className="activity-tool-group-fail">
                {failed} {failed === 1 ? (isEs ? "fallo" : "failure") : isEs ? "fallos" : "failures"}
              </em>
            )}
            {totalMs > 0 && <span className="tabular-nums">{formatDuration(totalMs)}</span>}
            <em className="activity-tool-group-count">{calls.length}</em>
          </span>
        </button>
      </Reveal>

      {!collapseSuccessful && !groupOpen && grouped && (
        <button
          type="button"
          className="activity-tool-group-more"
          onClick={() => setGroupOpen(true)}
        >
          +{hiddenCount}{" "}
          {hiddenCount === 1
            ? isEs
              ? "acción anterior"
              : "earlier action"
            : isEs
              ? "acciones anteriores"
              : "earlier actions"}
        </button>
      )}

      <div className="activity-tool-list activity-tool-list--grouped">
        {calls.map((call) => {
          // The diff of an edit opens by itself while it is news, and folds when the agent moves on.
          const isOpen = expandedTools[call.id] ?? Boolean(call.diffPreview && (live || !collapseSuccessful || groupOpen));
          const extra = extras?.(call);
          return (
            <Reveal key={call.id} open={groupOpen || stays(call)} appear={watched} className="reveal--row">
              <ToolActivityRow
                call={call}
                open={isOpen}
                awaiting={call.id === awaitingCallId}
                shotB64={extra?.shotB64}
                onUndo={extra?.onUndo}
                onDownload={extra?.onDownload}
                onToggle={() => onToggleTool(call.id, !isOpen)}
              />
            </Reveal>
          );
        })}
      </div>

      {!collapseSuccessful && groupOpen && grouped && (
        <button
          type="button"
          className="activity-tool-group-more is-collapse"
          onClick={() => setGroupOpen(false)}
        >
          <ChevronUp size={12} />
          <span>
            {isEs
              ? `Contraer a las ${GROUP_VISIBLE_TAIL} últimas`
              : `Collapse to last ${GROUP_VISIBLE_TAIL}`}
          </span>
        </button>
      )}
    </div>
  );
}

export function ThinkingDisclosure({
  text,
  ms,
  isStreaming,
  open,
  onToggle,
}: {
  text: string;
  /** How long it took, when known. */
  ms?: number;
  isStreaming: boolean;
  open: boolean;
  onToggle: () => void;
}) {
  const { locale } = useI18n();
  const preRef = useRef<HTMLDivElement>(null);
  const stickRef = useRef(true);
  const [watched] = useState(isStreaming);
  const shown = useSmoothText(text, isStreaming);

  useEffect(() => {
    const el = preRef.current;
    if (open && isStreaming && el && stickRef.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [shown, open, isStreaming]);

  const lines = text.split("\n").filter((l) => l.trim().length > 0);

  return (
    <div className={`activity-think ${isStreaming ? "is-live" : ""}`}>
      <button type="button" className="activity-think-head" aria-expanded={open} onClick={onToggle}>
        <span className={`activity-think-chevron chev${open ? " is-down" : ""}`}><ChevronRight size={14} /></span>
        {isStreaming && <span className="activity-think-dot" />}
        <span className="activity-think-label">
          {isStreaming ? (locale === "es" ? "Pensando…" : "Thinking…") : ms === undefined ? (locale === "es" ? "Razonamiento" : "Reasoning")
            : ms < 1000 ? (locale === "es" ? "Pensó un momento" : "Thought for a moment")
            : locale === "es" ? `Pensó ${formatDuration(ms)}` : `Thought for ${formatDuration(ms)}`}
        </span>
        {!isStreaming && ms === undefined && (
          <span className="activity-think-meta">
            {Math.max(1, lines.length)} {locale === "es" ? (lines.length === 1 ? "línea" : "líneas") : (lines.length === 1 ? "line" : "lines")}
          </span>
        )}
      </button>
      {/* While it thinks, its last lines go by; the whole text is one click away. */}
      <Reveal open={isStreaming && !open} appear={watched}>
        <div className="activity-think-peek" aria-hidden="true"><div>{shown.slice(-600).trimStart()}</div></div>
      </Reveal>
      <Reveal open={open} appear>
        <div
          className="activity-think-body"
          ref={preRef}
          onScroll={() => {
            const el = preRef.current;
            if (!el) return;
            stickRef.current =
              el.scrollHeight - el.scrollTop - el.clientHeight < 36;
          }}
        >
          {shown}
        </div>
      </Reveal>
    </div>
  );
}

/** The last lines a command has printed, while it runs. Its result takes over when it ends. */
function LiveOutput({ callId, running }: { callId: string; running: boolean }) {
  const text = useLiveOutput(callId);
  return (
    <Reveal open={running && text !== ""} appear>
      {text && <pre className="activity-live-output" aria-hidden="true">{text}</pre>}
    </Reveal>
  );
}

/** Seconds a running call has been going, once it is long enough to wonder. */
function RunningTime() {
  const [secs, setSecs] = useState(0);
  useEffect(() => {
    const started = Date.now();
    const timer = setInterval(() => setSecs(Math.floor((Date.now() - started) / 1000)), 1000);
    return () => clearInterval(timer);
  }, []);
  return secs < 2 ? null : <span className="activity-tool-ms tabular-nums">{formatDuration(secs * 1000)}</span>;
}

export const ToolOutputPreview = memo(function ToolOutputPreview({ text, locale }: { text: string; locale: string }) {
  const [formatted, setFormatted] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const pretty = useMemo(() => {
    if (text.length > 100000 || !/^\s*[[{]/.test(text)) return null;
    try {
      return JSON.stringify(JSON.parse(text), null, 2);
    } catch {
      return null;
    }
  }, [text]);
  const output = formatted && pretty !== null ? pretty : text;
  const lines = output.split("\n");
  const limited = lines.length > 100 || output.length > 12000;
  const visible = !expanded && limited ? lines.slice(0, 100).join("\n").slice(0, 12000) : output;
  return <div>
    {pretty !== null && <button type="button" className="icon-btn" aria-pressed={formatted} onClick={() => setFormatted(v => !v)}>
      {formatted ? (locale === "es" ? "JSON original" : "Raw JSON") : (locale === "es" ? "Formatear JSON" : "Format JSON")}
    </button>}
    <pre className="tool-output-pre" tabIndex={0}>{visible}</pre>
    {limited && <button type="button" className="icon-btn" aria-expanded={expanded} onClick={() => setExpanded(v => !v)}>
      {expanded ? (locale === "es" ? "Mostrar menos" : "Show less") : (locale === "es" ? "Ver vista previa completa" : "Show full preview")}
    </button>}
  </div>;
});

export function ToolActivityRow({
  call,
  open,
  onToggle,
  shotB64,
  onUndo,
  onDownload,
  awaiting = false,
}: {
  call: ActivityToolItem;
  open: boolean;
  /** Not running yet: the user has to allow it first. */
  awaiting?: boolean;
  onToggle: () => void;
  shotB64?: string;
  onUndo?: () => void;
  onDownload?: (path: string) => Promise<void>;
}) {
  const { locale } = useI18n();
  const [copyState, setCopyState] = useState<"idle" | "copied" | "error">("idle");
  useEffect(() => {
    if (copyState === "idle") return;
    const timer = setTimeout(() => setCopyState("idle"), 1800);
    return () => clearTimeout(timer);
  }, [copyState]);
  const isRunning = call.status === "running";
  const isError = FAILED.includes(call.status);
  const isPending = call.status === "pending_review";
  const isUncertain = call.status === "uncertain";
  // A command that ran and returned a code is a result (e.g. "already published"), not a tool failure.
  const exitedWithCode = call.status === "error" && typeof call.exitCode === "number" && call.exitCode > 0;
  const statusLabel = awaiting && isRunning ? (locale === "es" ? "Esperando permiso" : "Waiting for approval") : exitedWithCode ? (locale === "es" ? `Salió con código ${call.exitCode}` : `Exited with code ${call.exitCode}`)
    : isUncertain ? (locale === "es" ? "Resultado sin confirmar" : "Outcome unconfirmed") : locale === "es"
    ? ({ success: "Correcto", error: "Error", rejected: "Rechazado", denied: "Permiso denegado", cancelled: "Cancelado", timeout: "Tiempo agotado", pending_review: "Pendiente de revisión", running: "En ejecución" } as Record<string, string>)[call.status] ?? call.status
    : ({ success: "Succeeded", error: "Failed", rejected: "Rejected", denied: "Permission denied", cancelled: "Cancelled", timeout: "Timed out", pending_review: "Pending review", running: "Running" } as Record<string, string>)[call.status] ?? call.status;
  const [downloading, setDownloading] = useState(false);
  const [downloadError, setDownloadError] = useState("");
  const documentTool = isDocumentTool(call.name);
  const filePath = call.filePath;
  const pres = getToolPresentation(call.name, isRunning, locale);
  const target = summarizeToolArgs(call.argsJson);
  const opener = useFileOpener();
  const file = opener && FILE_TOOLS.has(call.name) && !isRunning && !isError ? viewablePath(call.filePath || target, opener.workspace) : null;
  // The diff already says what an edit did; its output only matters when something went wrong.
  const outputPreview = call.diffPreview && call.status === "success" ? "" : call.outputPreview;
  const hasBody = Boolean(call.diffPreview || shotB64 || outputPreview);

  return (
    <div className={`activity-tool-row status-${call.status}`}>
      <div
        className={`activity-tool-head ${hasBody ? "is-clickable" : ""}`}
        role={hasBody ? "button" : undefined}
        tabIndex={hasBody ? 0 : undefined}
        aria-expanded={hasBody ? open : undefined}
        onClick={() => hasBody && onToggle()}
        onKeyDown={(e) => {
          if (hasBody && e.target === e.currentTarget && (e.key === "Enter" || e.key === " ")) {
            e.preventDefault();
            onToggle();
          }
        }}
      >
        <span className="activity-tool-status" title={call.exitCode == null ? statusLabel : `${statusLabel} · exit ${call.exitCode}`} aria-label={statusLabel}>
          {isRunning && awaiting ? (
            <Shield size={12} className="activity-tool-awaiting" />
          ) : isRunning ? (
            <LoaderCircle size={12} className="spin" />
          ) : isPending || call.status === "timeout" ? (
            <Clock size={12} />
          ) : isError ? (
            <AlertCircle size={12} />
          ) : call.status === "success" ? (
            <Check size={12} className="activity-tool-done" />
          ) : (
            <AlertCircle size={12} />
          )}
        </span>
        <span className="activity-tool-icon">{pres.icon}</span>
        <span className="activity-tool-verb">{documentTool && isError ? (locale === "es" ? "Error al crear documento" : "Document creation failed") : pres.verb}</span>
        {target && file && (
          <button type="button" className="activity-tool-target is-file truncate-text" title={locale === "es" ? `Abrir ${file}` : `Open ${file}`}
            onClick={(event) => { event.stopPropagation(); opener!.open(file); }}>
            {target}
          </button>
        )}
        {target && !file && (
          <span className="activity-tool-target truncate-text" title={target}>
            {target}
          </span>
        )}

        <div className="activity-tool-right">
          {(awaiting || isPending || isError || isUncertain) && <span className="tool-state-label">{statusLabel}</span>}
          {((call.addedLines ?? 0) > 0 || (call.removedLines ?? 0) > 0) && (
            <span className="diff-count-badge">
              <em className="plus">+{call.addedLines ?? 0}</em>{" "}
              <em className="minus">-{call.removedLines ?? 0}</em>
            </span>
          )}
          {onDownload && documentTool && filePath && call.status === "success" && !call.undone && (
            <button
              type="button"
              className="micro-action-btn"
              disabled={downloading}
              onClick={async (event) => {
                event.stopPropagation();
                setDownloading(true);
                setDownloadError("");
                try {
                  await onDownload(filePath);
                } catch (error) {
                  setDownloadError(String(error));
                } finally {
                  setDownloading(false);
                }
              }}
            >
              <Download size={12} />
              <span>{locale === "es" ? "Descargar" : "Download"}</span>
            </button>
          )}
          {onUndo && call.filePath && call.status === "success" && !call.undone && (
            <button
              type="button"
              className="undo-btn"
              onClick={(e) => {
                e.stopPropagation();
                onUndo();
              }}
            >
              <Undo2 size={12} />
              <span>{locale === "es" ? "Deshacer" : "Undo"}</span>
            </button>
          )}
          {call.undone && <span className="undone-pill">{locale === "es" ? "Deshecho" : "Undone"}</span>}
          {isRunning && !awaiting && <RunningTime />}
          {typeof call.durationMs === "number" && !isRunning && (
            <span className="activity-tool-ms tabular-nums">
              {call.durationMs >= 1000
                ? `${(call.durationMs / 1000).toFixed(1)}s`
                : `${call.durationMs}ms`}
            </span>
          )}
          {hasBody && (
            <span className={`activity-tool-chev chev${open ? " is-down" : ""}`}><ChevronRight size={12} /></span>
          )}
        </div>
      </div>

      {call.name === "run_cmd" && <LiveOutput callId={call.id} running={isRunning} />}
      {downloadError && !call.undone && (
        <div className="activity-tool-body" role="alert">
          {locale === "es" ? "Error al descargar" : "Download failed"}: {downloadError}
        </div>
      )}
      <Reveal open={open && hasBody} appear>
        <div className="activity-tool-body">
          {call.diffPreview && <AgentDiff diff={call.diffPreview} locale={locale} preview />}
          {shotB64 && (
            <div className="shot-preview-box">
              <img
                src={`data:image/png;base64,${shotB64}`}
                alt={locale === "es" ? "Captura navegador" : "Browser screenshot"}
              />
              {call.cursorX != null && call.cursorY != null && (
                <div className="shot-cursor-meta">
                  {locale === "es" ? "Puntero en" : "Pointer at"} ({call.cursorX}, {call.cursorY})
                </div>
              )}
            </div>
          )}
          {outputPreview && (
            <div className="tool-output-toolbar" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, padding: "4px 8px" }}>
              <span style={{ order: -2, fontSize: 11, color: isError ? "var(--text-primary)" : "var(--text-muted)" }}>
                {isError ? (locale === "es" ? "Error de ejecución" : "Execution error") : (locale === "es" ? "Vista previa del resultado" : "Output preview")}
              </span>
              <button type="button" className="icon-btn" aria-label={locale === "es" ? "Copiar resultado" : "Copy output"} title={locale === "es" ? "Copiar resultado" : "Copy output"} onClick={async () => {
                try {
                  await navigator.clipboard.writeText(outputPreview);
                  setCopyState("copied");
                } catch {
                  setCopyState("error");
                }
              }}>
                {copyState === "copied" ? <Check size={12} /> : <Copy size={12} />}
              </button>
              <span role="status" style={{ fontSize: 11, order: -1, marginLeft: "auto" }}>
                {copyState === "copied" ? (locale === "es" ? "Copiado" : "Copied") : copyState === "error" ? (locale === "es" ? "No se pudo copiar" : "Copy failed") : ""}
              </span>
            </div>
          )}
          {outputPreview && (() => {
            if (call.name === "browser_action") {
              try {
                const parsed = JSON.parse(outputPreview) as Record<string, unknown>;
                const url = typeof parsed.url === "string" ? parsed.url : "";
                const note = typeof parsed.action_note === "string" ? parsed.action_note : "";
                const err = typeof parsed.error === "string" ? parsed.error : "";
                const interactiveCount = typeof parsed.interactive_count === "number" ? parsed.interactive_count : 0;
                const jsErrs = Array.isArray(parsed.console_errors) ? parsed.console_errors.length : 0;
                const netErrs = Array.isArray(parsed.network_errors) ? parsed.network_errors.length : 0;
                return (
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 4,
                      padding: "8px 10px",
                      borderRadius: 8,
                      background: "var(--bg-surface-2)",
                      fontSize: 11.5,
                      color: "var(--text-secondary)",
                    }}
                  >
                    {err && <div className="u-danger">{err}</div>}
                    {url && (
                      <div className="truncate-text">
                        <strong style={{ color: "var(--text-primary)" }}>URL:</strong> {url}
                      </div>
                    )}
                    {note && <div>{note}</div>}
                    <div style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                      {interactiveCount} {locale === "es" ? "elementos interactivos" : "interactive elements"} · JS: {jsErrs} err · {locale === "es" ? "Red" : "Network"}: {netErrs} err
                    </div>
                  </div>
                );
              } catch {
                // fallback to plain preview
              }
            }
            return <ToolOutputPreview text={outputPreview} locale={locale} />;
          })()}
        </div>
      </Reveal>
    </div>
  );
}
