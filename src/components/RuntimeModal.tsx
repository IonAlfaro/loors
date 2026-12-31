/** Installing, updating and choosing the local `llama.cpp` runtime. */

import { ModalBackdrop } from "./ModalBackdrop";
import { Cpu, Download, Gauge, X } from "lucide-react";
import { useGraphStore } from "../store/useGraphStore";
import { useI18n } from "../i18n";
import type {
  RuntimeBackendKind,
} from "../types/graph";
import { Notice } from "./Notice";
import { translator, type Text } from "../translations/translate.ts";
import { useRuntimeManager } from "./runtime/useRuntimeManager";
import { EngineList } from "./runtime/EngineList";
import { CustomEngine } from "./runtime/CustomEngine";

interface RuntimeModalProps {
  open: boolean;
  embedded?: boolean;
  onClose: () => void;
}

const BACKENDS: Record<RuntimeBackendKind, { name: string; desc: Text }> = {
  auto: { name: "Automatic", desc: "Picks the best engine for this device" },
  cuda: { name: "NVIDIA CUDA", desc: "Fastest on NVIDIA graphics cards" },
  vulkan: { name: "Vulkan", desc: "Graphics card acceleration on AMD, Intel and NVIDIA" },
  rocm: { name: "AMD ROCm", desc: "AMD graphics cards on Linux; needs ROCm installed" },
  metal: { name: "Apple Metal", desc: "Macs with Apple silicon" },
  cpu: { name: "CPU only", desc: "Works on any computer, but it is the slowest" },
};

export function RuntimeModal({ open, embedded = false, onClose }: RuntimeModalProps) {
  const { locale, t } = useI18n();
  const selectedBackend = useGraphStore((s) => s.selectedBackend);
  const setSelectedBackend = useGraphStore((s) => s.setSelectedBackend);

  const runtime = useRuntimeManager({ open, locale });
  const {
    status,
    hardware,
    backends,
    updates,
    handleInstall,
    error,
    previewNote,
    downloading,
    switching,
  } = runtime;

  const L = translator(locale);
  const backendName = (backend: RuntimeBackendKind) => backend === "auto" ? L("Automatic")
    : backend === "cpu" ? L("CPU only") : BACKENDS[backend].name;
  const backendLabel = (backend: RuntimeBackendKind) => backend === "auto"
    ? status?.auto_backend
      ? `${L("Automatic")} · ${backendName(status.auto_backend)}`
      : L("Automatic")
    : backendName(backend);
  const backendDesc = (backend: RuntimeBackendKind) => L(BACKENDS[backend].desc);
  const deviceLine = hardware
    ? [
        hardware.gpus.length
          ? hardware.gpus.map((gpu) => `${gpu.name}${hardware.shared_memory_likely
            ? ` (${L("shared memory")})`
            : gpu.vram_mb ? ` (${(gpu.vram_mb / 1024).toFixed(1)} GB VRAM)` : ""}`).join(", ")
          : L("No graphics card detected"),
        `${hardware.cpu_brand} · ${hardware.cpu_cores} ${L("threads")}`,
        `${(hardware.total_ram_mb / 1024).toFixed(1)} GB RAM`,
      ].join(" · ")
    : null;
  const installed = status?.installed ?? [];
  const installable = backends.filter((b) => b !== "auto" && !installed.some((r) => r.backend === b));
  const shortBackend = (backend: RuntimeBackendKind) => backendName(backend);
  // Updates every runtime that has one; the loaded model is reloaded by the backend after each.
  const handleUpdateAll = async () => {
    for (const runtime of installed) {
      // Stops at the first failure: the next one would take its message off the screen.
      if (updates[runtime.backend] && !(await handleInstall(runtime.backend))) return;
    }
  };
  if (!open) return null;

  const innerBody = (
    <div className={`modal-body runtime-settings ${embedded ? "is-embedded" : ""}`}>
      <section className="runtime-preference">
        <div className="runtime-preference-title">
          <span className="runtime-section-icon"><Gauge size={16} /></span>
          <div>
            <label className="runtime-section-title" htmlFor="runtime-backend">
              {L("Engine to use")}
            </label>
            {hardware ? (
              <p>
                {L("Recommended here")}: <strong>{backendLabel(hardware.recommended_backend)}</strong>
                <span className="runtime-device-line">{deviceLine}</span>
              </p>
            ) : !error && !previewNote && <p>{L("Detecting this device…")}</p>}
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
            <strong>{L("A newer llama.cpp runtime is available")}</strong>
            <p>
              {installed.filter((r) => updates[r.backend]).map((r) => `${shortBackend(r.backend)} ${r.version} → ${updates[r.backend]}`).join(" · ")}
              {" · "}{L("A loaded model is stopped and loaded again automatically.")}
            </p>
          </div>
          <button type="button" className="btn-primary" disabled={downloading || switching}
            onClick={() => void handleUpdateAll()}>
            <Download size={14} /> {downloading ? L("Updating…") : L("Update and reload")}
          </button>
        </section>
      )}

      <EngineList
        runtime={runtime}
        locale={locale}
        selectedBackend={selectedBackend}
        setSelectedBackend={setSelectedBackend}
        L={L}
        backendName={backendName}
        backendDesc={backendDesc}
        installed={installed}
        installable={installable}
      />

      <CustomEngine runtime={runtime} L={L} />

      {previewNote && !error && (
        <Notice level="info">
          {L("Browser preview mode: run the Loors desktop app (Tauri) to detect hardware and download llama.cpp.")}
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
