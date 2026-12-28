import {  } from "../ModalBackdrop";
import { Fragment } from "react";
import { Check, Download, Heart, Pause, Play, Search, X } from "lucide-react";
import { isDownloadInFlight, isSpeechModel, parseGgufMetadata } from "../../types/graph";
import { HF_SORT_OPTIONS, formatBytes, formatCount, getExecutionFit } from "./modelsHelpers";
import type { HfSortMode } from "./modelsHelpers";
import type { ModelsModalState } from "./useModelsModalState";

export function DiscoverTab({ ctx }: { ctx: ModelsModalState }) {
  const {
    locale,
    query,
    setQuery,
    sortBy,
    setSortBy,
    repos,
    selectedRepo,
    ggufFiles,
    quantFilter,
    setQuantFilter,
    searching,
    loadingFiles,
    activeDownloads,
    cancelModelDownload,
    pauseModelDownload,
    resumeModelDownload,
    effectiveActivePath,
    openRepoFiles,
    runSearch,
    memoryBudget,
    filteredRepoFiles,
    hfFileGroups,
    selectModel,
    handleDownload,
    findLocalMatch,
  } = ctx;
  return (
    <>
            <div className="hub-discover-view">
              <div className="hub-toolbar hf-search-toolbar">
                <div className="hub-search-box">
                  <Search size={14} className="hub-search-icon" />
                  <input
                    type="text"
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") void runSearch(query);
                    }}
                    placeholder={
                      locale === "es"
                        ? "Buscar modelos GGUF en Hugging Face..."
                        : "Search GGUF models on Hugging Face..."
                    }
                  />
                </div>
                <select className="cloud-field-input hf-sort-select" aria-label={locale === "es" ? "Orden de resultados" : "Sort results"}
                  value={sortBy} onChange={(event) => {
                    const next = event.target.value as HfSortMode;
                    setSortBy(next);
                    void runSearch(query, next);
                  }}>
                  {HF_SORT_OPTIONS.map((option) => (
                    <option key={option.id} value={option.id}>{locale === "es" ? option.labelEs : option.labelEn}</option>
                  ))}
                </select>
                <button
                  type="button"
                  className="btn-primary"
                  disabled={searching}
                  onClick={() => void runSearch(query)}
                >
                  <Search size={14} />
                  <span>
                    {searching
                      ? locale === "es"
                        ? "Buscando…"
                        : "Searching…"
                      : locale === "es"
                        ? "Buscar en HF"
                        : "Search HF"}
                  </span>
                </button>
              </div>

              <div className="hf-split-pane">
                <div className="hf-repos-col">
                  <div className="hf-pane-title">
                    {locale === "es"
                      ? `Repositorios · ${repos.length}`
                      : `Repositories · ${repos.length}`}
                  </div>
                  <div className="hf-repos-list">
                    {searching && (
                      <div className="hw-note">
                        {locale === "es"
                          ? "Consultando Hugging Face…"
                          : "Querying Hugging Face…"}
                      </div>
                    )}
                    {!searching && repos.length === 0 && (
                      <div className="hw-note">
                        {locale === "es"
                          ? "Busca arriba un modelo para ver sus cuantizaciones GGUF."
                          : "Search for a model above to inspect its GGUF quantizations."}
                      </div>
                    )}
                    {repos.map((repo) => {
                      const [author, name] = repo.id.includes("/") ? repo.id.split("/", 2) : ["HF", repo.id];
                      const active = selectedRepo === repo.id;
                      return (
                        <button key={repo.id} type="button" title={repo.id} aria-pressed={active}
                          className={`hf-repo-card ${active ? "active" : ""}`}
                          onClick={() => void openRepoFiles(repo.id)}>
                          <span className="hf-repo-name truncate-text">{name}</span>
                          <span className="hf-repo-stats tabular-nums">
                            <span className="hf-author truncate-text">{author}</span>
                            <span><Download size={12} /> {formatCount(repo.downloads)}</span>
                            <span><Heart size={12} /> {formatCount(repo.likes)}</span>
                          </span>
                        </button>
                      );
                    })}
                  </div>
                </div>

                <div className="hf-quants-col">
                  <div className="hf-quants-head">
                    <div>
                      <div className="hf-pane-title">
                        {locale === "es" ? "Archivos GGUF" : "GGUF files"}
                      </div>
                      {selectedRepo && (
                        <div className="hf-selected-repo-id truncate-text" title={selectedRepo}>{selectedRepo}</div>
                      )}
                    </div>
                    {ggufFiles.length > 0 && (
                      <input
                        type="text"
                        className="hf-quant-filter"
                        aria-label={locale === "es" ? "Filtrar archivos" : "Filter files"}
                        placeholder={
                          locale === "es"
                            ? "Filtrar Q4_K_M, Q8_0..."
                            : "Filter Q4_K_M, Q8_0..."
                        }
                        value={quantFilter}
                        onChange={(e) => setQuantFilter(e.target.value)}
                      />
                    )}
                  </div>

                  <div className="hf-quants-list">
                    {!selectedRepo ? (
                      <div className="hw-note">
                        {locale === "es"
                          ? "Selecciona un repositorio a la izquierda para inspeccionar todas sus cuantizaciones y tamaños."
                          : "Select a repository on the left to inspect all its quantizations and sizes."}
                      </div>
                    ) : loadingFiles ? (
                      <div className="hw-note">
                        {locale === "es"
                          ? "Cargando árbol de cuantizaciones GGUF…"
                          : "Loading GGUF quantization tree…"}
                      </div>
                    ) : filteredRepoFiles.length === 0 ? (
                      <div className="hw-note">
                        {locale === "es"
                          ? "No se encontraron archivos `.gguf` con ese filtro en este repositorio."
                          : "No `.gguf` files matched that filter in this repository."}
                      </div>
                    ) : (
                      [...hfFileGroups.variants, ...hfFileGroups.projectors].map((f, index) => {
                        const meta = parseGgufMetadata(f.filename, f.size_bytes);
                        const fit = getExecutionFit(meta.sizeGb, memoryBudget, locale);
                        const localMatch = findLocalMatch(selectedRepo, f);
                        const dlKey = `${selectedRepo}::${f.filename}`;
                        const dlItem = activeDownloads[dlKey];
                        const isThisDownloading = dlItem ? isDownloadInFlight(dlItem.stage) : false;
                        const isThisPaused = dlItem?.stage === "paused";
                        const thisPct = dlItem?.percent;
                        const thisSpeed =
                          dlItem?.speed_bps && dlItem.speed_bps > 0
                            ? dlItem.speed_bps >= 1024 * 1024
                              ? `${(dlItem.speed_bps / (1024 * 1024)).toFixed(1)} MB/s`
                              : `${Math.round(dlItem.speed_bps / 1024)} KB/s`
                            : null;
                        return (
                          <Fragment key={f.filename}>
                            {(index === 0 || index === hfFileGroups.variants.length) && (
                              <h4 className="hf-file-section-label">
                                {meta.isMmproj
                                  ? (locale === "es" ? "Proyectores de visión · mmproj" : "Vision projectors · mmproj")
                                  : (locale === "es" ? "Variantes del modelo" : "Model variants")}
                              </h4>
                            )}
                          <div className="hf-file-row">
                            <div className="hf-file-row-info">
                              <div className="hf-file-meta">
                                <code>{meta.quant}</code>
                                <span className="truncate-text" title={meta.quantQuality}>
                                  {meta.isMmproj ? (locale === "es" ? "Proyector" : "Projector") : meta.quantQuality}
                                </span>
                                {meta.recommended && <span className="hf-file-recommended">{locale === "es" ? "Recomendado" : "Recommended"}</span>}
                              </div>
                              <div className="hf-file-name truncate-text" title={f.filename}>{f.filename.split("/").pop()?.replace(/-00001-of-\d{5}(?=\.gguf$)/i, "")}{/-00001-of-\d{5}\.gguf$/i.test(f.filename) && ` · ${Number(f.filename.match(/-of-(\d{5})\.gguf$/i)?.[1])} ${locale === "es" ? "fragmentos" : "shards"}`}</div>
                                {isThisDownloading && (
                                  <div className="quant-inline-dl">
                                    <div className="dl-progress-track">
                                      <div
                                        className="dl-progress-fill"
                                        style={{
                                          width: `${Math.max(2, Math.min(100, thisPct ?? 0))}%`,
                                        }}
                                      />
                                    </div>
                                    <span className="tabular-nums">
                                      {thisPct != null ? `${thisPct.toFixed(1)}%` : "…"}
                                      {isThisPaused
                                        ? ` · ${locale === "es" ? "En pausa" : "Paused"}`
                                        : thisSpeed ? ` · ${thisSpeed}` : ""}
                                    </span>
                                  </div>
                                )}
                            </div>

                            <div className="hf-file-size">
                              <span className="tabular-nums">{formatBytes(f.size_bytes)}</span>
                              {!meta.isMmproj && <span className={`local-model-fit ${fit.cls}`} title={locale === "es" ? "Estimación de pesos; no incluye KV cache ni memoria de ejecución." : "Weight estimate; excludes KV cache and runtime memory."}>{fit.label}</span>}
                            </div>
                            <div className="hf-file-actions">
                              {localMatch && (meta.isMmproj || isSpeechModel(f.filename)) ? (
                                <span className="local-model-fit"><Check size={14} /> {locale === "es" ? "Instalado" : "Installed"}</span>
                              ) : localMatch ? (
                                <button
                                  type="button"
                                  className={
                                    effectiveActivePath === localMatch.path
                                      ? "btn-mini active-select"
                                      : "btn-secondary"
                                  }
                                  onClick={() => selectModel(localMatch.path)}
                                >
                                  <Check size={14} />
                                  <span>
                                    {effectiveActivePath === localMatch.path
                                      ? locale === "es"
                                        ? "Activo"
                                        : "Active"
                                      : locale === "es"
                                        ? "Usar"
                                        : "Use"}
                                  </span>
                                </button>
                              ) : isThisDownloading ? (
                                <>
                                  <button
                                    type="button"
                                    className="btn-secondary"
                                    title={
                                      isThisPaused
                                        ? locale === "es" ? "Reanudar descarga" : "Resume download"
                                        : locale === "es" ? "Pausar descarga" : "Pause download"
                                    }
                                    onClick={() =>
                                      void (isThisPaused ? resumeModelDownload : pauseModelDownload)(
                                        selectedRepo,
                                        f.filename
                                      )
                                    }
                                  >
                                    {isThisPaused ? <Play size={14} /> : <Pause size={14} />}
                                    <span>
                                      {isThisPaused
                                        ? locale === "es" ? "Reanudar" : "Resume"
                                        : locale === "es" ? "Pausar" : "Pause"}
                                    </span>
                                  </button>
                                  <button
                                    type="button"
                                    className="btn-secondary"
                                    title={locale === "es" ? "Cancelar descarga" : "Cancel download"}
                                    onClick={() =>
                                      void cancelModelDownload(selectedRepo, f.filename)
                                    }
                                  >
                                    <X size={14} />
                                    <span>
                                      {locale === "es" ? "Cancelar" : "Cancel"}
                                    </span>
                                  </button>
                                </>
                              ) : (
                                <button
                                  type="button"
                                  className="btn-secondary"
                                  onClick={() =>
                                    handleDownload(selectedRepo, f)
                                  }
                                >
                                  <Download size={14} />
                                  <span>
                                    {locale === "es" ? "Descargar" : "Download"}
                                  </span>
                                </button>
                              )}
                            </div>
                          </div>
                          </Fragment>
                        );
                      })
                    )}
                  </div>
                </div>
              </div>
            </div>
    </>
  );
}
