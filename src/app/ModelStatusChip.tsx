import { useEffect, useRef, useState, type ReactNode } from "react";
import { Boxes, Cloud, MemoryStick, X } from "lucide-react";
import { invoke, listen } from "../lib/bridge";
import { parseGgufMetadata, type CloudProviderConfig } from "../types/graph";
import type { StudioCtx } from "./useStudioState";

/** A model in use and who uses it (sent by the backend on loors://model-uses). */
export type ModelUse = {
  /** File name of a local model, "provider/model" for a cloud one. */
  model: string;
  cloud: boolean;
  /** "chat", "harness", "designer", or "" when unknown. */
  kind: string;
  name: string;
  /** Waiting for the local runtime: another model is loaded or being swapped. */
  waiting: boolean;
};

/** The models in use right now, kept up to date by the backend. */
export function useModelUses(): ModelUse[] {
  const [uses, setUses] = useState<ModelUse[]>([]);
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    invoke<ModelUse[]>("get_model_uses")
      .then((list) => {
        if (!cancelled) setUses(list);
      })
      .catch(() => undefined);
    listen<ModelUse[]>("loors://model-uses", (event) => setUses(event.payload))
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, []);
  return uses;
}

function ownerLabel(use: ModelUse, es: boolean): string {
  const kind =
    use.kind === "chat" ? (es ? "Chat" : "Chat")
    : use.kind === "harness" ? (es ? "Arnés" : "Harness")
    : use.kind === "designer" ? (es ? "Diseñador" : "Designer")
    : "";
  if (kind && use.name) return `${kind} · ${use.name}`;
  return kind || use.name || (es ? "En uso" : "In use");
}

/** Closes a popover on an outside click or Escape. */
function usePopover() {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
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
  return { open, setOpen, rootRef };
}

