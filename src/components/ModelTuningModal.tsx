/** The load options of a model. */

import { ModalBackdrop } from "./ModalBackdrop";
import { Trash2, X } from "lucide-react";
import { isCloudModelPath, parseGgufMetadata } from "../types/graph";
import { MemoryEstimate } from "./modelTuning/MemoryEstimate";
import { ContextCard } from "./modelTuning/ContextCard";
import { CacheSection } from "./modelTuning/CacheSection";
import { PerformanceSection } from "./modelTuning/PerformanceSection";
import { AdvancedSettings } from "./modelTuning/AdvancedSettings";
import { LoadFailureNotice, LoadProgress } from "./modelTuning/LoadOutcome";
import { useModelTuningState } from "./modelTuning/useModelTuningState";

export function ModelTuningModal() {
  const state = useModelTuningState();
  const {
    locale,
    L,
    modelPath,
    openTuningModal,
    activePath,
    setActivePath,
    profile,
    saving,
    statusMsg,
    reloading,
    loadFailure,
    modelMeta,
    mainModels,
    patch,
    profileReady,
    handleSave,
    handleDeleteModel,
    advancedOpen,
  } = state;
  if (!modelPath) return null;
  if (isCloudModelPath(modelPath)) {
    const defaultContext = profile.autoContextSize ? profile.autoContextSize.toLocaleString(locale) : null;
    return (
      <ModalBackdrop label={L("Agent context")} onClose={() => openTuningModal(null)}>
        <div className="sheet-modal">
          <div className="sheet-header">
            <div className="sheet-title-col">
              <h3>{L("Agent context")}</h3>
              <span className="sheet-subtitle truncate-text">{modelPath}</span>
            </div>
            <button type="button" className="icon-btn" aria-label={L("Close")} onClick={() => openTuningModal(null)}>
              <X size={16} />
            </button>
          </div>
          <form onSubmit={(event) => {
            event.preventDefault();
            void handleSave(false);
          }}>
            <div className="sheet-body">
              <div className="sheet-row-stack">
                <label className="sheet-label" htmlFor="local-api-context">{L("Context budget (tokens)")}</label>
                <input
                  className="sheet-control"
                  id="local-api-context"
                  type="number"
                  min={0}
                  max={4294967295}
                  step={1}
                  value={profileReady ? profile.contextSize : ""}
                  disabled={!profileReady || saving}
                  onChange={(event) => patch({ contextSize: Number(event.target.value) })}
                />
                {profileReady && defaultContext && <p className="context-hint">
                  {L("Use 0 for the default of {defaultContext} tokens. Match this budget to the active server context. This setting controls requests from the agent.", { defaultContext })}
                </p>}
              </div>
              {profileReady && !defaultContext && <p className="context-hint">{L("Use 0 if the model context window is unknown.")}</p>}
              {statusMsg && <div className="sheet-status" role="status">{statusMsg}</div>}
            </div>
            <div className="sheet-footer">
              <div className="sheet-footer-actions">
                <button type="submit" className="btn-primary" disabled={saving || !profileReady}>
                  {L("Save profile")}
                </button>
              </div>
            </div>
          </form>
        </div>
      </ModalBackdrop>
    );
  }

  return (
    <ModalBackdrop label={L("Model options")} onClose={() => openTuningModal(null)}>
      <div className="sheet-modal model-options-sheet" onClick={(e) => e.stopPropagation()}>
        <div className="sheet-header">
          <div className="sheet-title-col">
            <h3>{L("Model options")}</h3>
            {mainModels.length > 1 ? (
              <select
                className="sheet-control model-options-picker"
                aria-label={L("Model")}
                value={activePath}
                disabled={saving}
                onChange={(event) => setActivePath(event.target.value)}
              >
                {mainModels.map((model) => {
                  const meta = parseGgufMetadata(model.path, undefined, model.architecture, model.is_projector);
                  return (
                    <option key={model.path} value={model.path}>
                      {meta.baseName} · {meta.quant} · {(model.size_mb / 1024).toFixed(1)} GB
                    </option>
                  );
                })}
              </select>
            ) : (
              <span className="sheet-subtitle truncate-text" title={modelMeta?.baseName ?? activePath}>
                {modelMeta
                  ? `${modelMeta.baseName} · ${modelMeta.quant}${
                      modelMeta.sizeGb > 0 ? ` · ${modelMeta.sizeGb.toFixed(1)} GB` : ""
                    }`
                  : activePath}
              </span>
            )}
          </div>
          <button
            type="button"
            className="icon-btn"
            aria-label={L("Close")}
            onClick={() => openTuningModal(null)}
          >
            <X size={16} />
          </button>
        </div>

        <div className="sheet-body">
          {loadFailure && <LoadFailureNotice failure={loadFailure} s={state} />}
          <section className="tune-section model-options-memory" aria-label={L("Memory")}>
            <h4 className="tune-section-title">{L("Memory")}</h4>
            <MemoryEstimate s={state} />
          </section>

          <div className="model-options-grid">
            <section className="tune-section" aria-label={L("Context")}>
              <h4 className="tune-section-title">{L("Context")}</h4>
              <ContextCard s={state} />
            </section>

            <div className="model-options-column">
              <section className="tune-section" aria-label={L("Performance")}>
                <h4 className="tune-section-title">{L("Performance")}</h4>
                <PerformanceSection s={state} />
              </section>

              <section className="tune-section" aria-label={L("KV cache")}>
                <h4 className="tune-section-title">{L("KV cache")}</h4>
                <CacheSection s={state} />
              </section>
            </div>
          </div>

          <div className="model-options-advanced">
            <AdvancedSettings s={state} />
            {advancedOpen && (
              <div className="model-options-delete">
                <button
                  type="button"
                  className="btn-ghost-danger"
                  disabled={saving || !activePath}
                  onClick={() => void handleDeleteModel()}
                >
                  <Trash2 size={14} aria-hidden="true" />
                  {L("Delete model")}
                </button>
              </div>
            )}
          </div>

          {statusMsg && <div className="sheet-status" role="status">{statusMsg}</div>}
        </div>

        {reloading && <LoadProgress L={L} />}

        <div className="sheet-footer">
          <div className="sheet-footer-actions">
            <button
              type="button"
              className="btn-secondary"
              disabled={saving || !profileReady}
              onClick={() => void handleSave(false)}
            >
              {L("Save")}
            </button>
            {state.runtimeMemory?.modelPath === activePath && (
              <button
                type="button"
                className="btn-primary"
                disabled={saving || !profileReady}
                onClick={() => void handleSave(true)}
              >
                {L("Save and reload model")}
              </button>
            )}
          </div>
        </div>
      </div>
    </ModalBackdrop>
  );
}
