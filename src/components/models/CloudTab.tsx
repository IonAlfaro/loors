import {
  Check,
  ChevronDown,
  ExternalLink,
  Eye,
  EyeOff,
  KeyRound,
  Plus,
  RefreshCw,
  Save,
  Search,
  Trash2,
} from "lucide-react";
import { PROVIDER_LOGOS } from "../../lib/providerLogos";
import { type CloudProviderConfig } from "../../types/graph";
import {
  STORED_API_KEY,
  BUILTIN_PROVIDER_IDS,
  CHATGPT_PLAN_KIND,
  LOCAL_PROVIDER_IDS,
  PROVIDER_BRAND,
} from "./modelsHelpers";
import type { ModelsModalState } from "./useModelsModalState";
import { ChatGptAccount } from "./ChatGptAccount";

export function CloudTab({ ctx }: { ctx: ModelsModalState }) {
  const {
    locale,
    t,
    cloudProviders,
    setCloudProviders,
    savedCloudProviders,
    savingCloud,
    fetchingProviderId,
    providerErrors,
    providerModelSearch,
    setProviderModelSearch,
    expandedProviderId,
    setExpandedProviderId,
    showKeyIds,
    setShowKeyIds,
    effectiveActivePath,
    updateProvider,
    addCustomProvider,
    handleFetchProviderModels,
    removeProvider,
    saveCloudProviders,
    selectCloudModel,
  } = ctx;
            const connectedCount = cloudProviders.filter((p) => p.enabled && p.models.length > 0).length;
            const totalCloudModels = cloudProviders
              .filter((p) => p.enabled)
              .reduce((acc, p) => acc + p.models.length, 0);
            const isDirty = JSON.stringify(cloudProviders) !== JSON.stringify(savedCloudProviders);
            const es = locale === "es";

            const renderProviderRow = (prov: CloudProviderConfig) => {
              const idx = cloudProviders.findIndex((p) => p.id === prov.id);
              const isCustom = !BUILTIN_PROVIDER_IDS.includes(prov.id);
              const isLocalApi = LOCAL_PROVIDER_IDS.includes(prov.id);
              const isPlan = prov.kind === CHATGPT_PLAN_KIND;
              const isFetching = fetchingProviderId === prov.id;
              const provErr = providerErrors[prov.id];
              const isExpanded = expandedProviderId === prov.id;
              const isConnected = prov.enabled && prov.models.length > 0;
              const hasKey = prov.apiKey.trim().length > 0;
              const brand = brandFor(prov);
              const statusKind = isConnected ? "connected" : !prov.enabled && (hasKey || prov.models.length) ? "disabled" : hasKey ? "key" : "idle";
              const statusLabel = isConnected
                ? (es ? `${prov.models.length} ${prov.models.length === 1 ? "modelo" : "modelos"}` : `${prov.models.length} ${prov.models.length === 1 ? "model" : "models"}`)
                : statusKind === "disabled"
                  ? (es ? "Desactivado" : "Disabled")
                  : statusKind === "key"
                    ? (es ? "Clave guardada" : "Key saved")
                    : (es ? "Sin configurar" : "Not set up");
              const searchFilter = (providerModelSearch[prov.id] ?? "").trim().toLowerCase();
              const matchingModels = prov.models.filter((m) => !searchFilter || m.toLowerCase().includes(searchFilter));
              const visibleModels = matchingModels.slice(0, 60);
              const displayName = prov.name.trim() || (es ? "Sin nombre" : "Untitled");

              return (
                <div
                  key={prov.id}
                  className={`cloud-row-item ${isExpanded ? "is-expanded" : ""} ${isConnected ? "is-connected" : ""}`}
                >
                  <div className="cloud-row-head">
                    <button
                      type="button"
                      className="cloud-row-header"
                      id={`provider-${prov.id}`}
                      aria-expanded={isExpanded}
                      aria-controls={`provider-config-${prov.id}`}
                      onClick={() => setExpandedProviderId(isExpanded ? null : prov.id)}
                    >
                      {renderAvatar(prov, brand)}
                      <span className="cloud-row-text">
                        <span className="cloud-row-name">{displayName}</span>
                        <span className="cloud-row-sub">{es ? brand.descEs : brand.descEn}</span>
                      </span>
                      <span className={`cloud-provider-status is-${statusKind}`}>
                        <span className="cloud-provider-status-dot" aria-hidden="true" />
                        {statusLabel}
                      </span>
                      <ChevronDown size={16} className="cloud-row-chevron" aria-hidden="true" />
                    </button>
                  </div>

                  <div id={`provider-config-${prov.id}`} className="cloud-row-drawer" hidden={!isExpanded} aria-labelledby={`provider-${prov.id}`}>
                    {isExpanded && idx >= 0 && (
                    <>
                      <div className="cloud-drawer-grid">
                        {isCustom && (
                          <label className="cloud-field-label">
                            <span>{es ? "Nombre" : "Provider name"}</span>
                            <input
                              type="text"
                              value={prov.name}
                              onChange={(e) => updateProvider(idx, { name: e.target.value })}
                              className="cloud-field-input"
                            />
                          </label>
                        )}
                        {(isCustom || isLocalApi) && (
                          <label className="cloud-field-label">
                            <span>{es ? "URL base" : "Base URL"}</span>
                            <input
                              type="text"
                              value={prov.baseUrl}
                              onChange={(e) => updateProvider(idx, { baseUrl: e.target.value })}
                              placeholder={
                                prov.id === "lmstudio"
                                  ? "http://127.0.0.1:1234/v1"
                                  : prov.id === "ollama"
                                    ? "http://127.0.0.1:11434/v1"
                                    : "https://api.example.com/v1"
                              }
                              className="cloud-field-input"
                            />
                          </label>
                        )}
                        {(isCustom || isLocalApi) && (
                          <label className="cloud-field-label">
                            <span>{es ? "Compatibilidad API" : "API compatibility"}</span>
                            <select
                              value={prov.kind}
                              onChange={(e) => updateProvider(idx, { kind: e.target.value })}
                              className="cloud-field-input"
                            >
                              <option value="openai_compat">OpenAI-compatible (/v1)</option>
                              <option value="anthropic">Anthropic (/v1/messages)</option>
                            </select>
                          </label>
                        )}

                        {isPlan ? (
                          <ChatGptAccount es={es} onSignedIn={() => void handleFetchProviderModels(idx)} />
                        ) : (
                        <label className="cloud-field-label">
                          <div className="cloud-label-head">
                            <span>
                              {isLocalApi
                                ? es ? "Token / Secret del servidor (opcional)" : "Server token / secret (optional)"
                                : t("models.apiKey")}
                            </span>
                            {brand.keyUrl && (
                              <a href={brand.keyUrl} target="_blank" rel="noreferrer" className="cloud-key-link">
                                <span>{es ? "Obtener clave" : "Get API key"}</span>
                                <ExternalLink size={12} />
                              </a>
                            )}
                          </div>
                          <div className="cloud-key-input-wrap">
                            <KeyRound size={14} className="cloud-key-icon" />
                            <input
                              type={showKeyIds[prov.id] ? "text" : "password"}
                              value={prov.apiKey === STORED_API_KEY ? "" : prov.apiKey}
                              autoComplete="off"
                              spellCheck={false}
                              onChange={(e) => updateProvider(idx, { apiKey: e.target.value })}
                              placeholder={
                                prov.apiKey === STORED_API_KEY
                                  ? es ? "Clave guardada — escribe para sustituirla" : "Saved key — type to replace"
                                  : isLocalApi
                                    ? es ? "Opcional — Bearer token o ${ENV_VAR}" : "Optional — Bearer token or ${ENV_VAR}"
                                    : "sk-... or ${API_KEY}"
                              }
                              className="cloud-field-input"
                            />
                            <button
                              type="button"
                              className="cloud-eye-btn"
                              title={showKeyIds[prov.id] ? (es ? "Ocultar" : "Hide") : (es ? "Mostrar" : "Show")}
                              onClick={() => setShowKeyIds((prev) => ({ ...prev, [prov.id]: !prev[prov.id] }))}
                            >
                              {showKeyIds[prov.id] ? <EyeOff size={14} /> : <Eye size={14} />}
                            </button>
                          </div>
                          {prov.apiKey === STORED_API_KEY && (
                            <button
                              type="button"
                              className="cloud-key-link cloud-key-remove"
                              disabled={savingCloud || fetchingProviderId !== null}
                              onClick={() => updateProvider(idx, { apiKey: "" })}
                            >
                              {es ? "Quitar clave guardada (al guardar)" : "Remove saved key (on save)"}
                            </button>
                          )}
                        </label>
                        )}
                      </div>

                      <div className="cloud-drawer-actions">
                        <div className="cloud-drawer-actions-left">
                          <button
                            type="button"
                            className="btn-primary"
                            disabled={isFetching}
                            onClick={() => void handleFetchProviderModels(idx)}
                          >
                            <RefreshCw size={12} className={isFetching ? "spin" : ""} />
                            <span>
                              {isFetching
                                ? t("models.fetching")
                                : prov.models.length > 0
                                  ? t("models.refreshModels")
                                  : t("models.connectLoad")}
                            </span>
                          </button>
                          {(prov.models.length > 0 || hasKey) && (
                          <label className="cloud-provider-enable">
                            <input
                              type="checkbox"
                              role="switch"
                              checked={prov.enabled}
                              onChange={() => updateProvider(idx, { enabled: !prov.enabled })}
                            />
                            <span>{es ? "Activado" : "Enabled"}</span>
                          </label>
                          )}
                        </div>
                        {isCustom && (
                          <button
                            type="button"
                            className="btn-secondary cloud-danger-btn"
                            disabled={savingCloud}
                            onClick={() => void removeProvider(prov)}
                          >
                            <Trash2 size={12} />
                            <span>{es ? "Eliminar proveedor" : "Remove provider"}</span>
                          </button>
                        )}
                      </div>

                      {provErr && (
                        <div className="cloud-drawer-error" role="alert">{provErr}</div>
                      )}

                      {prov.models.length > 0 && (
                        <div className="cloud-models-block">
                          <div className="cloud-models-head">
                            <span>
                              {es ? "Modelos" : "Models"}
                              <span className="cloud-models-count">
                                {searchFilter ? `${matchingModels.length} / ${prov.models.length}` : prov.models.length}
                              </span>
                              <span className="cloud-models-hint">
                                {es ? "Pulsa uno para usarlo por defecto" : "Click one to make it the default"}
                              </span>
                            </span>
                            {prov.models.length > 8 && (
                              <div className="cloud-models-search">
                                <Search size={12} />
                                <input
                                  type="text"
                                  value={providerModelSearch[prov.id] ?? ""}
                                  onChange={(e) =>
                                    setProviderModelSearch((prev) => ({ ...prev, [prov.id]: e.target.value }))
                                  }
                                  placeholder={es ? "Filtrar modelos…" : "Filter models…"}
                                />
                              </div>
                            )}
                          </div>
                          <div className="cloud-models-tray" aria-label={es ? "Modelos del proveedor" : "Provider models"}>
                            {visibleModels.map((mid) => {
                              const uri = `cloud::${prov.id}::${mid}`;
                              const isActive = effectiveActivePath === uri;
                              return (
                                <button
                                  key={mid}
                                  type="button"
                                  className={`chip ${isActive ? "active" : ""}`}
                                  aria-pressed={isActive}
                                  title={mid}
                                  onClick={() => void selectCloudModel(prov, mid)}
                                >
                                  {isActive && <Check size={12} style={{ marginRight: 4, verticalAlign: -1 }} />}
                                  <span>{mid}</span>
                                </button>
                              );
                            })}
                            {matchingModels.length > visibleModels.length && (
                              <span className="cloud-models-more">
                                {es
                                  ? `+${matchingModels.length - visibleModels.length} más — filtra para verlos`
                                  : `+${matchingModels.length - visibleModels.length} more — filter to find them`}
                              </span>
                            )}
                            {matchingModels.length === 0 && (
                              <span className="cloud-models-more">{es ? "Sin coincidencias" : "No matches"}</span>
                            )}
                          </div>
                        </div>
                      )}
                    </>
                    )}
                  </div>
                </div>
              );
            };

            const isConfigured = (p: CloudProviderConfig) =>
              !BUILTIN_PROVIDER_IDS.includes(p.id) ||
              p.models.length > 0 ||
              p.apiKey.trim().length > 0 ||
              p.id === expandedProviderId;
            const yourList = cloudProviders.filter(isConfigured);
            const cloudTiles = cloudProviders.filter(
              (p) => !isConfigured(p) && BUILTIN_PROVIDER_IDS.includes(p.id) && !LOCAL_PROVIDER_IDS.includes(p.id),
            );
            const localTiles = cloudProviders.filter((p) => !isConfigured(p) && LOCAL_PROVIDER_IDS.includes(p.id));

            const openProvider = (id: string) => {
              setExpandedProviderId(id);
              requestAnimationFrame(() =>
                document.getElementById(`provider-${id}`)?.scrollIntoView({ block: "nearest", behavior: "smooth" }),
              );
            };

            const renderTile = (prov: CloudProviderConfig) => {
              const brand = brandFor(prov);
              return (
                <button key={prov.id} type="button" className="cloud-tile" onClick={() => openProvider(prov.id)}>
                  {renderAvatar(prov, brand)}
                  <span className="cloud-tile-text">
                    <span className="cloud-tile-name">{prov.name}</span>
                    <span className="cloud-tile-sub">{es ? brand.descEs : brand.descEn}</span>
                  </span>
                </button>
              );
            };

            return (
            <div className="hub-local-view cloud-view">
              <p className="cloud-summary-line">
                <span className={`cloud-status-dot ${connectedCount > 0 ? "online" : ""}`} />
                {connectedCount > 0
                  ? es
                    ? `${connectedCount} ${connectedCount === 1 ? "proveedor conectado" : "proveedores conectados"} · ${totalCloudModels} ${totalCloudModels === 1 ? "modelo disponible" : "modelos disponibles"}`
                    : `${connectedCount} ${connectedCount === 1 ? "provider" : "providers"} connected · ${totalCloudModels} ${totalCloudModels === 1 ? "model" : "models"} available`
                  : es
                    ? "Ningún proveedor conectado todavía. Elige uno abajo."
                    : "No provider connected yet. Pick one below."}
              </p>

              <div className="cloud-scroll">
                {yourList.length > 0 && (
                  <section className="cloud-section">
                    <h4 className="cloud-section-title">{es ? "Tus proveedores" : "Your providers"}</h4>
                    <div className="cloud-provider-list">{yourList.map(renderProviderRow)}</div>
                  </section>
                )}

                <section className="cloud-section">
                  <h4 className="cloud-section-title">{es ? "Añadir un proveedor" : "Add a provider"}</h4>
                  <div className="cloud-tile-grid">
                    {cloudTiles.map(renderTile)}
                    <button type="button" className="cloud-tile is-custom" onClick={addCustomProvider}>
                      <span className="cloud-brand-avatar cloud-tile-plus" aria-hidden="true"><Plus size={16} /></span>
                      <span className="cloud-tile-text">
                        <span className="cloud-tile-name">{es ? "Endpoint personalizado" : "Custom endpoint"}</span>
                        <span className="cloud-tile-sub">{es ? "Cualquier API compatible con OpenAI o Anthropic" : "Any OpenAI- or Anthropic-compatible API"}</span>
                      </span>
                    </button>
                  </div>
                </section>

                {localTiles.length > 0 && (
                  <section className="cloud-section">
                    <h4 className="cloud-section-title">{es ? "En este equipo" : "On this computer"}</h4>
                    <div className="cloud-tile-grid">{localTiles.map(renderTile)}</div>
                  </section>
                )}
              </div>

              {isDirty && (
                <div className="cloud-save-bar" role="status">
                  <span>{es ? "Tienes cambios sin guardar" : "You have unsaved changes"}</span>
                  <button
                    type="button"
                    className="btn-secondary"
                    disabled={savingCloud}
                    onClick={() => setCloudProviders(savedCloudProviders)}
                  >
                    {es ? "Descartar" : "Discard"}
                  </button>
                  <button
                    type="button"
                    className="btn-primary"
                    disabled={savingCloud}
                    onClick={() => void saveCloudProviders(false)}
                  >
                    <Save size={14} />
                    <span>{savingCloud ? t("models.saving") : t("models.save")}</span>
                  </button>
                </div>
              )}
            </div>
            );
}