function UseList({ title, items }: { title: string; items: { key: string; main: ReactNode; sub: string }[] }) {
  if (items.length === 0) return null;
  return (
    <div className="model-chip-pop-section">
      <div className="model-chip-pop-label">{title}</div>
      <ul className="model-chip-uses">
        {items.map((item) => (
          <li key={item.key}>
            <span className="model-chip-use-main">{item.main}</span>
            <span className="model-chip-use-sub">{item.sub}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

/**
 * The local model: a memory module that fills while the model is copied into RAM/VRAM and stays
 * lit once loaded. Its popover says who uses it, who waits for the runtime (another local model),
 * and holds the destructive "unload", away from the top bar.
 */
export function ModelStatusChip({ ctx, uses }: { ctx: StudioCtx; uses: ModelUse[] }) {
  const { locale, loadedModelName, loadedContextSize, modelLoadProgress, activeRuntimeLabel, handleUnloadModel, setSettingsTab, setSettingsOpen } = ctx;
  const es = locale === "es";
  const { open, setOpen, rootRef } = usePopover();

  const loading = Boolean(
    modelLoadProgress &&
      (modelLoadProgress.stage === "unloading" || modelLoadProgress.stage === "starting" || modelLoadProgress.stage === "loading"),
  );
  const local = uses.filter((u) => !u.cloud);
  if (!loading && !loadedModelName && local.length === 0) return null;

  const loadedName = loadedModelName ? parseGgufMetadata(loadedModelName).baseName : "";
  const name = parseGgufMetadata(loading && modelLoadProgress ? modelLoadProgress.model_name : (loadedModelName ?? "")).baseName;
  const using = local.filter((u) => !u.waiting);
  const waiting = local.filter((u) => u.waiting);
  const title = loading
    ? `${es ? "Cargando" : "Loading"} ${name}${modelLoadProgress?.percent != null ? ` · ${modelLoadProgress.percent}%` : ""}`
    : loadedName
      ? `${es ? "Modelo local en memoria" : "Local model in memory"}: ${loadedName}${waiting.length ? ` · ${waiting.length} ${es ? "esperando" : "waiting"}` : ""}`
      : `${waiting.length} ${es ? "esperando al modelo local" : "waiting for the local model"}`;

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
          className={`model-chip-ram${loading ? " is-filling" : ""}${loading && modelLoadProgress?.percent != null ? " has-percent" : ""}${!loading && !loadedModelName ? " is-idle" : ""}`}
          style={loading && modelLoadProgress?.percent != null ? ({ "--fill": `${Math.min(100, Math.max(0, modelLoadProgress.percent))}%` } as React.CSSProperties) : undefined}
          aria-hidden="true"
        >
          <MemoryStick size={18} className="model-chip-ram-base" />
          <MemoryStick size={18} className="model-chip-ram-lit" />
        </span>
        {waiting.length > 0 && <span className="model-chip-count is-waiting">{waiting.length}</span>}
      </button>
      {open && (
        <div className="model-chip-pop" role="dialog" aria-label={es ? "Modelo local" : "Local model"}>
          <div className="model-chip-pop-label">{loading ? (es ? "Cargando" : "Loading") : es ? "En memoria" : "In memory"}</div>
          <div className="model-chip-pop-name" title={name}>{name || (es ? "Ninguno" : "None")}</div>
          {loading ? (
            <>
              <div className="topbar-load-track">
                <div className="topbar-load-fill" style={{ width: `${Math.max(4, modelLoadProgress?.percent ?? 10)}%` }} />
              </div>
              {modelLoadProgress?.message && <div className="model-chip-pop-meta">{modelLoadProgress.message}</div>}
            </>
          ) : loadedName ? (
            <div className="model-chip-pop-meta">
              {activeRuntimeLabel}
              {loadedContextSize ? ` · ${loadedContextSize} ctx` : ""}
            </div>
          ) : null}
          <UseList
            title={es ? "Lo usa" : "Used by"}
            items={using.map((u) => ({ key: `u-${u.model}-${u.kind}-${u.name}`, main: ownerLabel(u, es), sub: "" }))}
          />
          <UseList
            title={es ? "Esperando su turno" : "Waiting for its turn"}
            items={waiting.map((u) => ({
              key: `w-${u.model}-${u.kind}-${u.name}`,
              main: parseGgufMetadata(u.model).baseName,
              sub: ownerLabel(u, es),
            }))}
          />
          {waiting.length > 0 && (
            <div className="model-chip-pop-meta">
              {es
                ? "Solo cabe un modelo local a la vez: cambia cuando termine el paso en curso."
                : "One local model at a time: it switches when the current step ends."}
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
                <span>{es ? "Descargar" : "Unload"}</span>
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

/** The cloud/API models in use and who uses each one; they take no memory on this computer. */
export function CloudModelsChip({ ctx, uses }: { ctx: StudioCtx; uses: ModelUse[] }) {
  const { locale, setSettingsTab, setSettingsOpen } = ctx;
  const es = locale === "es";
  const { open, setOpen, rootRef } = usePopover();
  const [providerNames, setProviderNames] = useState<Record<string, string>>({});
  const cloud = uses.filter((u) => u.cloud);
  const active = cloud.length > 0;

  useEffect(() => {
    if (!active) return;
    invoke<CloudProviderConfig[]>("get_cloud_providers")
      .then((list) => setProviderNames(Object.fromEntries(list.map((p) => [p.id, p.name]))))
      .catch(() => undefined);
  }, [active]);

  if (!active) return null;

  // "provider/model": the model id may itself contain slashes.
  const split = (model: string) => {
    const cut = model.indexOf("/");
    return cut > 0 ? { provider: model.slice(0, cut), name: model.slice(cut + 1) } : { provider: "", name: model };
  };
  const models = [...new Set(cloud.map((u) => u.model))];
  const title = `${es ? "En la nube" : "Cloud"}: ${models.map((m) => split(m).name).join(", ")}`;

  return (
    <div className="model-chip" ref={rootRef}>
      <button
        type="button"
        className="app-rail-btn model-chip-btn is-cloud"
        aria-label={title}
        aria-expanded={open}
        title={title}
        onClick={() => setOpen((v) => !v)}
      >
        <Cloud size={18} className="model-chip-cloud" aria-hidden="true" />
        {models.length > 1 && <span className="model-chip-count">{models.length}</span>}
      </button>
      {open && (
        <div className="model-chip-pop" role="dialog" aria-label={es ? "Modelos en la nube" : "Cloud models"}>
          <div className="model-chip-pop-label">{es ? "En la nube" : "Cloud"}</div>
          <ul className="model-chip-uses">
            {models.map((model) => {
              const { provider, name } = split(model);
              const owners = cloud.filter((u) => u.model === model).map((u) => ownerLabel(u, es));
              return (
                <li key={model}>
                  <span className="model-chip-use-main" title={model}>
                    {name}
                    {provider && <span className="model-chip-use-provider"> · {providerNames[provider] ?? provider}</span>}
                  </span>
                  <span className="model-chip-use-sub">{owners.join(" · ")}</span>
                </li>
              );
            })}
          </ul>
          <div className="model-chip-pop-meta">{es ? "No ocupan memoria en este equipo." : "They take no memory on this computer."}</div>
          <div className="model-chip-pop-actions">
            <button
              type="button"
              className="btn-secondary"
              onClick={() => {
                setOpen(false);
                setSettingsTab("cloud");
                setSettingsOpen(true);
              }}
            >
              <Cloud size={13} />
              <span>{es ? "Proveedores" : "Providers"}</span>
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
