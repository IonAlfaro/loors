import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Boxes, Cloud, MemoryStick, X } from "lucide-react";
import { parseGgufMetadata, type CloudProviderConfig } from "../types/graph";
import type { StudioCtx } from "./useStudioState";

/**
 * The model in use. A memory module for a local model (it fills while loading, lit once loaded),
 * a cloud for a cloud/API model, which takes no memory; the details and the destructive "unload"
 * of a local model live in a popover, away from the top bar.
 */
export function ModelStatusChip({ ctx }: { ctx: StudioCtx }) {
  const { locale, loadedModelName, loadedContextSize, activeCloudModel, modelLoadProgress, activeRuntimeLabel, handleUnloadModel, setSettingsTab, setSettingsOpen } = ctx;
  const es = locale === "es";
  const [open, setOpen] = useState(false);
  const [providerNames, setProviderNames] = useState<Record<string, string>>({});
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

  const cloud = !loading && Boolean(activeCloudModel);
  useEffect(() => {
    if (!cloud) return;
    invoke<CloudProviderConfig[]>("get_cloud_providers")
      .then((list) => setProviderNames(Object.fromEntries(list.map((p) => [p.id, p.name]))))
      .catch(() => undefined);
  }, [cloud]);

  if (!loading && !loadedModelName && !activeCloudModel) return null;

  const localName = parseGgufMetadata(loading && modelLoadProgress ? modelLoadProgress.model_name : (loadedModelName ?? "")).baseName;
  // "provider/model": the model id may itself contain slashes.
  const cut = (activeCloudModel ?? "").indexOf("/");
  const cloudProvider = cut > 0 ? (activeCloudModel ?? "").slice(0, cut) : "";
  const cloudName = cut > 0 ? (activeCloudModel ?? "").slice(cut + 1) : (activeCloudModel ?? "");
  const providerName = providerNames[cloudProvider] ?? cloudProvider;
  const name = cloud ? cloudName : localName;
  const title = loading
    ? `${es ? "Cargando" : "Loading"} ${localName}${modelLoadProgress?.percent != null ? ` · ${modelLoadProgress.percent}%` : ""}`
    : cloud
      ? `${es ? "Modelo en la nube" : "Cloud model"}: ${cloudName}${providerName ? ` · ${providerName}` : ""}`
      : `${es ? "Modelo local en memoria" : "Local model in memory"}: ${localName}`;

  return (
    <div className="model-chip" ref={rootRef}>
      <button
        type="button"
        className={`app-rail-btn model-chip-btn${loading ? " is-loading" : ""}${cloud ? " is-cloud" : ""}`}
        aria-label={title}
        aria-expanded={open}
        title={title}
        onClick={() => setOpen((v) => !v)}
      >
        {cloud ? (
          <Cloud size={18} className="model-chip-cloud" aria-hidden="true" />
        ) : (
        /* A memory module that fills up while the model is copied into RAM/VRAM, and stays lit once loaded. */
        <span
          className={`model-chip-ram${loading ? " is-filling" : ""}${loading && modelLoadProgress?.percent != null ? " has-percent" : ""}`}
          style={loading && modelLoadProgress?.percent != null ? ({ "--fill": `${Math.min(100, Math.max(0, modelLoadProgress.percent))}%` } as React.CSSProperties) : undefined}
          aria-hidden="true"
        >
          <MemoryStick size={18} className="model-chip-ram-base" />
          <MemoryStick size={18} className="model-chip-ram-lit" />
        </span>
        )}
      </button>
      {open && (
        <div className="model-chip-pop" role="dialog" aria-label={cloud ? (es ? "Modelo en la nube" : "Cloud model") : es ? "Modelo local" : "Local model"}>
          <div className="model-chip-pop-label">{loading ? (es ? "Cargando" : "Loading") : cloud ? (es ? "En la nube" : "Cloud") : es ? "En memoria" : "In memory"}</div>
          <div className="model-chip-pop-name" title={name}>{name}</div>
          {cloud ? (
            <>
              <div className="model-chip-pop-meta">
                {providerName ? `${providerName} · ` : ""}
                {es ? "no ocupa memoria en este equipo" : "takes no memory on this computer"}
              </div>
              {loadedModelName && (
                <div className="model-chip-pop-meta model-chip-pop-local">
                  {es ? "En memoria: " : "In memory: "}
                  <strong title={loadedModelName}>{parseGgufMetadata(loadedModelName).baseName}</strong>
                </div>
              )}
            </>
          ) : loading ? (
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
                setSettingsTab(cloud ? "cloud" : "models");
                setSettingsOpen(true);
              }}
            >
              {cloud ? <Cloud size={13} /> : <Boxes size={13} />}
              <span>{cloud ? (es ? "APIs / Cloud" : "APIs / Cloud") : es ? "Gestionar modelos" : "Manage models"}</span>
            </button>
            {!loading && loadedModelName && (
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
                <span>{cloud ? (es ? "Descargar el local" : "Unload local") : es ? "Descargar" : "Unload"}</span>
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
