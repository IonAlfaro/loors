/** The Studio designers share the agent model picker and its preferences. */

import { useState } from "react";
import { AgentModelPickerTrigger } from "../AgentModelPickerTrigger";
import { AgentModelList } from "../AgentModelList";
import { AgentModelSearch } from "../AgentModelSearch";
import { useAgentModelGroups } from "../useAgentModelGroups";
import { useModelShortlist } from "../agent/useAgentWorkspaceLayout";
import type { useArchitectModels } from "./useArchitectModels";
import { usePopover } from "../../lib/usePopover";
import { parseGgufMetadata } from "../../types/graph";
import type { Locale } from "../../translations/translate";
import { useI18n } from "../../i18n";
import { useGraphStore } from "../../store/useGraphStore";
import { tr } from "../../translations/translate";

export function DesignerModelPicker({ models, locale, disabled, onSelect }: {
  models: Pick<ReturnType<typeof useArchitectModels>, "activeModelPath" | "localModels" | "cloudProviders" | "setOverrideModel">;
  locale: Locale; disabled: boolean; onSelect?: (path: string) => void;
}) {
  const { open, setOpen, rootRef } = usePopover();
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const shortlist = useModelShortlist();
  const groups = useAgentModelGroups(models.localModels, query);
  const openTuningModal = useGraphStore((state) => state.openTuningModal);
  const close = () => {
    setOpen(false);
    rootRef.current?.querySelector("button")?.focus();
  };
  const path = models.activeModelPath;
  const local = models.localModels.find((model) => model.path === path);
  const meta = path && !path.startsWith("cloud::")
    ? parseGgufMetadata(path, local ? local.size_mb * 1024 * 1024 : undefined, local?.architecture)
    : null;
  return <div className="composer-model-wrap designer-model-picker" ref={rootRef}
    onKeyDown={(event) => {
      if (open && event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        close();
      }
    }}>
    <AgentModelPickerTrigger modelPath={path} cloudProviders={models.cloudProviders} activeModelMeta={meta} disabled={disabled}
      chooseLabel={tr(locale, "Choose model")} modelPickerOpen={open}
      onToggle={() => { if (!disabled) { setQuery(""); setOpen(!open); } }} />
    {open && !disabled && <div className="model-popover">
      <AgentModelSearch query={query} onQuery={setQuery} hiddenCount={shortlist.hiddenModels.length}
        showHidden={shortlist.showHiddenModels} onToggleHidden={() => shortlist.setShowHiddenModels(!shortlist.showHiddenModels)}
        onClose={close} label={t("agent.searchModel")} locale={locale} />
      <AgentModelList modelPath={path} cloudProviders={models.cloudProviders} localModels={models.localModels}
        groupedPickerModels={groups} modelPickerQuery={query} locale={locale}
        pinnedModels={shortlist.pinnedModels} hiddenModels={shortlist.hiddenModels}
        showHiddenModels={shortlist.showHiddenModels} collapsedModelGroups={shortlist.collapsedModelGroups}
        onSelect={(value) => { models.setOverrideModel(value); onSelect?.(value); close(); }}
        onToggleGroup={(key, collapsed) => shortlist.setCollapsedModelGroups((previous) => ({ ...previous, [key]: collapsed }))}
        togglePinModel={shortlist.togglePinModel} toggleHideModel={shortlist.toggleHideModel}
        onOpenSettings={(value) => { setOpen(false); openTuningModal(value); }} />
      <button type="button" className="effort-pop-item" onClick={() => {
        close();
        window.dispatchEvent(new CustomEvent("loors:open-models-modal", { detail: { tab: "cloud" } }));
      }}>{tr(locale, "Set up models or APIs…")}</button>
    </div>}
  </div>;
}
