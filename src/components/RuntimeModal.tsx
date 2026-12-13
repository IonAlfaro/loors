import { ModalBackdrop } from "./ModalBackdrop";
import { useEffect, useState } from "react";
import { CheckCircle2, Cpu, Download, FolderOpen, Gauge, RefreshCw, Trash2, X } from "lucide-react";
import { invoke, isTauriDesktop } from "../lib/bridge";
import { listen } from "../lib/bridge";
import { useGraphStore } from "../store/useGraphStore";
import { useI18n } from "../i18n";
import type {
  HardwareProfile,
  RuntimeBackendKind,
  RuntimeDownloadEvent,
  RuntimeStatusSnapshot,
} from "../types/graph";
import { Notice } from "./Notice";

interface RuntimeModalProps {
  open: boolean;
  embedded?: boolean;
  onClose: () => void;
}

const BACKENDS: Record<RuntimeBackendKind, { name: string; en: string; es: string }> = {
  auto: { name: "Automatic", en: "Picks the best engine for this device", es: "Elige el mejor motor para este equipo" },
  cuda: { name: "NVIDIA CUDA", en: "Fastest on NVIDIA graphics cards", es: "El más rápido en tarjetas gráficas NVIDIA" },
  vulkan: { name: "Vulkan", en: "Graphics card acceleration on AMD, Intel and NVIDIA", es: "Aceleración con la gráfica en AMD, Intel y NVIDIA" },
  rocm: { name: "AMD ROCm", en: "AMD graphics cards on Linux; needs ROCm installed", es: "Gráficas AMD en Linux; necesita ROCm instalado" },
  metal: { name: "Apple Metal", en: "Macs with Apple silicon", es: "Macs con chip de Apple" },
  cpu: { name: "CPU only", en: "Works on any computer, but it is the slowest", es: "Funciona en cualquier equipo, pero es el más lento" },
};

/** Trash icon that asks for a second click before deleting anything. */
function TrashButton({ id, confirming, setConfirming, onConfirm, disabled, title, label, confirmLabel }: {
  id: string; confirming: string | null; setConfirming: (id: string | null) => void; onConfirm: () => void;
  disabled?: boolean; title: string; label: string; confirmLabel: string;
}) {
  if (confirming === id) {
    return (
      <span className="rt-confirm" role="group" aria-label={label}>
        <button type="button" className="btn-danger rt-confirm-yes" disabled={disabled} onClick={() => { setConfirming(null); onConfirm(); }}>
          <Trash2 size={13} /> {confirmLabel}
        </button>
        <button type="button" className="icon-btn" aria-label="Cancel" onClick={() => setConfirming(null)}><X size={13} /></button>
      </span>
    );
  }
  return (
    <button type="button" className="icon-btn danger" disabled={disabled} title={title} aria-label={label} onClick={() => setConfirming(id)}>
      <Trash2 size={14} />
    </button>
  );
}

