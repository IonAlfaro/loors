/** The engines: those installed, with their versions, and those that can be. */

import { CheckCircle2, Download, RefreshCw, Trash2, X } from "lucide-react";
import { runtimeProgressText } from "../../lib/runtimeProgress";
import type { Locale } from "../../translations/translate";
import type { Translate } from "../../translations/translate.ts";
import type { RuntimeBackendKind, RuntimeInstallInfo } from "../../types/graph";
import type { RuntimeManager } from "./useRuntimeManager";

/** Trash icon that asks for a second click before deleting anything. */
function TrashButton({ id, confirming, setConfirming, onConfirm, disabled, title, label, confirmLabel, cancelLabel }: {
  id: string; confirming: string | null; setConfirming: (id: string | null) => void; onConfirm: () => void;
  disabled?: boolean; title: string; label: string; confirmLabel: string; cancelLabel: string;
}) {
  if (confirming === id) {
    return (
      <span className="rt-confirm" role="group" aria-label={label}>
        <button type="button" className="btn-danger rt-confirm-yes" disabled={disabled} onClick={() => { setConfirming(null); onConfirm(); }}>
          <Trash2 size={13} /> {confirmLabel}
        </button>
        <button type="button" className="icon-btn" aria-label={cancelLabel} onClick={() => setConfirming(null)}><X size={13} /></button>
      </span>
    );
  }
  return (
    <button type="button" className="icon-btn danger" disabled={disabled} title={title} aria-label={label} onClick={() => setConfirming(id)}>
      <Trash2 size={14} />
    </button>
  );
}

export function EngineList({
  runtime,
  locale,
  selectedBackend,
  setSelectedBackend,
  L,
  backendName,
  backendDesc,
  installed,
  installable,
}: {
  runtime: RuntimeManager;
  locale: Locale;
  selectedBackend: RuntimeBackendKind;
  setSelectedBackend: (backend: RuntimeBackendKind) => void;
  L: Translate;
  backendName: (backend: RuntimeBackendKind) => string;
  backendDesc: (backend: RuntimeBackendKind) => string;
  installed: RuntimeInstallInfo[];
  installable: RuntimeBackendKind[];
}) {
  const {
    updateCheck,
    updates,
    downloading,
    setCheckNonce,
    reloadNote,
    status,
    versions,
    handleInstall,
    confirming,
    setConfirming,
    handleUninstall,
    switching,
    handleUseVersion,
    handleDeleteVersion,
    hardware,
    installing,
    progress,
  } = runtime;
  return (
    <section className="runtime-installed">
      <div className="runtime-section-head">
        <h3 className="runtime-section-title">{L("Engines")}</h3>
        {installed.length > 0 && updateCheck !== "idle" && (
          <span className="runtime-head-status" role="status">
            {updateCheck === "checking" && L("Checking for updates…")}
            {updateCheck === "error" && L("Could not check for updates")}
            {updateCheck === "done" && !Object.keys(updates).length && L("Up to date")}
          </span>
        )}
        <button type="button" className="btn-secondary" disabled={updateCheck === "checking" || downloading || installed.length === 0}
          onClick={() => setCheckNonce((n) => n + 1)}>
          <RefreshCw size={14} className={updateCheck === "checking" ? "spin" : undefined} />
          {L("Check for updates")}
        </button>
      </div>
      {reloadNote && (
        <p className={`runtime-reload-note is-${reloadNote.status}`} role="status">
          {reloadNote.status === "reloading" && `${L("Loading")} ${reloadNote.model} ${L("with the new runtime…")}`}
          {reloadNote.status === "loaded" && `${reloadNote.model} ${L("is loaded again with the new runtime.")}`}
          {reloadNote.status === "failed" && `${L("Could not load")} ${reloadNote.model}: ${reloadNote.message ?? ""}`}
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
                      {backendName(runtime.backend)}
                      {selected && <span className="runtime-badge">{L("In use")}</span>}
                      {updates[runtime.backend] && <span className="runtime-badge is-update">{L("Update available")}</span>}
                    </strong>
                    <span className="runtime-installed-path" title={runtime.binary_path}>
                      {backendDesc(runtime.backend)}
                    </span>
                  </div>
                  <span className="runtime-version" title={runtime.binary_path}>llama.cpp {runtime.version}</span>
                  <div className="rt-actions">
                    {updates[runtime.backend] && (
                      <button type="button" className="btn-primary" disabled={downloading}
                        onClick={() => void handleInstall(runtime.backend)}>
                        <Download size={13} /> {L("Update to")} {updates[runtime.backend]}
                      </button>
                    )}
                    {!selected && (
                      <button type="button" className="btn-secondary" disabled={downloading}
                        onClick={() => setSelectedBackend(runtime.backend)}>
                        {L("Use this engine")}
                      </button>
                    )}
                    <TrashButton id={`rt:${runtime.backend}`} confirming={confirming} setConfirming={setConfirming}
                      disabled={downloading} title={L("Uninstall runtime")}
                      label={`${L("Uninstall")} ${backendName(runtime.backend)}`}
                      confirmLabel={L("Uninstall")} cancelLabel={L("Cancel")}
                      onConfirm={() => void handleUninstall(runtime.backend)} />
                  </div>
                </div>
                {previous.length > 0 && (
                  <details className="rt-prev">
                    <summary>
                      {L("Previous versions")} <span className="rt-count">{previous.length}</span>
                    </summary>
                    {previous.map((old) => (
                      <div key={old.version} className="rt-prev-row">
                        <span className="runtime-version">{old.version}</span>
                        <span className="rt-prev-note">{L("Installed, not in use")}</span>
                        <div className="rt-actions">
                          <button type="button" className="btn-secondary" disabled={downloading || switching}
                            title={L("A loaded model is stopped and loaded again with this version.")}
                            onClick={() => void handleUseVersion(old.backend, old.version)}>
                            {L("Use this version")}
                          </button>
                          <TrashButton id={`rtv:${old.backend}:${old.version}`} confirming={confirming} setConfirming={setConfirming}
                            disabled={downloading || switching} title={L("Delete this version")}
                            label={`${L("Delete version")} ${old.version}`}
                            confirmLabel={L("Delete")} cancelLabel={L("Cancel")}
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
        <p className="runtime-empty">{L("No engine installed yet. Install the recommended one to run local models.")}</p>
      )}
      {installable.length > 0 && (
        <div className="rt-list" role="group" aria-label={L("Engines you can install")}>
          {installable.map((backend) => {
            const recommended = hardware?.recommended_backend === backend;
            return (
              <div key={backend} className="rt-card is-available">
                <div className="rt-main">
                  <Download size={16} className="rt-avail-icon" aria-hidden="true" />
                  <div className="rt-meta">
                    <strong>
                      {backendName(backend)}
                      {recommended && <span className="runtime-badge">{L("Recommended")}</span>}
                    </strong>
                    <span className="runtime-installed-path">{backendDesc(backend)}</span>
                  </div>
                  <div className="rt-actions">
                    <button type="button" className={recommended ? "btn-primary" : "btn-secondary"}
                      disabled={downloading || !hardware} onClick={() => void handleInstall(backend)}>
                      {installing === backend ? L("Downloading…") : L("Install")}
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
          <div className="download-msg">{runtimeProgressText(locale, progress)}</div>
          {progress.percent !== null && (
            <div className="progress-track">
              <div className="progress-fill" style={{ width: `${Math.min(100, Math.max(0, progress.percent))}%` }} />
            </div>
          )}
        </div>
      )}
    </section>
  );
}
