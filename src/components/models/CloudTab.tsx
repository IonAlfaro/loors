import {  } from "../ModalBackdrop";
import {
  Check,
  ChevronDown,
  Cloud,
  ExternalLink,
  Eye,
  EyeOff,
  HardDrive,
  KeyRound,
  Plus,
  RefreshCw,
  Save,
  Search,
  Settings,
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
              const brand = PROVIDER_BRAND[prov.id] ?? {
                badge: (prov.name.trim().slice(0, 2) || "API").toUpperCase(),
                color: "var(--pink)",
                bg: "color-mix(in srgb, var(--pink) 14%, transparent)",
                descEn: prov.baseUrl || "Custom OpenAI-compatible or Anthropic API",
                descEs: prov.baseUrl || "API personalizada compatible con OpenAI o Anthropic",
              };
              const statusKind = isConnected ? "connected" : !prov.enabled && (hasKey || prov.models.length) ? "disabled" : hasKey ? "key" : "idle";
              const statusLabel = isConnected
                ? (es ? `${prov.models.length} ${prov.models.length === 1 ? "modelo" : "modelos"}` : `${prov.models.length} ${prov.models.length === 1 ? "model" : "models"}`)
                : statusKind === "disabled"
                  ? (es ? "Desactivado" : "Disabled")
                  : statusKind === "key"
                    ? (es ? "Clave guardada" : "Key saved")
                    : (es ? "Sin conectar" : "Not connected");
              const searchFilter = (providerModelSearch[prov.id] ?? "").trim().toLowerCase();
              const matchingModels = prov.models.filter((m) => !searchFilter || m.toLowerCase().includes(searchFilter));
              const visibleModels = matchingModels.slice(0, 60);
              const displayName = prov.name.trim() || (es ? "Sin nombre" : "Untitled");
              const logo = PROVIDER_LOGOS[prov.id];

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
                      {logo ? (
                        <span className={`cloud-brand-avatar has-logo is-${logo.mode}`} aria-hidden="true">
                          {logo.mode === "color" ? (
                            <img src={logo.src} alt="" draggable={false} />
                          ) : (
                            <span
                              className="cloud-brand-mask"
                              style={{ WebkitMaskImage: `url("${logo.src}")`, maskImage: `url("${logo.src}")` }}
                            />
                          )}
                        </span>
                      ) : (
                        <span
                          className="cloud-brand-avatar"
                          aria-hidden="true"
                          style={{ color: brand.color, background: brand.bg }}
                        >
                          {brand.badge}
                        </span>
                      )}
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
                    {isCustom && (
                      <button
                        type="button"
                        className="icon-btn cloud-row-delete"
                        title={es ? "Eliminar proveedor" : "Remove provider"}
                        aria-label={es ? `Eliminar ${displayName}` : `Remove ${displayName}`}
                        disabled={savingCloud}
                        onClick={() => void removeProvider(prov)}
                      >
                        <Trash2 size={14} />
                      </button>
                    )}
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
                          <label className="cloud-provider-enable">
                            <input
                              type="checkbox"
                              role="switch"
                              checked={prov.enabled}
                              onChange={() => updateProvider(idx, { enabled: !prov.enabled })}
                            />
                            <span>{es ? "Habilitado" : "Enabled"}</span>
                          </label>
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

            const cloudList = cloudProviders.filter((p) => BUILTIN_PROVIDER_IDS.includes(p.id) && !LOCAL_PROVIDER_IDS.includes(p.id));
            const localList = cloudProviders.filter((p) => LOCAL_PROVIDER_IDS.includes(p.id));
            const customList = cloudProviders.filter((p) => !BUILTIN_PROVIDER_IDS.includes(p.id));

            return (
            <div className="hub-local-view cloud-view">
              <div className="cloud-summary-bar">
                <div className="cloud-summary-meta">
                  <span className={`cloud-status-dot ${connectedCount > 0 ? "online" : ""}`} />
                  <span>
                    {connectedCount > 0
                      ? es
                        ? `${connectedCount} ${connectedCount === 1 ? "conectado" : "conectados"} · ${totalCloudModels} ${totalCloudModels === 1 ? "modelo disponible" : "modelos disponibles"}`
                        : `${connectedCount} connected · ${totalCloudModels} ${totalCloudModels === 1 ? "model" : "models"} available`
                      : es
                        ? "Conecta un proveedor con tu clave API o un endpoint local"
                        : "Connect a provider with your API key or a local endpoint"}
                  </span>
                  {isDirty && (
                    <span className="cloud-unsaved-pill">{es ? "Cambios sin guardar" : "Unsaved changes"}</span>
                  )}
                </div>
                <div className="cloud-summary-actions">
                  {isDirty && (
                    <button
                      type="button"
                      className="btn-secondary"
                      disabled={savingCloud}
                      onClick={() => setCloudProviders(savedCloudProviders)}
                    >
                      <span>{es ? "Descartar" : "Discard"}</span>
                    </button>
                  )}
                  {isDirty && (
                    <button
                      type="button"
                      className="btn-primary"
                      disabled={savingCloud}
                      onClick={() => void saveCloudProviders(false)}
                    >
                      <Save size={14} />
                      <span>{savingCloud ? t("models.saving") : t("models.save")}</span>
                    </button>
                  )}
                </div>
              </div>

              <div className="cloud-scroll">
                <section className="cloud-section">
                  <h4 className="cloud-section-title">
                    <Cloud size={14} />
                    <span>{es ? "Proveedores cloud" : "Cloud providers"}</span>
                  </h4>
                  <div className="cloud-provider-list">{cloudList.map(renderProviderRow)}</div>
                </section>

                {localList.length > 0 && <section className="cloud-section">
                  <h4 className="cloud-section-title">
                    <HardDrive size={14} />
                    <span>{es ? "Servidores locales" : "Local servers"}</span>
                  </h4>
                  <div className="cloud-provider-list">{localList.map(renderProviderRow)}</div>
                </section>}

                <section className="cloud-section">
                  <h4 className="cloud-section-title">
                    <Settings size={14} />
                    <span>{es ? "Personalizados" : "Custom"}</span>
                    {customList.length > 0 && <span className="cloud-section-count">{customList.length}</span>}
                  </h4>
                  <div className="cloud-provider-list">
                    {customList.map(renderProviderRow)}
                    <button type="button" className="cloud-add-row" onClick={addCustomProvider}>
                      <Plus size={14} />
                      <span>{t("models.addCustom")}</span>
                      <small>{es ? "Cualquier API compatible con OpenAI o Anthropic" : "Any OpenAI- or Anthropic-compatible API"}</small>
                    </button>
                  </div>
                </section>
              </div>
            </div>
            );
}
