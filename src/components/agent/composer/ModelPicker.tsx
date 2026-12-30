/** The model of the conversation and the engine that runs it. */

import { Settings } from "lucide-react";
import { tr } from "../../../translations/translate.ts";
import type { RuntimeBackendKind } from "../../../types/graph";
import { AgentModelList } from "../../AgentModelList";
import { AgentModelPickerTrigger } from "../../AgentModelPickerTrigger";
import { AgentModelSearch } from "../../AgentModelSearch";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";

/** Short name of a runtime backend for the chips. */
function backendShortName(bk: RuntimeBackendKind): string {
  return bk === "vulkan" ? "Vulkan" : bk === "metal" ? "Metal" : bk === "rocm" ? "ROCm" : bk === "auto" ? "Auto" : bk.toUpperCase();
}

export function ModelPicker({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const {
    modelPickerRef,
    session,
    cloudProviders,
    activeModelMeta,
    t,
    modelPickerOpen,
    setModelPickerOpen,
    modelPickerQuery,
    setModelPickerQuery,
    hiddenModels,
    showHiddenModels,
    setShowHiddenModels,
    locale,
    localModels,
    groupedPickerModels,
    pinnedModels,
    collapsedModelGroups,
    runningTurns,
    persistSession,
    sessionRef,
    activeSessionIdRef,
    setActiveModelPath,
    setCollapsedModelGroups,
    togglePinModel,
    toggleHideModel,
    installedBackends,
    selectedBackend,
    setSelectedBackend,
    autoBackend,
    openTuningModal,
  } = ctx;
  return (
    <div className="composer-model-wrap" ref={modelPickerRef}>
      <AgentModelPickerTrigger modelPath={session.modelPath} cloudProviders={cloudProviders} activeModelMeta={activeModelMeta} chooseLabel={t("agent.chooseModel")} modelPickerOpen={modelPickerOpen} onToggle={() => setModelPickerOpen(prev => !prev)} />

      {modelPickerOpen && (
        <div className="model-popover">
          <AgentModelSearch query={modelPickerQuery} onQuery={setModelPickerQuery} hiddenCount={hiddenModels.length} showHidden={showHiddenModels} onToggleHidden={() => setShowHiddenModels(v => !v)} onClose={() => setModelPickerOpen(false)} label={t("agent.searchModel")} locale={locale} />

          <AgentModelList modelPath={session.modelPath} cloudProviders={cloudProviders} localModels={localModels} groupedPickerModels={groupedPickerModels} modelPickerQuery={modelPickerQuery} pinnedModels={pinnedModels} hiddenModels={hiddenModels} showHiddenModels={showHiddenModels} collapsedModelGroups={collapsedModelGroups} locale={locale} onSelect={path => { if (runningTurns.current.has(session.id)) return; void persistSession({ ...sessionRef.current, modelPath: path }).then(saved => { if (saved && activeSessionIdRef.current === session.id && sessionRef.current.modelPath === path) setActiveModelPath(path); }); setModelPickerOpen(false); }} onToggleGroup={(key, collapsed) => setCollapsedModelGroups(prev => ({ ...prev, [key]: collapsed }))} togglePinModel={togglePinModel} toggleHideModel={toggleHideModel} />

          <div className="model-pop-runtime-bar">
            <span className="model-pop-runtime-label">{tr(locale, "Runtime")}</span>
            <div className="model-pop-runtime-chips">
              {(["auto", ...installedBackends] as RuntimeBackendKind[])
                .filter((v, i, arr) => arr.indexOf(v) === i)
                .map((bk) => (
                  <button
                    key={bk}
                    type="button"
                    className={`runtime-chip-btn ${selectedBackend === bk ? "active" : ""}`}
                    onClick={() => setSelectedBackend(bk)}
                  >
                    {bk === "auto"
                      ? autoBackend ? `Auto · ${backendShortName(autoBackend)}` : "Auto"
                      : backendShortName(bk)}
                  </button>
                ))}
            </div>
          </div>

          {session.modelPath && (
            <button
              type="button"
              className="model-pop-tuning"
              onClick={() => {
                setModelPickerOpen(false);
                openTuningModal(session.modelPath);
              }}
            >
              <Settings size={14} />
              {tr(locale, "Inference settings")}
            </button>
          )}
          <div className="model-pop-footer u-row-6">
            <button
              type="button"
              className="model-pop-hub-btn u-flex-1"
              onClick={() => {
                setModelPickerOpen(false);
                window.dispatchEvent(
                  new CustomEvent("loors:open-models-modal")
                );
              }}
            >
              {t("agent.localModelsBtn")}
            </button>
            <button
              type="button"
              className="model-pop-hub-btn u-flex-1"
              onClick={() => {
                setModelPickerOpen(false);
                window.dispatchEvent(
                  new CustomEvent("loors:open-models-modal", {
                    detail: { tab: "cloud" },
                  })
                );
              }}
            >
              {t("agent.cloudApisBtn")}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
