import { useCallback, useEffect, useMemo, useState } from "react";
import { Copy, RefreshCw, Search, X } from "lucide-react";
import { invoke } from "../lib/bridge";

const LEVELS = ["ERROR", "WARN", "INFO", "DEBUG"] as const;
type Level = (typeof LEVELS)[number];

interface Entry {
  time: number;
  level: Level;
  source: string;
  message: string;
  count: number;
  lastTime: number;
  raw: string;
}

const LINE = /^(\d+(?:\.\d+)?)\s+(ERROR|WARN|INFO|DEBUG|TRACE)\s+(?:\[([^\]]+)\]\s*)?([\s\S]*)$/;

function parse(line: string): Entry {
  const m = LINE.exec(line);
  if (!m) return { time: 0, level: "INFO", source: "", message: line, count: 1, lastTime: 0, raw: line };
  const level: Level = m[2] === "TRACE" ? "DEBUG" : (m[2] as Level);
  const time = Number(m[1]);
  return { time, level, source: m[3] ?? "", message: m[4], count: 1, lastTime: time, raw: line };
}

/** Fold consecutive identical events into one row with a repeat count. */
function collapse(entries: Entry[]): Entry[] {
  const out: Entry[] = [];
  for (const e of entries) {
    const prev = out[out.length - 1];
    if (prev && prev.level === e.level && prev.source === e.source && prev.message === e.message) {
      prev.count += 1;
      prev.lastTime = e.time;
    } else {
      out.push({ ...e });
    }
  }
  return out;
}

