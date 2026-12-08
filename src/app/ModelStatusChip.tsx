import { useEffect, useRef, useState } from "react";
import { Boxes, MemoryStick, X } from "lucide-react";
import { parseGgufMetadata } from "../types/graph";
import type { StudioCtx } from "./useStudioState";

/**
 * What is in memory right now. A dot at the bottom of the rail (green = loaded, spinner = loading);
 * the details and the destructive "unload" live in a popover, away from the top bar.
 */
export function ModelStatusChip({ ctx }: { ctx: StudioCtx }) {
  const { locale, loadedModelName, loadedContextSize, modelLoadProgress, activeRuntimeLabel, handleUnloadModel, setSettingsTab, setSettingsOpen } = ctx;
  const es = locale === "es";
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);

  const loading = Boolean(
    modelLoadProgress &&
      (modelLoadProgress.stage === "unloading" || modelLoadProgress.stage === "starting" || modelLoadProgress.stage === "loading"),
  );

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  if (!loading && !loadedModelName) return null;

  const name = parseGgufMetadata(loading && modelLoadProgress ? modelLoadProgress.model_name : (loadedModelName ?? "")).baseName;
  const title = loading
    ? `${es ? "Cargando" : "Loading"} ${name}${modelLoadProgress?.percent != null ? ` · ${modelLoadProgress.percent}%` : ""}`
    : `${es ? "Modelo local en memoria" : "Local model in memory"}: ${name}`;

  return (
    <div className="model-chip" ref={rootRef}>
      <button
        type="button"
        className={`app-rail-btn model-chip-btn${loading ? " is-loading" : ""}`}
        aria-label={title}
        aria-expanded={open}
        title={title}
        onClick={() => setOpen((v) => !v)}
      >
        {/* A memory module that fills up while the model is copied into RAM/VRAM, and stays lit once loaded. */}
        <span
          className={`model-chip-ram${loading ? " is-filling" : ""}${loading && modelLoadProgress?.percent != null ? " has-percent" : ""}`}
          style={loading && modelLoadProgress?.percent != null ? ({ "--fill": `${Math.min(100, Math.max(0, modelLoadProgress.percent))}%` } as React.CSSProperties) : undefined}
          aria-hidden="true"
        >
          <MemoryStick size={18} className="model-chip-ram-base" />
          <MemoryStick size={18} className="model-chip-ram-lit" />
        </span>
      </button>
      {open && (
        <div className="model-chip-pop" role="dialog" aria-label={es ? "Modelo local" : "Local model"}>
          <div className="model-chip-pop-label">{loading ? (es ? "Cargando" : "Loading") : es ? "En memoria" : "In memory"}</div>
          <div className="model-chip-pop-name" title={name}>{name}</div>
          {loading ? (
            <>
              <div className="topbar-load-track">
                <div className="topbar-load-fill" style={{ width: `${Math.max(4, modelLoadProgress?.percent ?? 10)}%` }} />
              </div>
              {modelLoadProgress?.message && <div className="model-chip-pop-meta">{modelLoadProgress.message}</div>}
            </>
          ) : (
            <div className="model-chip-pop-meta">
              {activeRuntimeLabel}
              {loadedContextSize ? ` · ${loadedContextSize} ctx` : ""}
            </div>
          )}
          <div className="model-chip-pop-actions">
            <button
              type="button"
              className="btn-secondary"
              onClick={() => {
                setOpen(false);
                setSettingsTab("models");
                setSettingsOpen(true);
              }}
            >
              <Boxes size={13} />
              <span>{es ? "Gestionar modelos" : "Manage models"}</span>
            </button>
            {!loading && (
              <button
                type="button"
                className="btn-secondary"
                title={es ? "Libera la VRAM; recargarlo tarda" : "Frees VRAM; reloading takes a while"}
                onClick={() => {
                  setOpen(false);
                  void handleUnloadModel();
                }}
              >
                <X size={13} />
                <span>{es ? "Descargar" : "Unload"}</span>
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
