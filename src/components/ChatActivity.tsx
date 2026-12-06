import ReactMarkdown, { type Components } from "react-markdown";
import rehypeHighlight from "rehype-highlight";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import rehypeKatex from "rehype-katex";
import "katex/dist/katex.min.css";
import { AgentDiff } from "./AgentDiff";
import { memo, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { detectModelReasoningCaps, type ReasoningEffort } from "../types/graph";
import { invoke } from "@tauri-apps/api/core";
import { useI18n } from "../i18n";
import {
  AlertCircle,
  Brain,
  Check,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Clock,
  Copy,
  Download,
  FileCode2,
  FileText,
  Folder,
  FolderOpen,
  FolderSearch,
  Globe,
  Paperclip,
  Pin,
  RefreshCw,
  Search,
  Terminal,
  Undo2,
  Wrench,
  X,
} from "lucide-react";

export interface ActivityToolItem {
  id: string;
  name: string;
  argsJson: string;
  status: string;
  outputPreview?: string;
  durationMs?: number;
  exitCode?: number | null;
  filePath?: string | null;
  diffPreview?: string | null;
  addedLines?: number;
  removedLines?: number;
  screenshotPath?: string | null;
  cursorX?: number | null;
  cursorY?: number | null;
  undone?: boolean;
}

function isDocumentTool(name: string) {
  return ["create_excel", "create_csv", "create_word", "create_pdf"].includes(name);
}

export interface QueuedMessageItem {
  id: string;
  text: string;
  attachments?: string[];
}

export function summarizeToolArgs(argsJson: string): string {
  try {
    const obj = JSON.parse(argsJson) as Record<string, unknown>;
    if (typeof obj.action === "string" && obj.action.trim()) {
      const act = obj.action.trim();
      const target =
        (typeof obj.url === "string" && obj.url.trim()) ||
        (typeof obj.selector === "string" && obj.selector.trim()) ||
        (typeof obj.text === "string" && obj.text.trim()) ||
        "";
      return target ? `${act} · ${target}` : act;
    }
    if (typeof obj.path === "string" && obj.path.trim()) return obj.path;
    if (typeof obj.command === "string" && obj.command.trim()) return obj.command;
    if (typeof obj.url === "string" && obj.url.trim()) return obj.url;
    if (typeof obj.query === "string" && obj.query.trim()) return obj.query;
    if (typeof obj.pattern === "string" && obj.pattern.trim()) return obj.pattern;
    if (typeof obj.symbol === "string" && obj.symbol.trim()) return obj.symbol;
    if (typeof obj.action === "string") {
      return `${obj.action}${typeof obj.selector === "string" ? ` (${obj.selector})` : ""}`;
    }
    const compact = argsJson.trim();
    return compact === "{}" ? "" : compact.slice(0, 80);
  } catch {
    return argsJson.slice(0, 80);
  }
}

const TOOL_VERBS: Record<string, { en: [string, string]; es: [string, string] }> = {
  read: { en: ["Reading", "Read"], es: ["Leyendo", "Leído"] },
  edit: { en: ["Editing", "Edited"], es: ["Editando", "Editado"] },
  document: { en: ["Creating document", "Created document"], es: ["Creando documento", "Documento creado"] },
  delete: { en: ["Deleting", "Deleted"], es: ["Eliminando", "Eliminado"] },
  explore: { en: ["Exploring", "Explored"], es: ["Explorando", "Explorado"] },
  search: { en: ["Searching", "Searched"], es: ["Buscando", "Buscado"] },
  run: { en: ["Running", "Ran"], es: ["Ejecutando", "Ejecutado"] },
  web: { en: ["Browsing", "Browsed"], es: ["Navegando", "Navegado"] },
  capabilities: { en: ["Checking capabilities", "Checked capabilities"], es: ["Revisando capacidades", "Capacidades revisadas"] },
  analyze: { en: ["Analyzing", "Analyzed"], es: ["Analizando", "Analizado"] },
};

function getToolPresentation(
  name: string,
  isRunning: boolean,
  locale: string,
): { verb: string; icon: ReactNode } {
  const s = 13;
  const verb = (key: keyof typeof TOOL_VERBS) => TOOL_VERBS[key][locale === "es" ? "es" : "en"][isRunning ? 0 : 1];
  switch (name) {
    case "read_file":
    case "read_skill":
      return { verb: verb("read"), icon: <FileText size={s} /> };
    case "edit_file":
    case "write_file":
      return { verb: verb("edit"), icon: <FileCode2 size={s} /> };
    case "create_excel":
    case "create_csv":
    case "create_word":
    case "create_pdf":
      return { verb: verb("document"), icon: <FileText size={s} /> };
    case "delete_file":
      return { verb: verb("delete"), icon: <FileText size={s} /> };
    case "list_files":
    case "find_files":
      return { verb: verb("explore"), icon: <FolderSearch size={s} /> };
    case "grep_search":
    case "code_symbols":
      return { verb: verb("search"), icon: <Search size={s} /> };
    case "run_cmd":
    case "docker_exec":
    case "differential_test":
      return { verb: verb("run"), icon: <Terminal size={s} /> };
    case "web_search":
    case "fetch_url":
    case "browser_action":
      return { verb: verb("web"), icon: <Globe size={s} /> };
    case "list_loors_capabilities":
      return { verb: verb("capabilities"), icon: <Wrench size={s} /> };
    case "binary_inspect":
    case "debug_crash":
      return { verb: verb("analyze"), icon: <Wrench size={s} /> };
    default:
      return { verb: name, icon: <Wrench size={s} /> };
  }
}

type ToolCategory = "read" | "write" | "search" | "exec" | "web" | "analyze" | "other";

function toolCategory(name: string): ToolCategory {
  switch (name) {
    case "read_file":
    case "read_skill":
    case "list_files":
    case "find_files":
    case "workspace_tree":
    case "knowledge_tree":
      return "read";
    case "edit_file":
    case "write_file":
    case "delete_file":
    case "apply_patch":
    case "create_excel":
    case "create_csv":
    case "create_word":
    case "create_pdf":
      return "write";
    case "grep_search":
    case "code_symbols":
    case "search_knowledge":
      return "search";
    case "run_cmd":
    case "run_bg_cmd":
    case "docker_exec":
    case "differential_test":
    case "debug_crash":
      return "exec";
    case "web_search":
    case "fetch_url":
    case "browser_action":
      return "web";
    case "binary_inspect":
    case "sql_query":
      return "analyze";
    default:
      return "other";
  }
}

const CATEGORY_LABELS_ES: Record<ToolCategory, { one: string; many: string }> = {
  read: { one: "lectura", many: "lecturas" },
  write: { one: "edición", many: "ediciones" },
  search: { one: "búsqueda", many: "búsquedas" },
  exec: { one: "comando", many: "comandos" },
  web: { one: "consulta web", many: "consultas web" },
  analyze: { one: "análisis", many: "análisis" },
  other: { one: "acción", many: "acciones" },
};

const CATEGORY_LABELS_EN: Record<ToolCategory, { one: string; many: string }> = {
  read: { one: "read", many: "reads" },
  write: { one: "edit", many: "edits" },
  search: { one: "search", many: "searches" },
  exec: { one: "command", many: "commands" },
  web: { one: "web lookup", many: "web lookups" },
  analyze: { one: "analysis", many: "analyses" },
  other: { one: "action", many: "actions" },
};

function formatDuration(ms: number): string {
  if (ms < 1000) return `${Math.round(ms)}ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)}s`;
  const mins = Math.floor(ms / 60_000);
  const secs = Math.round((ms % 60_000) / 1000);
  return `${mins}m ${String(secs).padStart(2, "0")}s`;
}

function summarizeToolGroup(
  calls: ActivityToolItem[],
  labels: Record<ToolCategory, { one: string; many: string }>
): string {
  const order: ToolCategory[] = ["read", "search", "write", "exec", "web", "analyze", "other"];
  const counts = new Map<ToolCategory, number>();
  for (const call of calls) {
    const cat = toolCategory(call.name);
    counts.set(cat, (counts.get(cat) ?? 0) + 1);
  }
  const parts: string[] = [];
  for (const cat of order) {
    const n = counts.get(cat);
    if (!n) continue;
    const label = n === 1 ? labels[cat].one : labels[cat].many;
    parts.push(`${n} ${label}`);
  }
  return parts.slice(0, 4).join(" · ");
}

/** Number of tool rows kept visible when a group is collapsed. */
const GROUP_VISIBLE_TAIL = 3;

export function ToolCallGroup({
  calls,
  expandedTools,
  onToggleTool,
  extras,
  collapseSuccessful = false,
}: {
  calls: ActivityToolItem[];
  expandedTools: Record<string, boolean>;
  onToggleTool: (id: string, next: boolean) => void;
  extras?: (call: ActivityToolItem) => { shotB64?: string; onUndo?: () => void; onDownload?: (path: string) => Promise<void> };
  collapseSuccessful?: boolean;
}) {
  const { locale } = useI18n();
  const [groupOpen, setGroupOpen] = useState(false);

  if (calls.length === 0) return null;

  const isEs = locale === "es";
  const labels = isEs ? CATEGORY_LABELS_ES : CATEGORY_LABELS_EN;
  const running = calls.filter((c) => c.status === "running").length;
  const failed = calls.filter((c) => ["error", "rejected", "denied", "cancelled", "timeout"].includes(c.status)).length;
  const pending = calls.some((c) => c.status === "pending_review");
  const totalMs = calls.reduce((acc, c) => acc + (c.durationMs ?? 0), 0);
  const collapsedCalls = collapseSuccessful
    ? calls.filter((call) => call.status !== "success" || (isDocumentTool(call.name) && call.filePath && !call.undone))
    : calls.slice(-GROUP_VISIBLE_TAIL);
  const hiddenCount = calls.length - collapsedCalls.length;
  const visible = groupOpen ? calls : collapsedCalls;

  const renderRow = (call: ActivityToolItem) => {
    const isOpen = expandedTools[call.id] ?? Boolean(call.diffPreview);
    const extra = extras?.(call);
    return (
      <ToolActivityRow
        key={call.id}
        call={call}
        open={isOpen}
        shotB64={extra?.shotB64}
        onUndo={extra?.onUndo}
        onDownload={extra?.onDownload}
        onToggle={() => onToggleTool(call.id, !isOpen)}
      />
    );
  };

  if (!hiddenCount) {
    return <div className="codex-tool-list">{calls.map(renderRow)}</div>;
  }

  return (
    <div className={`codex-tool-group ${groupOpen ? "is-open" : ""}`}>
      <button
        type="button"
        className="codex-tool-group-head"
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
        <span className="codex-tool-group-chev">
          {groupOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
        </span>
        {running > 0 ? (
          <RefreshCw size={12} className="spin" />
        ) : failed > 0 ? (
          <AlertCircle size={12} />
        ) : pending ? (
          <Clock size={12} />
        ) : (
          <Check size={12} />
        )}
        <span className="codex-tool-group-title">
          {running > 0 ? (isEs ? "Trabajando" : "Working") : isEs ? "Actividad" : "Activity"}
        </span>
        <span className="codex-tool-group-summary truncate-text">
          {summarizeToolGroup(calls, labels)}
        </span>
        <span className="codex-tool-group-meta">
          {failed > 0 && (
            <em className="codex-tool-group-fail">
              {failed} {failed === 1 ? (isEs ? "fallo" : "failure") : isEs ? "fallos" : "failures"}
            </em>
          )}
          {totalMs > 0 && <span className="tabular-nums">{formatDuration(totalMs)}</span>}
          <em className="codex-tool-group-count">{calls.length}</em>
        </span>
      </button>

      {!collapseSuccessful && !groupOpen && hiddenCount > 0 && (
        <button
          type="button"
          className="codex-tool-group-more"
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

      <div className="codex-tool-list codex-tool-list--grouped">{visible.map(renderRow)}</div>

      {!collapseSuccessful && groupOpen && hiddenCount > 0 && (
        <button
          type="button"
          className="codex-tool-group-more is-collapse"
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
  isStreaming,
  open,
  onToggle,
}: {
  text: string;
  isStreaming: boolean;
  open: boolean;
  onToggle: () => void;
}) {
  const { locale } = useI18n();
  const preRef = useRef<HTMLDivElement>(null);
  const stickRef = useRef(true);

  useEffect(() => {
    const el = preRef.current;
    if (open && isStreaming && el && stickRef.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [text, open, isStreaming]);

  const lines = text.split("\n").filter((l) => l.trim().length > 0);
  const tailPreview = lines.length > 0 ? lines[lines.length - 1].trim() : "";

  return (
    <div className={`codex-think ${isStreaming ? "is-live" : ""}`}>
      <button type="button" className="codex-think-head" aria-expanded={open} onClick={onToggle}>
        <span className="codex-think-chevron">
          {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
        </span>
        {isStreaming && <span className="codex-think-dot" />}
        <span className="codex-think-label">
          {isStreaming ? (locale === "es" ? "Pensando…" : "Thinking…") : (locale === "es" ? "Razonamiento" : "Reasoning")}
        </span>
        {!open && isStreaming && tailPreview && (
          <span className="codex-think-preview truncate-text">{tailPreview}</span>
        )}
        {!isStreaming && (
          <span className="codex-think-meta">
            {Math.max(1, lines.length)} {locale === "es" ? (lines.length === 1 ? "línea" : "líneas") : (lines.length === 1 ? "line" : "lines")}
          </span>
        )}
      </button>
      {open && (
        <div
          className="codex-think-body"
          ref={preRef}
          onScroll={() => {
            const el = preRef.current;
            if (!el) return;
            stickRef.current =
              el.scrollHeight - el.scrollTop - el.clientHeight < 36;
          }}
        >
          {text}
        </div>
      )}
    </div>
  );
}

const ToolOutputPreview = memo(function ToolOutputPreview({ text, locale }: { text: string; locale: string }) {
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
}: {
  call: ActivityToolItem;
  open: boolean;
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
  const isError = ["error", "rejected", "denied", "cancelled", "timeout"].includes(call.status);
  const isPending = call.status === "pending_review";
  const isUncertain = call.status === "uncertain";
  // A command that ran and returned a code is a result (e.g. "already published"), not a tool failure.
  const exitedWithCode = call.status === "error" && typeof call.exitCode === "number" && call.exitCode > 0;
  const statusLabel = exitedWithCode ? (locale === "es" ? `Salió con código ${call.exitCode}` : `Exited with code ${call.exitCode}`)
    : isUncertain ? (locale === "es" ? "Resultado sin confirmar" : "Outcome unconfirmed") : locale === "es"
    ? ({ success: "Correcto", error: "Error", rejected: "Rechazado", denied: "Permiso denegado", cancelled: "Cancelado", timeout: "Tiempo agotado", pending_review: "Pendiente de revisión", running: "En ejecución" } as Record<string, string>)[call.status] ?? call.status
    : ({ success: "Succeeded", error: "Failed", rejected: "Rejected", denied: "Permission denied", cancelled: "Cancelled", timeout: "Timed out", pending_review: "Pending review", running: "Running" } as Record<string, string>)[call.status] ?? call.status;
  const [downloading, setDownloading] = useState(false);
  const [downloadError, setDownloadError] = useState("");
  const documentTool = isDocumentTool(call.name);
  const filePath = call.filePath;
  const pres = getToolPresentation(call.name, isRunning, locale);
  const target = summarizeToolArgs(call.argsJson);
  const hasBody = Boolean(call.diffPreview || shotB64 || call.outputPreview);

  return (
    <div className={`codex-tool-row status-${call.status}`}>
      <div
        className={`codex-tool-head ${hasBody ? "is-clickable" : ""}`}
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
        <span className="codex-tool-status" title={call.exitCode == null ? statusLabel : `${statusLabel} · exit ${call.exitCode}`} aria-label={statusLabel}>
          {isRunning ? (
            <RefreshCw size={12} className="spin" />
          ) : isPending || call.status === "timeout" ? (
            <Clock size={12} />
          ) : isError ? (
            <AlertCircle size={12} />
          ) : call.status === "success" ? (
            <Check size={12} />
          ) : (
            <AlertCircle size={12} />
          )}
        </span>
        <span className="codex-tool-icon">{pres.icon}</span>
        <span className="codex-tool-verb">{documentTool && isError ? (locale === "es" ? "Error al crear documento" : "Document creation failed") : pres.verb}</span>
        {target && (
          <span className="codex-tool-target truncate-text" title={target}>
            {target}
          </span>
        )}

        <div className="codex-tool-right">
          {(isRunning || isPending || isError || isUncertain) && <span className="tool-state-label">{statusLabel}</span>}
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
          {typeof call.durationMs === "number" && !isRunning && (
            <span className="codex-tool-ms tabular-nums">
              {call.durationMs >= 1000
                ? `${(call.durationMs / 1000).toFixed(1)}s`
                : `${call.durationMs}ms`}
            </span>
          )}
          {hasBody && (
            <span className="codex-tool-chev">
              {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
            </span>
          )}
        </div>
      </div>

      {downloadError && !call.undone && (
        <div className="codex-tool-body" role="alert">
          {locale === "es" ? "Error al descargar" : "Download failed"}: {downloadError}
        </div>
      )}
      {open && hasBody && (
        <div className="codex-tool-body">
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
          {call.outputPreview && (
            <div className="tool-output-toolbar" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, padding: "4px 8px" }}>
              <span style={{ fontSize: 11, color: isError ? "var(--text-primary)" : "var(--text-muted)" }}>
                {isError ? (locale === "es" ? "Error de ejecución" : "Execution error") : (locale === "es" ? "Vista previa del resultado" : "Output preview")}
              </span>
              <button type="button" className="icon-btn" aria-label={locale === "es" ? "Copiar resultado" : "Copy output"} title={locale === "es" ? "Copiar resultado" : "Copy output"} onClick={async () => {
                try {
                  await navigator.clipboard.writeText(call.outputPreview ?? "");
                  setCopyState("copied");
                } catch {
                  setCopyState("error");
                }
              }}>
                {copyState === "copied" ? <Check size={12} /> : <Copy size={12} />}
              </button>
              <span role="status" style={{ fontSize: 11 }}>
                {copyState === "copied" ? (locale === "es" ? "Copiado" : "Copied") : copyState === "error" ? (locale === "es" ? "No se pudo copiar" : "Copy failed") : ""}
              </span>
            </div>
          )}
          {call.outputPreview && (() => {
            if (call.name === "browser_action") {
              try {
                const parsed = JSON.parse(call.outputPreview) as Record<string, unknown>;
                const url = typeof parsed.url === "string" ? parsed.url : "";
                const note = typeof parsed.action_note === "string" ? parsed.action_note : "";
                const err = typeof parsed.error === "string" ? parsed.error : "";
                const interactiveCount = Array.isArray(parsed.interactive) ? parsed.interactive.length : 0;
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
            return <ToolOutputPreview text={call.outputPreview} locale={locale} />;
          })()}
        </div>
      )}
    </div>
  );
}

export function MessageQueueTray({
  items,
  onRemove,
  onRunNext,
  isBusy,
}: {
  items: QueuedMessageItem[];
  onRemove: (id: string) => void;
  onRunNext?: () => void;
  isBusy: boolean;
}) {
  const { locale } = useI18n();
  if (items.length === 0) return null;
  return (
    <div className="composer-queue-tray">
      <div className="composer-queue-head">
        <span className="composer-queue-title">
          <Clock size={12} />
          <span>
            {locale === "es"
              ? `En cola (${items.length})`
              : `Queued (${items.length})`}
          </span>
        </span>
        {!isBusy && onRunNext && (
          <button
            type="button"
            className="composer-queue-resume"
            onClick={onRunNext}
          >
            <span>{locale === "es" ? "Enviar ahora" : "Send now"}</span>
          </button>
        )}
      </div>
      <div className="composer-queue-list">
        {items.map((item, idx) => (
          <div key={item.id} className={`composer-queue-item${idx === 0 ? ' is-first' : ''}`}>
            <span className="composer-queue-idx">{idx + 1}</span>
            {item.attachments && item.attachments.length > 0 && (
              <span className="composer-queue-clip" title={locale === "es" ? `${item.attachments.length} archivo(s) adjunto(s)` : `${item.attachments.length} attached file(s)}`}>
                <Paperclip size={12} />
              </span>
            )}
            <span className="composer-queue-text truncate-text" title={item.text}>
              {item.text ||
                (locale === "es"
                  ? `${item.attachments?.length ?? 0} archivo(s) adjunto(s)`
                  : `${item.attachments?.length ?? 0} attached file(s)`)}
            </span>
            <button
              type="button"
              className="composer-queue-del"
              title={locale === "es" ? "Quitar de la cola" : "Remove from queue"}
              onClick={() => onRemove(item.id)}
            >
              <X size={12} />
            </button>
          </div>
        ))}
      </div>
    </div>
  );
}


let diagramSequence = 0;
function MermaidDiagram({ source }: { source: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let active = true;
    ref.current?.replaceChildren();
    setFailed(false);
    const timer = setTimeout(() => {
      void import("mermaid").then(({ default: mermaid }) => {
        if (!active) return null;
        mermaid.initialize({ startOnLoad: false, securityLevel: "strict", theme: "neutral", suppressErrorRendering: true });
        return mermaid.render("loors-diagram-" + (++diagramSequence), source);
      }).then((result) => {
        if (!result) return;
        const { svg } = result;
        if (!active || !ref.current) return;
        // Render in an image rather than injecting executable markup into the app.
        const img = document.createElement("img");
        img.alt = "Mermaid diagram";
        img.style.maxWidth = "100%";
        img.src = "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);
        ref.current.replaceChildren(img);
        setFailed(false);
      }).catch(() => { if (active) { ref.current?.replaceChildren(); setFailed(true); } });
    }, 350);
    return () => { active = false; clearTimeout(timer); };
  }, [source]);
  return <div style={{ overflowX: "auto", padding: 8 }}><div ref={ref} />{failed && <pre className="md-code-pre">{source}</pre>}</div>;
}

function CodeBlock({ lang, code, highlighted }: { lang: string; code: string; highlighted?: ReactNode }) {
  const [copied, setCopied] = useState(false);
  const [wrap, setWrap] = useState(false);
  const { locale } = useI18n();
  return (
    <div className="md-code-wrap">
      <div className="md-code-head">
        <span className="md-code-lang">{lang || "code"}</span>
        <div className="u-row-6 u-items-center">
        <button type="button" className="md-code-copy" aria-pressed={wrap} onClick={() => setWrap((v) => !v)}>
          {locale === "es" ? "Ajustar líneas" : "Wrap lines"}
        </button>
        <button
          type="button"
          className="md-code-copy"
          onClick={async () => {
            try {
              await navigator.clipboard.writeText(code);
              setCopied(true);
              setTimeout(() => setCopied(false), 1400);
            } catch { setCopied(false); }
          }}
        >
          {copied ? <Check size={12} /> : <Copy size={12} />}
          <span>{copied ? (locale === "es" ? "Copiado" : "Copied") : (locale === "es" ? "Copiar" : "Copy")}</span>
        </button>
        </div>
      </div>
      {lang.toLowerCase() === "mermaid" && <MermaidDiagram source={code} />}
      <pre className="md-code-pre" style={wrap ? { whiteSpace: "pre-wrap", overflowWrap: "anywhere" } : undefined}>
        <code>{highlighted ?? code}</code>
      </pre>
    </div>
  );
}

const markdownComponents: Components = {
  pre: ({ children }) => <>{children}</>,
  code: ({ className, children, node }) => {
    const match = /language-([^ ]+)/.exec(className || "");
    const plain = (n: unknown): string => {
      if (!n || typeof n !== "object") return "";
      const v = n as { value?: string; children?: unknown[] };
      return v.value ?? (v.children ?? []).map(plain).join("");
    };
    const value = node ? plain(node) : String(children);
    return match || value.endsWith("\n") ? <CodeBlock lang={match?.[1] || ""} code={value.replace(/\n$/, "")} highlighted={children} /> : <code className="md-inline-code">{children}</code>;
  },
  table: ({ children }) => <div className="md-table-wrap"><table className="md-table">{children}</table></div>,
  a: ({ href, children }) => <a className="md-link" href={href} target="_blank" rel="noreferrer noopener">{children}</a>,
  img: ({ alt }) => <span>{alt || "[image]"}</span>,
  p: ({ children }) => <p className="md-p">{children}</p>,
};
const ParsedMarkdown = memo(function ParsedMarkdown({ text }: { text: string }) {
  return <ReactMarkdown remarkPlugins={[remarkGfm, remarkMath]} rehypePlugins={[rehypeKatex, rehypeHighlight]} components={markdownComponents}>{text}</ReactMarkdown>;
});

export const MarkdownContent = memo(function MarkdownContent({ text, streaming = false }: { text: string; streaming?: boolean }) {
  const [snapshot, setSnapshot] = useState(text);
  const latest = useRef(text);
  latest.current = text;
  useEffect(() => {
    if (!streaming) return;
    const timer = setInterval(() => setSnapshot(latest.current), 120);
    return () => clearInterval(timer);
  }, [streaming]);
  useEffect(() => {
    if (!streaming) setSnapshot(text);
  }, [streaming, text]);
  return <div className="md-root"><ParsedMarkdown text={streaming ? snapshot : text} /></div>;
});

export function ModelLoadInlineBar({
  progress,
}: {
  progress: {
    stage: string;
    model_name: string;
    percent: number | null;
    message: string;
  };
}) {
  const pct = Math.max(0, Math.min(100, progress.percent ?? 12));
  const isUnloading = progress.stage === "unloading";
  return (
    <div className={`model-load-inline ${isUnloading ? "is-unloading" : ""}`}>
      <div className="model-load-inline-head">
        <RefreshCw size={12} className="spin" />
        <span className="model-load-inline-msg truncate-text">
          {progress.message}
        </span>
        {progress.percent != null && (
          <span className="model-load-inline-pct tabular-nums">{pct}%</span>
        )}
      </div>
      <div className="model-load-bar-track">
        <div
          className="model-load-bar-fill"
          style={{ width: `${pct}%` }}
        />
      </div>
    </div>
  );
}


type EffortLevel = ReasoningEffort;

const EFFORT_ORDER: EffortLevel[] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

const EFFORT_TEXT: Record<EffortLevel, { es: [string, string]; en: [string, string] }> = {
  off: { es: ["Sin thinking", "Respuesta directa y rápida"], en: ["No thinking", "Direct, fast reply"] },
  minimal: { es: ["Mínimo", "Casi sin razonar"], en: ["Minimal", "Barely reasons"] },
  low: { es: ["Bajo", "Razonamiento breve"], en: ["Low", "Brief reasoning"] },
  medium: { es: ["Medio", "Equilibrado"], en: ["Medium", "Balanced"] },
  high: { es: ["Alto", "Razonamiento profundo"], en: ["High", "Deep reasoning"] },
  xhigh: { es: ["Muy alto", "Razonamiento máximo del modelo"], en: ["Extra high", "The model's deepest reasoning"] },
  max: { es: ["Máximo", "Sin límite de razonamiento"], en: ["Max", "No reasoning limit"] },
};

interface ReasoningCapsInfo {
  supported: boolean;
  levels: EffortLevel[];
  canDisable: boolean;
  /** Read from the model's own chat template; otherwise a guess from its name. */
  fromModel: boolean;
}

const reasoningCapsCache = new Map<string, ReasoningCapsInfo | null>();

/** What the model really offers (read from its chat template), or null while unknown. */
function useReasoningCaps(modelPath: string): ReasoningCapsInfo | null {
  const [caps, setCaps] = useState<ReasoningCapsInfo | null>(() => reasoningCapsCache.get(modelPath) ?? null);
  useEffect(() => {
    if (!modelPath) {
      setCaps(null);
      return;
    }
    if (reasoningCapsCache.has(modelPath)) {
      setCaps(reasoningCapsCache.get(modelPath) ?? null);
      return;
    }
    let cancelled = false;
    setCaps(null);
    invoke<{ supported: boolean; levels: string[]; canDisable: boolean } | null>("get_reasoning_caps", { modelPath })
      .then((found) => {
        const info = found
          ? {
              supported: found.supported,
              levels: EFFORT_ORDER.filter((id) => id !== "off" && found.levels.includes(id)),
              canDisable: found.canDisable,
              fromModel: true,
            }
          : null;
        reasoningCapsCache.set(modelPath, info);
        if (!cancelled) setCaps(info);
      })
      .catch(() => {
        // Cloud models and plain browser previews have no local template.
        reasoningCapsCache.set(modelPath, null);
      });
    return () => {
      cancelled = true;
    };
  }, [modelPath]);
  return caps;
}

/** The offered level closest to `value`, preferring the lower one on a tie. */
function nearestEffort(value: EffortLevel, offered: EffortLevel[]): EffortLevel {
  if (offered.includes(value)) return value;
  const rank = EFFORT_ORDER.indexOf(value);
  return [...offered].sort((a, b) => {
    const da = Math.abs(EFFORT_ORDER.indexOf(a) - rank);
    const db = Math.abs(EFFORT_ORDER.indexOf(b) - rank);
    return da - db || EFFORT_ORDER.indexOf(a) - EFFORT_ORDER.indexOf(b);
  })[0] ?? value;
}

export function ReasoningEffortSelect({
  value,
  onChange,
  modelPath = "",
  disabled = false,
  showLabel = false,
}: {
  value: ReasoningEffort;
  onChange: (next: ReasoningEffort) => void;
  modelPath?: string;
  disabled?: boolean;
  showLabel?: boolean;
}) {
  const { locale } = useI18n();
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const lang = locale === "es" ? "es" : "en";
  const effortLabel = locale === "es" ? "Esfuerzo de razonamiento" : "Reasoning effort";
  const modelCaps = useReasoningCaps(modelPath);
  const guess = modelPath
    ? detectModelReasoningCaps(modelPath, locale)
    : { supported: true, allowOff: true, hint: "" };
  // The model's own template wins. Without one (cloud, unreadable file) fall back to the name
  // guess and keep the selector available so new models can still be tuned.
  const caps: ReasoningCapsInfo = modelCaps ?? {
    supported: true,
    levels: ["low", "medium", "high"],
    canDisable: guess.supported ? guess.allowOff : true,
    fromModel: false,
  };
  const noReasoning = caps.fromModel && !caps.supported;
  const offered: EffortLevel[] = noReasoning
    ? []
    : [...(caps.canDisable ? (["off"] as EffortLevel[]) : []), ...caps.levels];
  const effectiveValue = offered.length > 0 ? nearestEffort(value, offered) : value;
  const visibleOptions = offered.map((id) => ({ id, label: EFFORT_TEXT[id][lang][0], short: EFFORT_TEXT[id][lang][0], desc: EFFORT_TEXT[id][lang][1] }));
  const current = visibleOptions.find((o) => o.id === effectiveValue);
  const hint = noReasoning
    ? locale === "es" ? "Este modelo no tiene razonamiento" : "This model has no reasoning mode"
    : caps.fromModel
      ? locale === "es" ? "Niveles que ofrece el modelo" : "Levels the model offers"
      : guess.hint;

  // Keep the stored choice valid for the model that is loaded now.
  useEffect(() => {
    if (modelCaps && offered.length > 0 && effectiveValue !== value) onChange(effectiveValue);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [modelCaps, effectiveValue, value]);

  if (noReasoning) {
    return (
      <div className="effort-pop-wrap">
        <button type="button" disabled className="effort-pill-btn is-off" aria-label={`${effortLabel}: ${hint}`} title={hint}>
          <Brain size={12} />
          <span>{locale === "es" ? "Sin razonamiento" : "No reasoning"}</span>
        </button>
      </div>
    );
  }
  const shown = current ?? visibleOptions[0];

  return (
    <div className="effort-pop-wrap" ref={wrapRef}>
      <button
        type="button"
        disabled={disabled}
        className={`effort-pill-btn ${effectiveValue === "off" ? "is-off" : ""} ${open ? "is-open" : ""}`}
        aria-label={`${effortLabel}: ${shown.label}`}
        aria-expanded={open}
        title={`${effortLabel}: ${shown.label}${hint ? ` (${hint})` : ""}`}
        onClick={() => setOpen((v) => !v)}
      >
        <Brain size={12} />
        <span>{showLabel ? `${locale === "es" ? "Razonamiento" : "Reasoning"} · ${shown.short}` : shown.short}</span>
        <ChevronUp size={12} className="effort-pill-chev" />
      </button>

      {open && (
        <div className="effort-popover" role="menu">
          <div className="effort-popover-title">{effortLabel}</div>
          {visibleOptions.map((opt) => {
            const active = opt.id === effectiveValue;
            return (
              <button
                key={opt.id}
                type="button"
                role="menuitem"
                className={`effort-pop-item ${active ? "active" : ""}`}
                onClick={() => {
                  onChange(opt.id);
                  setOpen(false);
                }}
              >
                <div className="effort-pop-item-text">
                  <span className="effort-pop-item-label">{opt.label}</span>
                  <span className="effort-pop-item-desc">{opt.desc}</span>
                </div>
                {active && <Check size={12} className="u-accent-fg u-shrink-0" />}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}


interface TreeNode {
  name: string;
  path: string;
  isDir: boolean;
  children: TreeNode[];
}

function buildFileTree(paths: string[]): TreeNode[] {
  const root: TreeNode[] = [];
  const dirMap = new Map<string, TreeNode>();

  for (const raw of paths) {
    const clean = raw.replace(/\\/g, "/").replace(/^\/+/, "");
    if (!clean) continue;
    const parts = clean.split("/").filter(Boolean);
    let currentChildren = root;
    let accum = "";

    for (let i = 0; i < parts.length; i++) {
      const part = parts[i];
      accum = accum ? `${accum}/${part}` : part;
      const isDir = i < parts.length - 1;

      if (isDir) {
        let dirNode = dirMap.get(accum);
        if (!dirNode) {
          dirNode = { name: part, path: accum, isDir: true, children: [] };
          dirMap.set(accum, dirNode);
          currentChildren.push(dirNode);
        }
        currentChildren = dirNode.children;
      } else {
        currentChildren.push({
          name: part,
          path: raw,
          isDir: false,
          children: [],
        });
      }
    }
  }

  const sortNodes = (nodes: TreeNode[]) => {
    nodes.sort((a, b) => {
      if (a.isDir !== b.isDir) return a.isDir ? -1 : 1;
      return a.name.localeCompare(b.name, undefined, { sensitivity: "base" });
    });
    for (const n of nodes) {
      if (n.isDir) sortNodes(n.children);
    }
  };
  sortNodes(root);
  return root;
}

export function WorkspaceFileTree({
  files,
  pinnedFiles,
  filterActive,
  onOpenFile,
  onTogglePin,
}: {
  files: string[];
  pinnedFiles: string[];
  filterActive: boolean;
  onOpenFile: (relPath: string) => void;
  onTogglePin: (relPath: string) => void;
}) {
  const { locale } = useI18n();
  const [expandedDirs, setExpandedDirs] = useState<Record<string, boolean>>({});
  const tree = buildFileTree(files);

  const toggleDir = (dirPath: string) => {
    setExpandedDirs((prev) => ({ ...prev, [dirPath]: !prev[dirPath] }));
  };

  const renderNode = (node: TreeNode, depth: number): ReactNode => {
    if (node.isDir) {
      const isOpen = filterActive ? true : Boolean(expandedDirs[node.path]);
      return (
        <div key={`d:${node.path}`}>
          <div
            className="vsc-tree-row is-dir"
            style={{ paddingLeft: 8 + depth * 14 }}
            onClick={() => toggleDir(node.path)}
            title={node.path}
          >
            <span className="vsc-tree-chev">
              {isOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
            </span>
            <span className="vsc-tree-folder-icon">
              {isOpen ? <FolderOpen size={14} /> : <Folder size={14} />}
            </span>
            <span className="vsc-tree-name truncate-text">{node.name}</span>
          </div>
          {isOpen && (
            <div className="vsc-tree-children">
              {node.children.map((child) => renderNode(child, depth + 1))}
            </div>
          )}
        </div>
      );
    }

    const isPinned = pinnedFiles.includes(node.path);
    const isCode = /\.(ts|tsx|js|jsx|rs|py|go|cpp|c|h|cs|java|css|html|json|toml|yaml|yml|sh|ps1)$/i.test(
      node.name
    );
    return (
      <div
        key={`f:${node.path}`}
        className={`vsc-tree-row is-file ${isPinned ? "is-pinned" : ""}`}
        style={{ paddingLeft: 22 + depth * 14 }}
        onClick={() => onOpenFile(node.path)}
        title={node.path}
      >
        <span className="vsc-tree-file-icon">
          {isCode ? <FileCode2 size={12} /> : <FileText size={12} />}
        </span>
        <span className="vsc-tree-name truncate-text">{node.name}</span>
        <button
          type="button"
          className={`vsc-tree-pin icon-btn ${isPinned ? "active" : ""}`}
          title={isPinned
            ? (locale === "es" ? "Desfijar del chat" : "Unpin from chat")
            : (locale === "es" ? "Fijar al contexto del chat" : "Pin to chat context")}
          aria-label={isPinned
            ? (locale === "es" ? "Desfijar del chat" : "Unpin from chat")
            : (locale === "es" ? "Fijar al contexto del chat" : "Pin to chat context")}
          onClick={(e) => {
            e.stopPropagation();
            onTogglePin(node.path);
          }}
        >
          <Pin size={12} />
        </button>
      </div>
    );
  };

  return <div className="vsc-tree-root">{tree.map((n) => renderNode(n, 0))}</div>;
}
