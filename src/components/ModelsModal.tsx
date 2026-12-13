import { ModalBackdrop } from "./ModalBackdrop";
import { Boxes, Cloud, Cpu, Globe, HardDrive, X } from "lucide-react";
import { useModelsModalState } from "./models/useModelsModalState";
import { CloudTab } from "./models/CloudTab";
import { LocalTab } from "./models/LocalTab";
import { DiscoverTab } from "./models/DiscoverTab";
import type { ModelsModalProps } from "./models/modelsHelpers";
import { Notice } from "./Notice";
import { parseGgufMetadata } from "../types/graph";

export function ModelsModal({
  open,
  embedded = false,
  initialTab,
  onClose,
  onNotice,
}: ModelsModalProps) {
  const state = useModelsModalState({ open, embedded, initialTab, onClose, onNotice });
  if (!open) return null;
  const {
    locale,
    t,
    hubTab,
    setHubTab,
    localModels,
    hasScannedLocal,
    error,
    enabledCloudCount,
    ramLabel,
    gpuLabel,
    gttLabel,
    metalLabel,
    dxgi,
    fmtBudget,
    dxgiDetails,
  } = state;
  // Vision projectors are add-ons of a model, not models: they do not count.
  const modelCount = localModels.filter((m) => !parseGgufMetadata(m.path, undefined, m.architecture, m.is_projector).isMmproj).length;

  const content = (
    <>
      {!embedded ? (
        <div className="modal-header hub-header">
          <div className="hub-title-wrap">
            <div className="modal-title">
              <Boxes size={18} className="u-accent-fg" />
              <span>{t("models.title")}</span>
            </div>
            {(gpuLabel || ramLabel) && (
              <div className="hub-hw-pill" title={locale === "es" ? "GTT y el umbral recomendado por Metal no se suman a RAM o VRAM ni garantizan asignación." : "GTT and Metal's recommended working set are not additive with RAM or VRAM and do not guarantee allocation."}>
                <Cpu size={12} />
                <span>{[gpuLabel, ramLabel, gttLabel, metalLabel].filter(Boolean).join(" · ")}</span>
              </div>
            )}
            {dxgi.length > 0 && (
              <div className="hub-hw-pill" title={dxgiDetails + "\n" + (locale === "es" ? "Presupuesto del proceso Loors; no es VRAM libre global ni un límite del runtime." : "Loors process budget; not global free VRAM or the runtime's allocation limit.")}>
                <Cpu size={12} />
                <span>{locale === "es" ? "Presupuestos DXGI" : "DXGI budgets"}: {dxgi.map((adapter) => `${adapter.name} ${fmtBudget(adapter.local_budget_mb)}`).join(" · ")}</span>
              </div>
            )}
          </div>

          <div className="hub-tabs" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={hubTab === "local"}
              className={`hub-tab-btn ${hubTab === "local" ? "active" : ""}`}
              onClick={() => setHubTab("local")}
            >
              <HardDrive size={14} />
              <span>{t("models.tabLocal")}</span>
              <span className="hub-tab-count">{hasScannedLocal ? modelCount : "…"}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={hubTab === "discover"}
              className={`hub-tab-btn ${hubTab === "discover" ? "active" : ""}`}
              onClick={() => setHubTab("discover")}
            >
              <Globe size={14} />
              <span>{t("models.tabDiscover")}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={hubTab === "cloud"}
              className={`hub-tab-btn ${hubTab === "cloud" ? "active" : ""}`}
              onClick={() => setHubTab("cloud")}
            >
              <Cloud size={14} />
              <span>{t("models.tabCloud")}</span>
              {enabledCloudCount > 0 && (
                <span className="hub-tab-count">{enabledCloudCount}</span>
              )}
            </button>
          </div>

          <button type="button" className="icon-btn" aria-label={t("models.close")} onClick={onClose}>
            <X size={16} />
          </button>
        </div>
      ) : initialTab !== "cloud" ? (
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, marginBottom: 12, flexWrap: "wrap" }}>
          <div className="hub-tabs" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={hubTab === "local"}
              className={`hub-tab-btn ${hubTab === "local" ? "active" : ""}`}
              onClick={() => setHubTab("local")}
            >
              <HardDrive size={14} />
              <span>{t("models.tabLocal")}</span>
              <span className="hub-tab-count">{hasScannedLocal ? modelCount : "…"}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={hubTab === "discover"}
              className={`hub-tab-btn ${hubTab === "discover" ? "active" : ""}`}
              onClick={() => setHubTab("discover")}
            >
              <Globe size={14} />
              <span>{t("models.tabDiscover")}</span>
            </button>
          </div>
          {(gpuLabel || ramLabel) && (
            <div className="hub-hw-pill">
              <Cpu size={12} />
              <span>{[gpuLabel, ramLabel].filter(Boolean).join(" · ")}</span>
            </div>
          )}
        </div>
      ) : null}

      <div className="hub-body" style={embedded ? { padding: 0 } : undefined}>
          {hubTab === "cloud" ? <CloudTab ctx={state} /> : hubTab === "local" ? <LocalTab ctx={state} /> : <DiscoverTab ctx={state} />}

          {error && <Notice>{error}</Notice>}
      </div>
    </>
  );

  if (embedded) {
    return (
      <div className="models-embedded-root">
        {content}
      </div>
    );
  }

  return (
    <ModalBackdrop label={t("models.title")} onClose={onClose}>
      <div
        className="modal-card modal-hub"
        onClick={(e) => e.stopPropagation()}
      >
        {content}
      </div>
    </ModalBackdrop>
  );
}
