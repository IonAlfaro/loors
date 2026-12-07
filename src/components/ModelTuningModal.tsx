import { ModalBackdrop } from "./ModalBackdrop";
import { Trash2, X } from "lucide-react";
import { isCloudModelPath } from "../types/graph";
import { MemoryEstimate } from "./modelTuning/MemoryEstimate";
import { ContextCard } from "./modelTuning/ContextCard";
import { AdvancedSettings } from "./modelTuning/AdvancedSettings";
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
    modelMeta,
    mainModels,
    patch,
    profileReady,
    handleSave,
    handleDeleteModel,
  } = state;
  if (!modelPath) return null;
  if (isCloudModelPath(modelPath)) {
    const defaultContext = profile.autoContextSize ? profile.autoContextSize.toLocaleString(locale) : null;
    return (
      <ModalBackdrop label={L("Agent context", "Contexto del agente")} onClose={() => openTuningModal(null)}>
        <div className="sheet-modal">
          <div className="sheet-header">
            <div className="sheet-title-col">
              <h3>{L("Agent context", "Contexto del agente")}</h3>
              <span className="sheet-subtitle truncate-text">{modelPath}</span>
            </div>
            <button type="button" className="icon-btn" aria-label={L("Close", "Cerrar")} onClick={() => openTuningModal(null)}>
              <X size={16} />
            </button>
          </div>
          <form onSubmit={(event) => {
            event.preventDefault();
            void handleSave(false);
          }}>
            <div className="sheet-body">
              <div className="sheet-row-stack">
                <label className="sheet-label" htmlFor="local-api-context">{L("Context budget (tokens)", "Presupuesto de contexto (tokens)")}</label>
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
                  {L(
                    `Use 0 for the default of ${defaultContext} tokens. Match this budget to the active server context. This setting controls requests from the agent.`,
                    `Usa 0 para aplicar el valor predeterminado de ${defaultContext} tokens. Ajusta el presupuesto a la ventana activa del servidor. Este ajuste controla las peticiones del agente.`,
                  )}
                </p>}
              </div>
              {profileReady && !defaultContext && <p className="context-hint">{L("Use 0 if the model context window is unknown.", "Usa 0 si desconoces la ventana del modelo.")}</p>}
              {statusMsg && <div className="sheet-status" role="status">{statusMsg}</div>}
            </div>
            <div className="sheet-footer">
              <div className="sheet-footer-actions">
                <button type="submit" className="btn-primary" disabled={saving || !profileReady}>
                  {L("Save profile", "Guardar")}
                </button>
              </div>
            </div>
          </form>
        </div>
      </ModalBackdrop>
    );
  }

  return (
    <ModalBackdrop label={L("Model options", "Opciones del modelo")} onClose={() => openTuningModal(null)}>
      <div className="sheet-modal" onClick={(e) => e.stopPropagation()}>
        <div className="sheet-header">
          <div className="sheet-title-col">
            <h3>{L("Model options", "Opciones del modelo")}</h3>
            <span className="sheet-subtitle truncate-text">
              {modelMeta
                ? `${modelMeta.baseName} · ${modelMeta.quant}${
                    modelMeta.sizeGb > 0 ? ` · ${modelMeta.sizeGb.toFixed(1)} GB` : ""
                  }`
                : activePath}
            </span>
          </div>
          <button
            type="button"
            className="icon-btn"
            aria-label={L("Close", "Cerrar")}
            onClick={() => openTuningModal(null)}
          >
            <X size={16} />
          </button>
        </div>

        <div className="sheet-body">
          {/* Model Switcher if multiple */}
          {mainModels.length > 1 && (
            <div className="sheet-row">
              <label className="sheet-label" htmlFor="tuning-model">{L("Model", "Modelo")}</label>
              <select
                id="tuning-model"
                className="sheet-control"
                value={activePath}
                disabled={saving}
                onChange={(e) => setActivePath(e.target.value)}
              >
                {mainModels.map((m) => (
                  <option key={m.path} value={m.path}>
                    {m.name} ({(m.size_mb / 1024).toFixed(1)} GB)
                  </option>
                ))}
              </select>
            </div>
          )}

          {/* Slim Memory Estimate */}
          <MemoryEstimate s={state} />
          <div className="sheet-divider" />

          <ContextCard s={state} />

          <AdvancedSettings s={state} />

              {statusMsg && <div className="sheet-status" role="status">{statusMsg}</div>}
        </div>

        <div className="sheet-footer">
          <button
            type="button"
            className="btn-ghost-danger"
            disabled={saving || !activePath}
            onClick={() => void handleDeleteModel()}
          >
            <Trash2 size={14} />
            <span>{L("Delete model", "Eliminar modelo")}</span>
          </button>

          <div className="sheet-footer-actions">
            <button
              type="button"
              className="btn-secondary"
              onClick={() => openTuningModal(null)}
            >
              {L("Close", "Cerrar")}
            </button>
            <button
              type="button"
              className="btn-secondary"
              disabled={saving || !profileReady}
              onClick={() => void handleSave(false)}
            >
              {L("Save profile", "Guardar")}
            </button>
            <button
              type="button"
              className="btn-primary"
              disabled={saving || !profileReady}
              onClick={() => void handleSave(true)}
            >
              {L("Save and reload model", "Aplicar y recargar")}
            </button>
          </div>
        </div>
      </div>
    </ModalBackdrop>
  );
}
