/** The model library window and its tabs. */

import type { ReactNode } from "react";
import { ModalBackdrop } from "./ModalBackdrop";
import { Boxes, Cloud, Cpu, Globe, HardDrive, X } from "lucide-react";
import { useModelsModalState } from "./models/useModelsModalState";
import { CloudTab } from "./models/CloudTab";
import { LocalTab } from "./models/LocalTab";
import { DiscoverTab } from "./models/DiscoverTab";
import type { ModelsModalProps } from "./models/modelsHelpers";
import { Notice } from "./Notice";
import { isAuxiliaryModel } from "../types/graph";
import { tr } from "../translations/translate.ts";

function HubTab({ active, icon, label, count, onSelect }: { active: boolean; icon: ReactNode; label: string; count?: number | string; onSelect: () => void }) {
  return (
    <button type="button" role="tab" aria-selected={active} className={`hub-tab-btn ${active ? "active" : ""}`} onClick={onSelect}>
      {icon}
      <span>{label}</span>
      {count !== undefined && <span className="hub-tab-count">{count}</span>}
    </button>
  );
}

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
  // Vision projectors and the speech model are not models to chat with: they do not count.
  const modelCount = localModels.filter((m) => !isAuxiliaryModel(m)).length;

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
              <div className="hub-hw-pill" title={tr(locale, "GTT and Metal's recommended working set are not additive with RAM or VRAM and do not guarantee allocation.")}>
                <Cpu size={12} />
                <span>{[gpuLabel, ramLabel, gttLabel, metalLabel].filter(Boolean).join(" · ")}</span>
              </div>
            )}
            {dxgi.length > 0 && (
              <div className="hub-hw-pill" title={dxgiDetails + "\n" + (tr(locale, "Loors process budget; not global free VRAM or the runtime's allocation limit."))}>
                <Cpu size={12} />
                <span>{tr(locale, "DXGI budgets")}: {dxgi.map((adapter) => `${adapter.name} ${fmtBudget(adapter.local_budget_mb)}`).join(" · ")}</span>
              </div>
            )}
          </div>

          <div className="hub-tabs" role="tablist">
            <HubTab active={hubTab === "local"} icon={<HardDrive size={14} />} label={t("models.tabLocal")} count={hasScannedLocal ? modelCount : "…"} onSelect={() => setHubTab("local")} />
            <HubTab active={hubTab === "discover"} icon={<Globe size={14} />} label={t("models.tabDiscover")} onSelect={() => setHubTab("discover")} />
            <HubTab active={hubTab === "cloud"} icon={<Cloud size={14} />} label={t("models.tabCloud")} count={enabledCloudCount || undefined} onSelect={() => setHubTab("cloud")} />
          </div>

          <button type="button" className="icon-btn" aria-label={t("models.close")} onClick={onClose}>
            <X size={16} />
          </button>
        </div>
      ) : initialTab !== "cloud" ? (
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, marginBottom: 12, flexWrap: "wrap" }}>
          <div className="hub-tabs" role="tablist">
            <HubTab active={hubTab === "local"} icon={<HardDrive size={14} />} label={t("models.tabLocal")} count={hasScannedLocal ? modelCount : "…"} onSelect={() => setHubTab("local")} />
            <HubTab active={hubTab === "discover"} icon={<Globe size={14} />} label={t("models.tabDiscover")} onSelect={() => setHubTab("discover")} />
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
