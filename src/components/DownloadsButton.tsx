import { useEffect, useState } from "react";
import {
  AlertCircle,
  Check,
  Download,
  Pause,
  Play,
  RefreshCw,
  Trash2,
  X,
} from "lucide-react";
import { useGraphStore } from "../store/useGraphStore";
import { useI18n } from "../i18n";
import { usePopover } from "../lib/usePopover";
import { isDownloadInFlight, isSpeechModel, parseGgufMetadata, type ModelDownloadItem } from "../types/graph";

interface DownloadsButtonProps {
  onNotice?: (msg: string) => void;
}

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }
  if (bytes >= 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

function formatSpeed(bps: number | null | undefined): string | null {
  if (!bps || bps <= 0) return null;
  if (bps >= 1024 * 1024) {
    return `${(bps / (1024 * 1024)).toFixed(1)} MB/s`;
  }
  return `${Math.round(bps / 1024)} KB/s`;
}

function formatEta(item: ModelDownloadItem): string | null {
  if (
    !item.speed_bps ||
    item.speed_bps <= 0 ||
    !item.total_bytes ||
    item.total_bytes <= item.downloaded_bytes
  ) {
    return null;
  }
  const secs = Math.ceil((item.total_bytes - item.downloaded_bytes) / item.speed_bps);
  if (secs < 60) return `~${secs}s`;
  const mins = Math.floor(secs / 60);
  const remSecs = secs % 60;
  if (mins < 60) return `~${mins}m ${remSecs.toString().padStart(2, "0")}s`;
  const hrs = Math.floor(mins / 60);
  return `~${hrs}h ${mins % 60}m`;
}

/** Model downloads in the side rail: a ring that fills as they advance, and the list on click. */
export function DownloadsButton({ onNotice }: DownloadsButtonProps) {
  const { locale } = useI18n();
  const modelDownloads = useGraphStore((s) => s.modelDownloads);
  const { open, setOpen, rootRef } = usePopover();
  const [seenAt, setSeenAt] = useState(() => Date.now());
  const startModelDownload = useGraphStore((s) => s.startModelDownload);
  const cancelModelDownload = useGraphStore((s) => s.cancelModelDownload);
  const pauseModelDownload = useGraphStore((s) => s.pauseModelDownload);
  const resumeModelDownload = useGraphStore((s) => s.resumeModelDownload);
  const dismissModelDownload = useGraphStore((s) => s.dismissModelDownload);
  const clearFinishedDownloads = useGraphStore((s) => s.clearFinishedDownloads);
  const activeModelPath = useGraphStore((s) => s.activeModelPath);
  const setActiveModelPath = useGraphStore((s) => s.setActiveModelPath);

  // Active first, then finished. Within each group keep the start order: sorting by the last
  // update would reshuffle the rows on every progress event and make them flicker.
  const items = Object.values(modelDownloads).sort((a, b) => {
    const aActive = isDownloadInFlight(a.stage) ? 0 : 1;
    const bActive = isDownloadInFlight(b.stage) ? 0 : 1;
    return aActive - bActive;
  });

  const activeItems = items.filter((d) => isDownloadInFlight(d.stage));
  const pausedCount = activeItems.filter((d) => d.stage === "paused").length;
  const allPaused = activeItems.length > 0 && pausedCount === activeItems.length;
  const finishedCount = items.length - activeItems.length;

  const aggregatePct = (() => {
    if (activeItems.length === 0) return 100;
    let sumDone = 0;
    let sumTotal = 0;
    for (const d of activeItems) {
      if (d.total_bytes && d.total_bytes > 0) {
        sumDone += d.downloaded_bytes;
        sumTotal += d.total_bytes;
      }
    }
    if (sumTotal > 0) {
      return Math.min(100, Math.round((sumDone / sumTotal) * 100));
    }
    const pcts = activeItems.map((d) => d.percent ?? 0);
    return Math.round(pcts.reduce((a, b) => a + b, 0) / pcts.length);
  })();

  const speedLabel = formatSpeed(activeItems.reduce((acc, d) => acc + (d.speed_bps ?? 0), 0));

  // A dot for what ended while the list was closed.
  const lastEnd = Math.max(0, ...items.filter((d) => !isDownloadInFlight(d.stage)).map((d) => d.updatedAt));
  useEffect(() => {
    if (open) setSeenAt(Date.now());
  }, [open, lastEnd]);
  const unseen = !open && items.some((d) => !isDownloadInFlight(d.stage) && d.stage !== "cancelled" && d.updatedAt > seenAt);
  const unseenError = unseen && items.some((d) => d.stage === "error" && d.updatedAt > seenAt);

  const name = locale === "es" ? "Descargas" : "Downloads";
  const title = activeItems.length === 0
    ? name
    : [
        name,
        `${aggregatePct}%`,
        allPaused ? (locale === "es" ? "en pausa" : "paused") : speedLabel,
      ].filter(Boolean).join(" · ");

  return (
    <div className="downloads-rail" ref={rootRef}>
      <button
        type="button"
        className="app-rail-btn"
        aria-label={title}
        aria-expanded={open}
        title={title}
        onClick={() => setOpen((v) => !v)}
      >
        <Download size={18} />
        {activeItems.length > 0 && (
          <span className={`downloads-ring${allPaused ? " is-paused" : ""}`} aria-hidden="true">
            <svg viewBox="0 0 36 36">
              <circle cx="18" cy="18" r="16" />
              <circle cx="18" cy="18" r="16" pathLength="100" strokeDasharray={`${Math.max(3, aggregatePct)} 100`} />
            </svg>
          </span>
        )}
        {unseen && <span className={`app-rail-dot${unseenError ? " is-error" : ""}`} />}
      </button>
      {open && (
        <div className="downloads-drawer" role="dialog" aria-label={locale === "es" ? "Descargas de modelos" : "Model downloads"}>
          <div className="downloads-drawer-head">
            <div className="downloads-drawer-title">
              <span>
                {locale === "es" ? "Descargas de modelos" : "Model downloads"}
              </span>
              {activeItems.length > 0 && (
                <span className="downloads-count-pill">
                  {activeItems.length}{" "}
                  {locale === "es"
                    ? activeItems.length === 1
                      ? "activa"
                      : "activas"
                    : "active"}
                </span>
              )}
            </div>
            <div className="downloads-drawer-actions">
              {finishedCount > 0 && (
                <button
                  type="button"
                  className="downloads-head-btn"
                  title={locale === "es" ? "Limpiar completadas" : "Clear finished"}
                  onClick={clearFinishedDownloads}
                >
                  <Trash2 size={12} />
                  <span>{locale === "es" ? "Limpiar" : "Clear"}</span>
                </button>
              )}
            </div>
          </div>

          {items.length === 0 && (
            <p className="downloads-empty">
              {locale === "es"
                ? "Nada por aquí. Los modelos que descargues en Configuración → Modelos locales aparecerán en esta lista."
                : "Nothing here yet. Models you download in Settings → Local models show up in this list."}
            </p>
          )}
          <div className="downloads-list">
            {items.map((item) => {
              const meta = parseGgufMetadata(item.filename, item.total_bytes ?? 0);
              const isRunning = isDownloadInFlight(item.stage);
              const isPaused = item.stage === "paused";
              const isDone = item.stage === "done";
              const isErr = item.stage === "error" || item.stage === "cancelled";
              const pct = Math.min(100, Math.max(0, item.percent ?? (isDone ? 100 : 0)));
              const speed = formatSpeed(item.speed_bps);
              const eta = formatEta(item);
              const isActiveModel =
                Boolean(item.saved_path) && activeModelPath === item.saved_path;

              return (
                <div
                  key={item.key}
                  className={`dl-item ${isDone ? "is-done" : isErr ? "is-error" : "is-running"}${isPaused ? " is-paused" : ""}`}
                >
                  <div className="dl-item-top">
                    <div className="dl-item-info">
                      <div className="dl-item-title-row">
                        <span className={`quant-pill ${meta.quantColor}`}>
                          {meta.quant}
                        </span>
                        <span className="dl-item-name truncate-text" title={item.filename}>
                          {meta.baseName || item.filename}
                        </span>
                      </div>
                      <div className="dl-item-repo truncate-text" title={item.repo_id}>
                        {item.repo_id}
                      </div>
                    </div>

                    <div className="dl-item-controls">
                      {isRunning && (
                        <button
                          type="button"
                          className="icon-btn"
                          title={
                            isPaused
                              ? locale === "es" ? "Reanudar descarga" : "Resume download"
                              : locale === "es" ? "Pausar descarga" : "Pause download"
                          }
                          onClick={() =>
                            void (isPaused ? resumeModelDownload : pauseModelDownload)(
                              item.repo_id,
                              item.filename
                            )
                          }
                        >
                          {isPaused ? <Play size={14} /> : <Pause size={14} />}
                        </button>
                      )}
                      {isRunning && (
                        <button
                          type="button"
                          className="icon-btn danger"
                          title={locale === "es" ? "Cancelar descarga" : "Cancel download"}
                          onClick={() =>
                            void cancelModelDownload(item.repo_id, item.filename)
                          }
                        >
                          <X size={14} />
                        </button>
                      )}
                      {isDone && item.saved_path && !isSpeechModel(item.filename) && (
                        <button
                          type="button"
                          className={
                            isActiveModel ? "btn-mini active-select" : "btn-mini"
                          }
                          onClick={() => {
                            setActiveModelPath(item.saved_path!);
                            onNotice?.(
                              locale === "es"
                                ? `Modelo seleccionado: ${meta.baseName || item.filename}`
                                : `Selected model: ${meta.baseName || item.filename}`
                            );
                          }}
                        >
                          <Check size={12} />
                          <span>
                            {isActiveModel
                              ? locale === "es"
                                ? "Activo"
                                : "Active"
                              : locale === "es"
                                ? "Usar"
                                : "Use"}
                          </span>
                        </button>
                      )}
                      {isErr && (
                        <button
                          type="button"
                          className="icon-btn"
                          title={locale === "es" ? "Reintentar descarga" : "Retry download"}
                          onClick={() =>
                            void startModelDownload(
                              item.repo_id,
                              item.filename,
                              item.total_bytes
                            )
                          }
                        >
                          <RefreshCw size={12} />
                        </button>
                      )}
                      {!isRunning && (
                        <button
                          type="button"
                          className="icon-btn"
                          title={locale === "es" ? "Ocultar" : "Dismiss"}
                          onClick={() => dismissModelDownload(item.key)}
                        >
                          <X size={12} />
                        </button>
                      )}
                    </div>
                  </div>

                  {isRunning && (
                    <>
                      <div className="dl-progress-track">
                        <div
                          className="dl-progress-fill"
                          style={{ width: `${Math.max(2, pct)}%` }}
                        />
                      </div>
                      <div className="dl-item-metrics tabular-nums">
                        <span>
                          {formatBytes(item.downloaded_bytes)}
                          {item.total_bytes ? ` / ${formatBytes(item.total_bytes)}` : ""}
                        </span>
                        <span>
                          {[
                            `${pct.toFixed(1)}%`,
                            isPaused ? (locale === "es" ? "En pausa" : "Paused")
                              : item.stage === "starting" && item.downloaded_bytes > 0
                                ? (locale === "es" ? "Comprobando lo descargado…" : "Checking what is already here…")
                                : speed,
                            isPaused ? null : eta,
                          ]
                            .filter(Boolean)
                            .join(" · ")}
                        </span>
                      </div>
                    </>
                  )}

                  {isDone && (
                    <div className="dl-item-status-ok">
                      <Check size={12} />
                      <span>
                        {locale === "es" ? "Descargado" : "Downloaded"}
                        {item.total_bytes ? ` · ${formatBytes(item.total_bytes)}` : ""}
                      </span>
                    </div>
                  )}

                  {isErr && (
                    <div className="dl-item-status-err">
                      <AlertCircle size={12} />
                      <span className="truncate-text" title={item.message}>
                        {item.stage === "cancelled"
                          ? locale === "es"
                            ? "Descarga cancelada"
                            : "Download cancelled"
                          : item.message}
                      </span>
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}