type Brand = (typeof PROVIDER_BRAND)[string];

function brandFor(prov: CloudProviderConfig): Brand {
  return (
    PROVIDER_BRAND[prov.id] ?? {
      badge: (prov.name.trim().slice(0, 2) || "API").toUpperCase(),
      color: "var(--pink)",
      bg: "color-mix(in srgb, var(--pink) 14%, transparent)",
      descEn: prov.baseUrl || "Custom OpenAI-compatible or Anthropic API",
      descEs: prov.baseUrl || "API personalizada compatible con OpenAI o Anthropic",
    }
  );
}

function renderAvatar(prov: CloudProviderConfig, brand: Brand) {
  const logo = PROVIDER_LOGOS[prov.id];
  if (!logo) {
    return (
      <span className="cloud-brand-avatar" aria-hidden="true" style={{ color: brand.color, background: brand.bg }}>
        {brand.badge}
      </span>
    );
  }
  return (
    <span className={`cloud-brand-avatar has-logo is-${logo.mode}`} aria-hidden="true">
      {logo.mode === "color" ? (
        <img src={logo.src} alt="" draggable={false} />
      ) : (
        <span className="cloud-brand-mask" style={{ WebkitMaskImage: `url("${logo.src}")`, maskImage: `url("${logo.src}")` }} />
      )}
    </span>
  );
}