function clock(epoch: number): string {
  if (!epoch) return "--:--:--";
  const d = new Date(epoch * 1000);
  const p = (n: number, w = 2) => String(n).padStart(w, "0");
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}.${p(d.getMilliseconds(), 3)}`;
}

function readLog() {
  return invoke<[boolean, string[]]>("read_diagnostics");
}

export function DiagnosticsPanel({ spanish }: { spanish: boolean }) {
  const es = spanish;
  const [snapshot, setSnapshot] = useState<[boolean, string[]]>();
  const [error, setError] = useState(false);
  const [levels, setLevels] = useState<Set<Level>>(new Set(LEVELS));
  const [source, setSource] = useState("ALL");
  const [query, setQuery] = useState("");
  const [newestFirst, setNewestFirst] = useState(true);
  const [group, setGroup] = useState(true);
  const [copied, setCopied] = useState(false);

  const refresh = useCallback(async (debug?: boolean) => {
    try {
      if (debug !== undefined) await invoke("set_diagnostic_debug", { enabled: debug });
      setSnapshot(await readLog());
      setError(false);
    } catch {
      setError(true);
    }
  }, []);

  useEffect(() => {
    void readLog().then(setSnapshot).catch(() => setError(true));
  }, []);

  const entries = useMemo(() => (snapshot?.[1] ?? []).map(parse), [snapshot]);
  const counts = useMemo(() => {
    const c: Record<Level, number> = { ERROR: 0, WARN: 0, INFO: 0, DEBUG: 0 };
    for (const e of entries) c[e.level] += 1;
    return c;
  }, [entries]);
  const sources = useMemo(() => [...new Set(entries.map((e) => e.source).filter(Boolean))].sort(), [entries]);

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    const filtered = entries.filter(
      (e) => levels.has(e.level) && (source === "ALL" || e.source === source) && (!q || e.raw.toLowerCase().includes(q)),
    );
    const rows = group ? collapse(filtered) : filtered;
    return newestFirst ? [...rows].reverse() : rows;
  }, [entries, levels, source, query, group, newestFirst]);

  const toggleLevel = (level: Level) =>
    setLevels((prev) => {
      const next = new Set(prev);
      if (next.has(level)) next.delete(level);
      else next.add(level);
      return next;
    });

  const filtering = levels.size !== LEVELS.length || source !== "ALL" || query.trim() !== "";
  const reset = () => {
    setLevels(new Set(LEVELS));
    setSource("ALL");
    setQuery("");
  };

  async function copyVisible() {
    const text = visible.map((e) => `${clock(e.time)} ${e.level} ${e.source ? `[${e.source}] ` : ""}${e.message}${e.count > 1 ? ` (x${e.count})` : ""}`).join("\n");
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      setError(true);
    }
  }

  const levelLabel: Record<Level, string> = { ERROR: "error", WARN: "warn", INFO: "info", DEBUG: "debug" };
  return (
    <section className="diag">
      <p className="diag-intro">
        {es ? "Hasta 250 eventos recientes de los últimos siete días." : "Up to 250 recent events from the past seven days."}
      </p>

      <div className="diag-toolbar">
        <div className="diag-levels" role="group" aria-label={es ? "Niveles" : "Levels"}>
          {LEVELS.map((level) => (
            <button
              key={level}
              type="button"
              className={`diag-chip lvl-${level.toLowerCase()} ${levels.has(level) ? "on" : ""}`}
              aria-pressed={levels.has(level)}
              onClick={() => toggleLevel(level)}
            >
              {levelLabel[level]} <b>{counts[level]}</b>
            </button>
          ))}
        </div>
        <label className="diag-search">
          <Search size={13} aria-hidden="true" />
          <input
            type="search"
            value={query}
            placeholder={es ? "Buscar en el registro…" : "Search the log…"}
            aria-label={es ? "Buscar" : "Search"}
            onChange={(e) => setQuery(e.target.value)}
          />
          {query && (
            <button type="button" className="icon-btn" aria-label={es ? "Borrar búsqueda" : "Clear search"} onClick={() => setQuery("")}>
              <X size={12} />
            </button>
          )}
        </label>
        <select aria-label={es ? "Origen" : "Source"} value={source} onChange={(e) => setSource(e.target.value)}>
          <option value="ALL">{es ? "Todos los orígenes" : "All sources"}</option>
          {sources.map((s) => <option key={s} value={s}>{s}</option>)}
        </select>
      </div>

      <div className="diag-toolbar diag-toolbar-sub">
        <label className="diag-check">
          <input type="checkbox" checked={group} onChange={(e) => setGroup(e.target.checked)} />
          {es ? "Agrupar repetidos" : "Group repeats"}
        </label>
        <label className="diag-check">
          <input type="checkbox" checked={newestFirst} onChange={(e) => setNewestFirst(e.target.checked)} />
          {es ? "Más recientes primero" : "Newest first"}
        </label>
        <label className="diag-check" title={es ? "Registra también mensajes de depuración hasta que cierres la aplicación" : "Also record debug messages until you close the app"}>
          <input type="checkbox" checked={snapshot?.[0] ?? false} disabled={!snapshot} onChange={(e) => void refresh(e.target.checked)} />
          {es ? "DEBUG en esta ejecución" : "DEBUG for this run"}
        </label>
        <span className="diag-spacer" />
        <button type="button" className="btn-secondary" onClick={() => void copyVisible()} disabled={!visible.length}>
          <Copy size={13} /> {copied ? (es ? "Copiado" : "Copied") : es ? "Copiar" : "Copy"}
        </button>
        <button type="button" className="btn-secondary" onClick={() => void refresh()}>
          <RefreshCw size={13} /> {es ? "Actualizar" : "Refresh"}
        </button>
      </div>

      {error && <p role="alert" className="diag-error">{es ? "No se pudo acceder al registro." : "The log could not be accessed."}</p>}

      <div className="diag-status">
        {es ? `${visible.length} filas · ${entries.length} eventos` : `${visible.length} rows · ${entries.length} events`}
        {filtering && (
          <button type="button" className="diag-reset" onClick={reset}>{es ? "Quitar filtros" : "Clear filters"}</button>
        )}
      </div>

      <div className="diag-log" role="log" tabIndex={0} aria-label={es ? "Registro de la aplicación" : "Application log"}>
        {visible.length === 0 ? (
          <div className="diag-empty">
            {entries.length === 0
              ? es ? "Todavía no hay eventos." : "No events yet."
              : es ? "Ningún evento coincide con los filtros." : "No events match the filters."}
          </div>
        ) : (
          visible.map((e, i) => (
            <div key={`${e.time}-${i}`} className={`diag-row lvl-${e.level.toLowerCase()}`}>
              <time title={e.time ? new Date(e.time * 1000).toLocaleString() : undefined}>{clock(e.time)}</time>
              <span className="diag-level">{levelLabel[e.level]}</span>
              <span className="diag-source">{e.source}</span>
              <span className="diag-msg">
                {e.message}
                {e.count > 1 && <b className="diag-count" title={es ? "Repetido" : "Repeated"}>×{e.count}</b>}
              </span>
            </div>
          ))
        )}
      </div>
    </section>
  );
}