export function RuntimeModal({ open, embedded = false, onClose }: RuntimeModalProps) {
  const { locale, t } = useI18n();
  const selectedBackend = useGraphStore((s) => s.selectedBackend);
  const setSelectedBackend = useGraphStore((s) => s.setSelectedBackend);

  const [hardware, setHardware] = useState<HardwareProfile | null>(null);
  const [status, setStatus] = useState<RuntimeStatusSnapshot | null>(null);
  const [updates, setUpdates] = useState<Partial<Record<RuntimeBackendKind, string>>>({});
  const [updateCheck, setUpdateCheck] = useState<"idle" | "checking" | "done" | "error">("idle");
  const [customPath, setCustomPath] = useState("");
  const [savingCustom, setSavingCustom] = useState(false);
  const [customNotice, setCustomNotice] = useState<string | null>(null);
  // The backend being installed, so only its button says it is downloading.
  const [installing, setInstalling] = useState<RuntimeBackendKind | null>(null);
  const downloading = installing !== null;
  const [progress, setProgress] = useState<RuntimeDownloadEvent | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [previewNote, setPreviewNote] = useState(false);
  const [versions, setVersions] = useState<{ backend: RuntimeBackendKind; version: string; binary_path: string; active: boolean }[]>([]);
  const [switching, setSwitching] = useState(false);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [checkNonce, setCheckNonce] = useState(0);
  const [reloadNote, setReloadNote] = useState<{ status: "reloading" | "loaded" | "failed"; model: string; message?: string | null } | null>(null);

  const refreshStatus = () => {
    invoke<typeof versions>("list_runtime_versions").then(setVersions).catch(() => {});
    invoke<RuntimeStatusSnapshot>("get_runtime_status")
      .then((snap) => {
        setStatus(snap);
        setCustomPath(snap.custom_binary_path ?? "");
      })
      .catch(() => {});
  };

  const handleSaveCustomRuntime = async (pathOverride?: string) => {
    const nextPath = (pathOverride ?? customPath).trim();
    setSavingCustom(true);
    setError(null);
    setCustomNotice(null);
    try {
      await invoke("set_custom_runtime_binary", { path: nextPath, locale });
      setCustomPath(nextPath);
      refreshStatus();
      setCustomNotice(
        nextPath
          ? locale === "es"
            ? "Runtime personalizado guardado"
            : "Custom runtime saved"
          : locale === "es"
            ? "Restaurado al runtime gestionado por Loors"
            : "Reset to Loors-managed runtime"
      );
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    } finally {
      setSavingCustom(false);
    }
  };

  const handleBrowseCustomRuntime = async () => {
    try {
      const files = await invoke<string[]>("pick_files", { initialDir: null });
      if (files && files[0]) {
        setCustomPath(files[0]);
        await handleSaveCustomRuntime(files[0]);
      }
    } catch {
      // ignore
    }
  };

  useEffect(() => {
    if (!open) {
      setStatus(null);
      return;
    }
    let cancelled = false;
    setError(null);

    invoke<HardwareProfile>("detect_hardware")
      .then((profile) => {
        if (!cancelled) setHardware(profile);
      })
      .catch(() => {
        if (cancelled) return;
        // In a plain browser there is no engine to ask: that is a note, not a failure.
        if (!isTauriDesktop()) setPreviewNote(true);
        else setError(locale === "es" ? "No se pudo detectar el hardware." : "Could not detect the hardware.");
      });

    refreshStatus();

    let unlisten: (() => void) | undefined;
    let unlistenReload: (() => void) | undefined;
    listen<RuntimeDownloadEvent>("loors://runtime-download", (ev) => {
      if (!cancelled) setProgress(ev.payload);
    })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {});
    listen<{ status: "reloading" | "loaded" | "failed"; model: string; message?: string | null }>("loors://runtime-reload", (ev) => {
      if (!cancelled) setReloadNote(ev.payload);
    })
      .then((fn) => {
        unlistenReload = fn;
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
      if (unlistenReload) unlistenReload();
    };
  // eslint-disable-next-line react-hooks/exhaustive-deps -- runs when the dialog opens; the status refresh and locale are read at that moment
  }, [open]);

  useEffect(() => {
    if (!open || !status?.installed.length) return;
    let cancelled = false;
    setUpdates({});
    setUpdateCheck("checking");
    invoke<Partial<Record<RuntimeBackendKind, string>>>("check_runtime_updates", { locale })
      .then((available) => {
        if (cancelled) return;
        setUpdates(available);
        setUpdateCheck("done");
      })
      .catch(() => {
        if (!cancelled) setUpdateCheck("error");
      });
    return () => { cancelled = true; };
  }, [open, status, locale, checkNonce]);

  if (!open) return null;

  const backends: RuntimeBackendKind[] = hardware?.available_backends ?? [
    "auto",
    "cuda",
    "vulkan",
    "cpu",
  ];

  const handleInstall = async (backend: RuntimeBackendKind) => {
    setInstalling(backend);
    setError(null);
    setProgress(null);
    setReloadNote(null);
    try {
      await invoke("install_runtime", { backend, locale });
      refreshStatus();
    } catch (err) {
      setError(typeof err === "string" ? err : (locale === "es" ? "Error instalando llama.cpp" : "Error installing llama.cpp"));
    } finally {
      setInstalling(null);
    }
  };

  const handleUseVersion = async (backend: RuntimeBackendKind, version: string) => {
    setSwitching(true);
    setError(null);
    setReloadNote(null);
    try {
      await invoke("activate_runtime_version", { backend, version, locale });
      refreshStatus();
    } catch (err) {
      setError(typeof err === "string" ? err : (locale === "es" ? "Error cambiando de versión" : "Error switching version"));
    } finally {
      setSwitching(false);
    }
  };

  const handleDeleteVersion = async (backend: RuntimeBackendKind, version: string) => {
    try {
      await invoke("delete_runtime_version", { backend, version, locale });
      refreshStatus();
    } catch (err) {
      setError(typeof err === "string" ? err : (locale === "es" ? "Error eliminando la versión" : "Error removing the version"));
    }
  };

  const handleUninstall = async (backend: RuntimeBackendKind) => {
    try {
      await invoke("uninstall_runtime", { backend, locale });
      refreshStatus();
    } catch (err) {
      setError(typeof err === "string" ? err : (locale === "es" ? "Error eliminando runtime" : "Error removing runtime"));
    }
  };

  const L = (en: string, es: string) => locale === "es" ? es : en;
  const backendLabel = (backend: RuntimeBackendKind) => backend === "auto"
    ? status?.auto_backend
      ? `${L("Automatic", "Automático")} · ${BACKENDS[status.auto_backend].name}`
      : L("Automatic", "Automático")
    : BACKENDS[backend].name;
  const backendDesc = (backend: RuntimeBackendKind) => L(BACKENDS[backend].en, BACKENDS[backend].es);
  const deviceLine = hardware
    ? [
        hardware.gpus.length
          ? hardware.gpus.map((gpu) => `${gpu.name}${hardware.shared_memory_likely
            ? ` (${L("shared memory", "memoria compartida")})`
            : gpu.vram_mb ? ` (${(gpu.vram_mb / 1024).toFixed(1)} GB VRAM)` : ""}`).join(", ")
          : L("No graphics card detected", "Sin tarjeta gráfica detectada"),
        `${hardware.cpu_brand} · ${hardware.cpu_cores} ${L("threads", "hilos")}`,
        `${(hardware.total_ram_mb / 1024).toFixed(1)} GB RAM`,
      ].join(" · ")
    : null;
  const installed = status?.installed ?? [];
  const installable = backends.filter((b) => b !== "auto" && !installed.some((r) => r.backend === b));
  const shortBackend = (backend: RuntimeBackendKind) => BACKENDS[backend].name;
  // Updates every runtime that has one; the loaded model is reloaded by the backend after each.
  const handleUpdateAll = async () => {
    for (const runtime of installed) {
      if (updates[runtime.backend]) await handleInstall(runtime.backend);
    }
  };
  const innerBody = (
    <div className={`modal-body runtime-settings ${embedded ? "is-embedded" : ""}`}>
      <section className="runtime-preference">
        <div className="runtime-preference-title">
          <span className="runtime-section-icon"><Gauge size={16} /></span>
          <div>
            <label className="runtime-section-title" htmlFor="runtime-backend">
              {L("Engine to use", "Motor que se usa")}
            </label>
            {hardware ? (
              <p>
                {L("Recommended here", "Recomendado aquí")}: <strong>{backendLabel(hardware.recommended_backend)}</strong>
                <span className="runtime-device-line">{deviceLine}</span>
              </p>
            ) : !error && !previewNote && <p>{L("Detecting this device…", "Detectando este equipo…")}</p>}
          </div>
        </div>
        <select id="runtime-backend" className="cloud-field-input" value={selectedBackend} disabled={downloading}
          onChange={(event) => setSelectedBackend(event.target.value as RuntimeBackendKind)}>
          {backends.map((backend) => (
            <option key={backend} value={backend}>{backendLabel(backend)}</option>
          ))}
        </select>
      </section>

      {Object.keys(updates).length > 0 && (
        <section className="runtime-update-banner" role="status">
          <div>
            <strong>{L("A newer llama.cpp runtime is available", "Hay un runtime llama.cpp más reciente")}</strong>
            <p>
              {installed.filter((r) => updates[r.backend]).map((r) => `${shortBackend(r.backend)} ${r.version} → ${updates[r.backend]}`).join(" · ")}
              {" · "}{L("A loaded model is stopped and loaded again automatically.", "Si hay un modelo cargado, se detiene y se vuelve a cargar automáticamente.")}
            </p>
          </div>
          <button type="button" className="btn-primary" disabled={downloading || switching}
            onClick={() => void handleUpdateAll()}>
            <Download size={14} /> {downloading ? L("Updating…", "Actualizando…") : L("Update and reload", "Actualizar y recargar")}
          </button>
        </section>
      )}

      <section className="runtime-installed">
        <div className="runtime-section-head">
          <h3 className="runtime-section-title">{L("Engines", "Motores")}</h3>
          {installed.length > 0 && updateCheck !== "idle" && (
            <span className="runtime-head-status" role="status">
              {updateCheck === "checking" && L("Checking for updates…", "Buscando actualizaciones…")}
              {updateCheck === "error" && L("Could not check for updates", "No se pudo buscar actualizaciones")}
              {updateCheck === "done" && !Object.keys(updates).length && L("Up to date", "Al día")}
            </span>
          )}
          <button type="button" className="btn-secondary" disabled={updateCheck === "checking" || downloading || installed.length === 0}
            onClick={() => setCheckNonce((n) => n + 1)}>
            <RefreshCw size={14} className={updateCheck === "checking" ? "spin" : undefined} />
            {L("Check for updates", "Buscar actualizaciones")}
          </button>
        </div>
        {reloadNote && (
          <p className={`runtime-reload-note is-${reloadNote.status}`} role="status">
            {reloadNote.status === "reloading" && `${L("Loading", "Cargando")} ${reloadNote.model} ${L("with the new runtime…", "con el nuevo runtime…")}`}
            {reloadNote.status === "loaded" && `${reloadNote.model} ${L("is loaded again with the new runtime.", "se ha vuelto a cargar con el nuevo runtime.")}`}
            {reloadNote.status === "failed" && `${L("Could not load", "No se pudo cargar")} ${reloadNote.model}: ${reloadNote.message ?? ""}`}
          </p>
        )}
        {installed.length > 0 ? (
          <div className="rt-list">
            {installed.map((runtime) => {
              // With "Automatic", the engine the automatic choice resolves to is the one in use.
              const selected = selectedBackend === runtime.backend
                || (selectedBackend === "auto" && status?.auto_backend === runtime.backend);
              const previous = versions.filter((v) => v.backend === runtime.backend && !v.active);
              return (
                <div key={runtime.backend} className={`rt-card ${selected ? "is-selected" : ""}`}>
                  <div className="rt-main">
                    <CheckCircle2 size={16} className="installed-ok" aria-hidden="true" />
                    <div className="rt-meta">
                      <strong>
                        {BACKENDS[runtime.backend].name}
                        {selected && <span className="runtime-badge">{L("In use", "En uso")}</span>}
                        {updates[runtime.backend] && <span className="runtime-badge is-update">{L("Update available", "Actualización disponible")}</span>}
                      </strong>
                      <span className="runtime-installed-path truncate-text" title={runtime.binary_path}>
                        {backendDesc(runtime.backend)}
                      </span>
                    </div>
                    <span className="runtime-version" title={runtime.binary_path}>llama.cpp {runtime.version}</span>
                    <div className="rt-actions">
                      {updates[runtime.backend] && (
                        <button type="button" className="btn-primary" disabled={downloading}
                          onClick={() => void handleInstall(runtime.backend)}>
                          <Download size={13} /> {L("Update to", "Actualizar a")} {updates[runtime.backend]}
                        </button>
                      )}
                      {!selected && (
                        <button type="button" className="btn-secondary" disabled={downloading}
                          onClick={() => setSelectedBackend(runtime.backend)}>
                          {L("Use this engine", "Usar este motor")}
                        </button>
                      )}
                      <TrashButton id={`rt:${runtime.backend}`} confirming={confirming} setConfirming={setConfirming}
                        disabled={downloading} title={L("Uninstall runtime", "Desinstalar runtime")}
                        label={`${L("Uninstall", "Desinstalar")} ${BACKENDS[runtime.backend].name}`}
                        confirmLabel={L("Uninstall", "Desinstalar")}
                        onConfirm={() => void handleUninstall(runtime.backend)} />
                    </div>
                  </div>
                  {previous.length > 0 && (
                    <details className="rt-prev">
                      <summary>
                        {L("Previous versions", "Versiones anteriores")} <span className="rt-count">{previous.length}</span>
                      </summary>
                      {previous.map((old) => (
                        <div key={old.version} className="rt-prev-row">
                          <span className="runtime-version">{old.version}</span>
                          <span className="rt-prev-note">{L("Installed, not in use", "Instalada, sin usar")}</span>
                          <div className="rt-actions">
                            <button type="button" className="btn-secondary" disabled={downloading || switching}
                              title={L("A loaded model is stopped and loaded again with this version.", "Si hay un modelo cargado, se detiene y se vuelve a cargar con esta versión.")}
                              onClick={() => void handleUseVersion(old.backend, old.version)}>
                              {L("Use this version", "Usar esta versión")}
                            </button>
                            <TrashButton id={`rtv:${old.backend}:${old.version}`} confirming={confirming} setConfirming={setConfirming}
                              disabled={downloading || switching} title={L("Delete this version", "Eliminar esta versión")}
                              label={`${L("Delete version", "Eliminar versión")} ${old.version}`}
                              confirmLabel={L("Delete", "Eliminar")}
                              onConfirm={() => void handleDeleteVersion(old.backend, old.version)} />
                          </div>
                        </div>
                      ))}
                    </details>
                  )}
                </div>
              );
            })}
          </div>
        ) : status && (
          <p className="runtime-empty">{L("No engine installed yet. Install the recommended one to run local models.", "Aún no hay ningún motor instalado. Instala el recomendado para usar modelos locales.")}</p>
        )}
        {installable.length > 0 && (
          <div className="rt-list" role="group" aria-label={L("Engines you can install", "Motores que puedes instalar")}>
            {installable.map((backend) => {
              const recommended = hardware?.recommended_backend === backend;
              return (
                <div key={backend} className="rt-card is-available">
                  <div className="rt-main">
                    <Download size={16} className="rt-avail-icon" aria-hidden="true" />
                    <div className="rt-meta">
                      <strong>
                        {BACKENDS[backend].name}
                        {recommended && <span className="runtime-badge">{L("Recommended", "Recomendado")}</span>}
                      </strong>
                      <span className="runtime-installed-path">{backendDesc(backend)}</span>
                    </div>
                    <div className="rt-actions">
                      <button type="button" className={recommended ? "btn-primary" : "btn-secondary"}
                        disabled={downloading || !hardware} onClick={() => void handleInstall(backend)}>
                        {installing === backend ? L("Downloading…", "Descargando…") : L("Install", "Instalar")}
                      </button>
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        )}
        {progress && (
          <div className="download-box" role="status">
            <div className="download-msg">{progress.message}</div>
            {progress.percent !== null && (
              <div className="progress-track">
                <div className="progress-fill" style={{ width: `${Math.min(100, Math.max(0, progress.percent))}%` }} />
              </div>
            )}
          </div>
        )}
      </section>

      <details className="runtime-advanced">
        <summary>
          <span>{L("Use my own llama-server", "Usar mi propio llama-server")}</span>
          {status?.custom_binary_path && <span className="runtime-version">{L("In use", "En uso")}</span>}
        </summary>
        <div className="runtime-custom-body">
          <p>{L("Use a compatible llama-server binary instead of the Loors-managed runtime.", "Usa un binario llama-server compatible en lugar del runtime gestionado por Loors.")}</p>
          <label className="cloud-field-label">
            <span>{L("Binary path", "Ruta del binario")}</span>
            <input type="text" className="cloud-field-input" value={customPath}
              onChange={(event) => setCustomPath(event.target.value)}
              placeholder={L("/path/to/llama-server", "Ruta a llama-server")} />
          </label>
          <div className="runtime-custom-actions">
            <button type="button" className="btn-secondary" disabled={savingCustom} onClick={() => void handleBrowseCustomRuntime()}>
              <FolderOpen size={14} /> {L("Browse…", "Examinar…")}
            </button>
            <button type="button" className="btn-primary" disabled={savingCustom} onClick={() => void handleSaveCustomRuntime()}>
              {L("Apply", "Aplicar")}
            </button>
            {status?.custom_binary_path && (
              <button type="button" className="btn-secondary" disabled={savingCustom} onClick={() => void handleSaveCustomRuntime("")}>
                {L("Use Loors runtime", "Usar runtime de Loors")}
              </button>
            )}
          </div>
          {customNotice && <p role="status">{customNotice}</p>}
        </div>
      </details>

      {previewNote && !error && (
        <Notice level="info">
          {L(
            "Browser preview mode: run the Loors desktop app (Tauri) to detect hardware and download llama.cpp.",
            "Modo navegador: ejecuta Loors con Tauri para detectar hardware real y descargar llama.cpp.",
          )}
        </Notice>
      )}
      {error && <Notice>{error}</Notice>}
      {!embedded && (
        <div className="modal-footer">
          <button type="button" className="btn-secondary" onClick={onClose}>{t("runtime.done")}</button>
        </div>
      )}
    </div>
  );

  if (embedded) return innerBody;

  return (
    <ModalBackdrop label={t("runtime.title")} onClose={onClose}>
      <div className="modal-card" onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <div className="modal-title">
            <Cpu size={18} />
            <span>{t("runtime.title")}</span>
          </div>
          <button type="button" className="icon-btn" aria-label={t("models.close")} onClick={onClose}>
            <X size={16} />
          </button>
        </div>
        {innerBody}
      </div>
    </ModalBackdrop>
  );
}
