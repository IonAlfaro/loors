/** Model library: the models on this machine. */

import { useState } from "react";
import { invoke, isTauriDesktop } from "../../lib/bridge";
import {
  Check,
  FolderPlus,
  ChevronDown,
  Globe,
  HardDrive,
  RefreshCw,
  Search,
  Settings,
  Trash2,
  X,
} from "lucide-react";
import { detectModelModalities, isSpeechModel, parseGgufMetadata } from "../../types/graph";
import { getExecutionFit } from "./modelsHelpers";
import type { ModelsModalState } from "./useModelsModalState";
import { tr } from "../../translations/translate.ts";

export function LocalTab({ ctx }: { ctx: ModelsModalState }) {
  const {
    locale,
    setHubTab,
    localModels,
    scanningLocal,
    hasScannedLocal,
    clearingPartials,
    localSearch,
    setLocalSearch,
    familyFilter,
    setFamilyFilter,
    expandedLocalGroup,
    setExpandedLocalGroup,
    openTuningModal,
    effectiveActivePath,
    refreshLocal,
    modelDirectory,
    savingDirectory,
    directoryLoaded,
    saveDirectory,
    memoryBudget,
    localFamilies,
    groupedLocalModels,
    selectModel,
    handleClearPartials,
    handleDeleteLocalModel,
  } = ctx;
  const [showLibraries, setShowLibraries] = useState(false);
  const [folderPath, setFolderPath] = useState("");
  const [pickerError, setPickerError] = useState("");
  const browseFolder = async () => {
    try {
      setPickerError("");
      const picked = await invoke<string | null>("pick_folder", { initialDir: folderPath || null });
      if (picked) setFolderPath(picked);
    } catch (err) {
      setPickerError(String(err));
    }
  };
  return (
    <>
            <div className="hub-local-view">
              <div className="hub-toolbar local-model-toolbar">
                <div className="hub-search-box">
                  <Search size={14} className="hub-search-icon" />
                  <input
                    type="text"
                    value={localSearch}
                    onChange={(e) => setLocalSearch(e.target.value)}
                    placeholder={
                      tr(locale, "Search model, family, or quantization…")
                    }
                  />
                  {localSearch && (
                    <button
                      type="button"
                      className="icon-btn"
                      onClick={() => setLocalSearch("")}
                    >
                      <X size={12} />
                    </button>
                  )}
                </div>
                {localFamilies.length > 2 && (
                  <select className="cloud-field-input local-family-filter"
                    aria-label={tr(locale, "Model family")}
                    value={familyFilter} onChange={(event) => setFamilyFilter(event.target.value)}>
                    {localFamilies.map((family) => (
                      <option key={family} value={family}>
                        {family === "Todos" ? (tr(locale, "All families")) : family}
                      </option>
                    ))}
                  </select>
                )}
                <button type="button" className="btn-secondary" aria-expanded={showLibraries}
                  onClick={() => {
                    setFolderPath(modelDirectory);
                    setShowLibraries((value) => !value);
                  }}>
                  <FolderPlus size={14} />
                  <span>{tr(locale, "Model folder")}</span>
                </button>
                <button
                  type="button"
                  className="btn-secondary"
                  title={tr(locale, "Scan for local models again")}
                  disabled={scanningLocal}
                  aria-busy={scanningLocal}
                  onClick={refreshLocal}
                >
                  <RefreshCw size={14} className={scanningLocal ? "spin" : ""} />
                  <span>
                    {scanningLocal
                      ? tr(locale, "Scanning…")
                      : tr(locale, "Rescan")}
                  </span>
                </button>
                <button
                  type="button"
                  className="btn-secondary btn-quiet"
                  title={tr(locale, "Delete incomplete downloads (.part)")}
                  disabled={clearingPartials}
                  onClick={() => void handleClearPartials()}
                >
                  <Trash2 size={14} />
                  <span>{tr(locale, "Clear partials")}</span>
                </button>
              </div>

              {showLibraries && (
                <section className="model-library-settings">
                  <p>{tr(locale, "This folder is used for downloads and to find existing GGUF models, including subfolders.")}</p>
                  <form className="hub-toolbar" onSubmit={async (event) => {
                    event.preventDefault();
                    if (folderPath.trim() && await saveDirectory(folderPath.trim())) setShowLibraries(false);
                  }}>
                    <input className="cloud-field-input" aria-label={tr(locale, "Model folder path")}
                      placeholder={tr(locale, "Model folder path")} value={folderPath}
                      onChange={(event) => setFolderPath(event.target.value)} />
                    {isTauriDesktop() && <button type="button" className="btn-secondary" onClick={() => void browseFolder()}>
                      {tr(locale, "Browse")}
                    </button>}
                    <button type="submit" className="btn-secondary" disabled={!folderPath.trim() || savingDirectory || !directoryLoaded}>
                      {tr(locale, "Save model folder")}
                    </button>
                  </form>
                  {pickerError && <p role="alert">{pickerError}</p>}
                </section>
              )}

              {scanningLocal && !hasScannedLocal ? (
                <div className="local-scan-state" role="status" aria-live="polite">
                  <div className="local-scan-head">
                    <RefreshCw size={14} className="spin" />
                    <span>{tr(locale, "Scanning for local models…")}</span>
                  </div>
                  <p>
                    {tr(locale, "Reading model folders and GGUF headers. You can keep using the app meanwhile.")}
                  </p>
                  {[0, 1, 2].map((i) => (
                    <div key={i} className="local-scan-skeleton" style={{ animationDelay: `${i * 120}ms` }}>
                      <span className="local-scan-skel-icon" />
                      <span className="local-scan-skel-lines">
                        <span />
                        <span />
                      </span>
                    </div>
                  ))}
                </div>
              ) : groupedLocalModels.length === 0 ? (
                <div className="hub-empty-box">
                  <HardDrive size={28} style={{ color: "var(--subtle)" }} />
                  <strong>
                    {localModels.length === 0
                      ? tr(locale, "No local .gguf models yet")
                      : tr(locale, "No models match your search")}
                  </strong>
                  <p>
                    {localModels.length === 0
                      ? tr(locale, "Loors automatically detects GGUF models from LM Studio and its local folder, or you can download quantizations directly from Hugging Face.")
                      : tr(locale, "Try clearing the filter or exploring models on Hugging Face.")}
                  </p>
                  <button
                    type="button"
                    className="btn-primary"
                    onClick={() => setHubTab("discover")}
                  >
                    <Globe size={14} />
                    <span>
                      {tr(locale, "Explore models on Hugging Face")}
                    </span>
                  </button>
                </div>
              ) : (
                <ul className="local-model-list">
                  {groupedLocalModels.map((group, groupIndex) => {
                    const groupKey = `${group.family}::${group.baseName}`;
                    const expanded = expandedLocalGroup === groupKey;
                    const detailsId = `downloaded-model-details-${groupIndex}`;
                    const caps = detectModelModalities(group.baseName, false);
                    const hasLocalMmproj = group.items.some(({ file }) => {
                      const parent = file.path.replace(/\\/g, "/").split("/").slice(0, -1).join("/");
                      return localModels.some((model) => {
                        if (!parseGgufMetadata(model.name, model.size_mb * 1024 * 1024, model.architecture, model.is_projector).isMmproj) return false;
                        const projector = model.path.replace(/\\/g, "/").split("/").slice(0, -1).join("/");
                        return parent === projector || parent.startsWith(`${projector}/`);
                      });
                    });
                    return (
                      <li key={groupKey}>
                        {group.items.map(({ file, meta }, index) => {
                          const active = effectiveActivePath === file.path;
                          const sizeGb = file.size_mb / 1024;
                          const fit = getExecutionFit(sizeGb, memoryBudget, locale);
                          const speech = isSpeechModel(file.path);
                          return (
                            <div key={file.path} className="local-model-row" data-active={active}>
                              {index === 0
                                ? <span className="local-model-list-icon"><HardDrive size={16} /></span>
                                : <span aria-hidden="true" />}
                              <div className="local-model-row-info">
                                {index === 0 && <strong className="truncate-text" title={group.baseName}>{group.baseName}</strong>}
                                {index > 0 && meta.isMmproj && speech && (
                                  <span className="local-model-subtitle truncate-text"
                                    title={tr(locale, "Used with the model to understand speech.")}>
                                    {tr(locale, "Audio encoder")}
                                  </span>
                                )}
                                {index > 0 && meta.isMmproj && !speech && (
                                  <span className="local-model-subtitle truncate-text"
                                    title={tr(locale, "Used with the model to understand images.")}>
                                    {tr(locale, "Vision projector")}
                                  </span>
                                )}
                                <div className="local-model-row-meta">
                                  <code>{meta.quant}</code>
                                  <span className="tabular-nums">{sizeGb >= 1 ? `${sizeGb.toFixed(2)} GB` : `${file.size_mb} MB`}</span>
                                  {!meta.isMmproj && <span className={`local-model-fit ${fit.cls}`} title={tr(locale, memoryBudget.gpuMeasured
                                    ? "Host budget: {host} GiB; measured free VRAM: {gpu} GiB. Not additive. Excludes context and does not guarantee GPU offload."
                                    : "Host budget: {host} GiB; total VRAM; free unknown: {gpu} GiB. Not additive. Excludes context and does not guarantee GPU offload.",
                                  { host: memoryBudget.host.toFixed(1), gpu: memoryBudget.gpu.toFixed(1) })}>{fit.label}</span>}
                                </div>
                              </div>
                              <div className="local-model-row-actions">
                                {!meta.isMmproj && !speech && (
                                  <button type="button" className="icon-btn"
                                    aria-label={tr(locale, "Inference settings")}
                                    title={tr(locale, "Inference settings")}
                                    onClick={() => openTuningModal(file.path)}>
                                    <Settings size={16} />
                                  </button>
                                )}
                                {speech ? (
                                  index === 0 ? (
                                    <span className="local-model-fit" title={tr(locale, "Turns what you dictate in the chats into text.")}>
                                      {tr(locale, "Dictation")}
                                    </span>
                                  ) : null
                                ) : meta.isMmproj ? (
                                  // A vision projector is an add-on of a model, never a model to run on its own.
                                  index === 0 ? (
                                    <span className="local-model-fit" title={tr(locale, "Used with the model in its folder to understand images.")}>
                                      {tr(locale, "Vision projector")}
                                    </span>
                                  ) : null
                                ) : (
                                <button type="button" className="btn-secondary local-model-select" aria-pressed={active}
                                  onClick={() => { if (!active) selectModel(file.path); }}>
                                  {active && <Check size={14} />}
                                  {active ? (tr(locale, "Active")) : (tr(locale, "Select"))}
                                </button>
                                )}
                                {index === 0 ? (
                                  <button type="button" className="icon-btn local-model-expand" aria-expanded={expanded} aria-controls={detailsId}
                                    aria-label={tr(locale, "Model details")}
                                    title={tr(locale, "Model details")}
                                    onClick={() => setExpandedLocalGroup(expanded ? null : groupKey)}>
                                    <ChevronDown size={16} />
                                  </button>
                                ) : <span className="local-model-expand-space" />}
                              </div>
                            </div>
                          );
                        })}
                        <div id={detailsId} className="local-model-details" hidden={!expanded}>
                          <p>
                            {[
                              group.family, group.params, group.sourceLabel,
                              caps.text && (tr(locale, "Text")),
                              caps.vision && (hasLocalMmproj
                                ? (tr(locale, "Images (candidate projector)"))
                                : (tr(locale, "Images (requires mmproj)"))),
                              caps.thinking && (tr(locale, "Reasoning")),
                              caps.tools && (tr(locale, "Tools")),
                            ].filter(Boolean).join(" · ")}
                          </p>
                          {group.items.map(({ file, meta }) => (
                            <div className="local-model-file" key={file.path}>
                              <div>
                                <p>{meta.quant} · {meta.quantQuality}{meta.recommended
                                  ? (tr(locale, " · Recommended")) : ""}</p>
                                <code>{file.path}</code>
                              </div>
                              <button type="button" className="icon-btn danger"
                                title={tr(locale, "Delete {name} from disk", { name: file.name })}
                                aria-label={tr(locale, "Delete {name}", { name: file.name })}
                                onClick={() => void handleDeleteLocalModel(file)}>
                                <Trash2 size={14} />
                              </button>
                            </div>
                          ))}
                        </div>
                      </li>
                    );
                  })}
                </ul>
              )}
            </div>
    </>
  );
}
