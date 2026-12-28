import {  } from "../ModalBackdrop";
import {
  Check,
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
    memoryBudget,
    localFamilies,
    groupedLocalModels,
    selectModel,
    handleClearPartials,
    handleDeleteLocalModel,
  } = ctx;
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
                      locale === "es"
                        ? "Buscar modelo, familia o variante…"
                        : "Search model, family, or quantization…"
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
                    aria-label={locale === "es" ? "Familia del modelo" : "Model family"}
                    value={familyFilter} onChange={(event) => setFamilyFilter(event.target.value)}>
                    {localFamilies.map((family) => (
                      <option key={family} value={family}>
                        {family === "Todos" ? (locale === "es" ? "Todas las familias" : "All families") : family}
                      </option>
                    ))}
                  </select>
                )}
                <button
                  type="button"
                  className="btn-secondary"
                  title={locale === "es" ? "Volver a buscar modelos locales" : "Scan for local models again"}
                  disabled={scanningLocal}
                  aria-busy={scanningLocal}
                  onClick={refreshLocal}
                >
                  <RefreshCw size={14} className={scanningLocal ? "spin" : ""} />
                  <span>
                    {scanningLocal
                      ? locale === "es" ? "Escaneando…" : "Scanning…"
                      : locale === "es" ? "Reescanear" : "Rescan"}
                  </span>
                </button>
                <button
                  type="button"
                  className="btn-secondary btn-quiet"
                  title={locale === "es" ? "Eliminar descargas incompletas (.part)" : "Delete incomplete downloads (.part)"}
                  disabled={clearingPartials}
                  onClick={() => void handleClearPartials()}
                >
                  <Trash2 size={14} />
                  <span>{locale === "es" ? "Limpiar parciales" : "Clear partials"}</span>
                </button>
              </div>

              {scanningLocal && !hasScannedLocal ? (
                <div className="local-scan-state" role="status" aria-live="polite">
                  <div className="local-scan-head">
                    <RefreshCw size={14} className="spin" />
                    <span>{locale === "es" ? "Buscando modelos locales…" : "Scanning for local models…"}</span>
                  </div>
                  <p>
                    {locale === "es"
                      ? "Leyendo las carpetas de modelos y las cabeceras GGUF. Puedes seguir usando la app mientras tanto."
                      : "Reading model folders and GGUF headers. You can keep using the app meanwhile."}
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
                      ? locale === "es"
                        ? "No hay archivos .gguf locales todavía"
                        : "No local .gguf models yet"
                      : locale === "es"
                        ? "Ningún modelo coincide con tu búsqueda"
                        : "No models match your search"}
                  </strong>
                  <p>
                    {localModels.length === 0
                      ? locale === "es"
                        ? "Loors detecta automáticamente modelos descargados en LM Studio y en su carpeta local, o puedes descargar cuantizaciones ahora desde Hugging Face."
                        : "Loors automatically detects GGUF models from LM Studio and its local folder, or you can download quantizations directly from Hugging Face."
                      : locale === "es"
                        ? "Prueba limpiando el filtro o explorando nuevos modelos en Hugging Face."
                        : "Try clearing the filter or exploring models on Hugging Face."}
                  </p>
                  <button
                    type="button"
                    className="btn-primary"
                    onClick={() => setHubTab("discover")}
                  >
                    <Globe size={14} />
                    <span>
                      {locale === "es"
                        ? "Explorar modelos en Hugging Face"
                        : "Explore models on Hugging Face"}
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
                                {index > 0 && meta.isMmproj && !speech && (
                                  <span className="local-model-subtitle truncate-text"
                                    title={locale === "es" ? "Se usa junto al modelo para entender imágenes." : "Used with the model to understand images."}>
                                    {locale === "es" ? "Proyector de visión" : "Vision projector"}
                                  </span>
                                )}
                                <div className="local-model-row-meta">
                                  <code>{meta.quant}</code>
                                  <span className="tabular-nums">{sizeGb >= 1 ? `${sizeGb.toFixed(2)} GB` : `${file.size_mb} MB`}</span>
                                  {!meta.isMmproj && <span className={`local-model-fit ${fit.cls}`} title={locale === "es" ? `Presupuesto RAM: ${memoryBudget.host.toFixed(1)} GiB; VRAM ${memoryBudget.gpuMeasured ? "libre medida" : "total; libre desconocida"}: ${memoryBudget.gpu.toFixed(1)} GiB. No se suman. No incluye contexto ni garantiza ejecución en GPU.` : `Host budget: ${memoryBudget.host.toFixed(1)} GiB; ${memoryBudget.gpuMeasured ? "measured free VRAM" : "total VRAM; free unknown"}: ${memoryBudget.gpu.toFixed(1)} GiB. Not additive. Excludes context and does not guarantee GPU offload.`}>{fit.label}</span>}
                                </div>
                              </div>
                              <div className="local-model-row-actions">
                                {!meta.isMmproj && !speech && (
                                  <button type="button" className="icon-btn"
                                    aria-label={locale === "es" ? "Ajustes de inferencia" : "Inference settings"}
                                    title={locale === "es" ? "Ajustes de inferencia" : "Inference settings"}
                                    onClick={() => openTuningModal(file.path)}>
                                    <Settings size={16} />
                                  </button>
                                )}
                                {speech ? (
                                  index === 0 ? (
                                    <span className="local-model-fit" title={locale === "es" ? "Convierte en texto lo que dictas en los chats." : "Turns what you dictate in the chats into text."}>
                                      {locale === "es" ? "Dictado" : "Dictation"}
                                    </span>
                                  ) : null
                                ) : meta.isMmproj ? (
                                  // A vision projector is an add-on of a model, never a model to run on its own.
                                  index === 0 ? (
                                    <span className="local-model-fit" title={locale === "es" ? "Se usa junto al modelo de su carpeta para entender imágenes." : "Used with the model in its folder to understand images."}>
                                      {locale === "es" ? "Proyector de visión" : "Vision projector"}
                                    </span>
                                  ) : null
                                ) : (
                                <button type="button" className="btn-secondary local-model-select" aria-pressed={active}
                                  onClick={() => { if (!active) selectModel(file.path); }}>
                                  {active && <Check size={14} />}
                                  {active ? (locale === "es" ? "Activo" : "Active") : (locale === "es" ? "Seleccionar" : "Select")}
                                </button>
                                )}
                                {index === 0 ? (
                                  <button type="button" className="icon-btn local-model-expand" aria-expanded={expanded} aria-controls={detailsId}
                                    aria-label={locale === "es" ? "Detalles del modelo" : "Model details"}
                                    title={locale === "es" ? "Detalles del modelo" : "Model details"}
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
                              caps.text && (locale === "es" ? "Texto" : "Text"),
                              caps.vision && (hasLocalMmproj
                                ? (locale === "es" ? "Imágenes (proyector candidato)" : "Images (candidate projector)")
                                : (locale === "es" ? "Imágenes (requiere mmproj)" : "Images (requires mmproj)")),
                              caps.thinking && (locale === "es" ? "Razonamiento" : "Reasoning"),
                              caps.tools && (locale === "es" ? "Herramientas" : "Tools"),
                            ].filter(Boolean).join(" · ")}
                          </p>
                          {group.items.map(({ file, meta }) => (
                            <div className="local-model-file" key={file.path}>
                              <div>
                                <p>{meta.quant} · {meta.quantQuality}{meta.recommended
                                  ? (locale === "es" ? " · Recomendado" : " · Recommended") : ""}</p>
                                <code>{file.path}</code>
                              </div>
                              <button type="button" className="icon-btn danger"
                                title={locale === "es" ? `Eliminar ${file.name} del disco` : `Delete ${file.name} from disk`}
                                aria-label={locale === "es" ? `Eliminar ${file.name}` : `Delete ${file.name}`}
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
