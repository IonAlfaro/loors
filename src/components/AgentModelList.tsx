/** The list of local and provider models inside the model pickers. */

import { Check, ChevronDown, ChevronRight, Cloud, Eye, EyeOff, Pin, PinOff, Settings } from "lucide-react";
import { hasAvailableCloudModels } from "../lib/cloudProviders";
import { isAuxiliaryModel, parseGgufMetadata, type CloudProviderConfig, type LocalModelFile } from "../types/graph";
import type { useAgentModelGroups } from "./useAgentModelGroups";
import { tr, type Locale } from "../translations/translate.ts";

export function AgentModelList({ modelPath, cloudProviders, localModels, groupedPickerModels, modelPickerQuery, pinnedModels, hiddenModels, showHiddenModels, collapsedModelGroups, locale, onSelect, onOpenSettings, onToggleGroup, togglePinModel, toggleHideModel }: {
  modelPath: string;
  cloudProviders: CloudProviderConfig[];
  localModels: LocalModelFile[];
  groupedPickerModels: ReturnType<typeof useAgentModelGroups>;
  modelPickerQuery: string;
  pinnedModels: string[];
  hiddenModels: string[];
  showHiddenModels: boolean;
  collapsedModelGroups: Record<string, boolean>;
  locale: Locale;
  onSelect: (path: string) => void;
  onOpenSettings: (path: string) => void;
  onToggleGroup: (key: string, collapsed: boolean) => void;
  togglePinModel: (path: string) => void;
  toggleHideModel: (path: string) => void;
}) {
  const settingsLabel = tr(locale, "Inference settings");
  const settingsButton = (path: string) => (
    <button
      type="button"
      className="model-pop-action-btn model-pop-settings-btn"
      aria-label={settingsLabel}
      title={settingsLabel}
      onClick={(event) => {
        event.stopPropagation();
        onOpenSettings(path);
      }}
    >
      <Settings size={14} aria-hidden="true" />
    </button>
  );

  return (<div className="model-pop-list">
                          {(() => {
                            const q = modelPickerQuery.trim().toLowerCase();
                            const pinnedCloudItems: {
                              key: string;
                              label: string;
                              badge: string;
                            }[] = [];
                            for (const prov of cloudProviders) {
                              if (!prov.enabled) continue;
                              for (const mid of prov.models) {
                                const uri = `cloud::${prov.id}::${mid}`;
                                if (!pinnedModels.includes(uri)) continue;
                                if (hiddenModels.includes(uri) && !showHiddenModels) continue;
                                if (
                                  q &&
                                  !mid.toLowerCase().includes(q) &&
                                  !prov.name.toLowerCase().includes(q)
                                ) {
                                  continue;
                                }
                                pinnedCloudItems.push({
                                  key: uri,
                                  label: mid,
                                  badge: prov.name.split(" ")[0] || prov.id,
                                });
                              }
                            }
                            const pinnedLocalItems = localModels
                              .filter((f) => {
                                if (isAuxiliaryModel(f) || !pinnedModels.includes(f.path)) return false;
                                if (hiddenModels.includes(f.path) && !showHiddenModels) return false;
                                if (!q) return true;
                                const meta = parseGgufMetadata(f.name, undefined, f.architecture, f.is_projector);
                                return (
                                  meta.baseName.toLowerCase().includes(q) ||
                                  meta.quant.toLowerCase().includes(q) ||
                                  f.name.toLowerCase().includes(q)
                                );
                              })
                              .map((f) => ({ file: f, meta: parseGgufMetadata(f.name, undefined, f.architecture, f.is_projector) }));

                            if (pinnedCloudItems.length === 0 && pinnedLocalItems.length === 0) {
                              return null;
                            }

                            return (
                              <div className="model-pop-group">
                                <div className="model-pop-group-head">
                                  <span className="truncate-text" style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
                                    <Pin size={12} className="u-accent-fg" />
                                    {tr(locale, "Pinned##plural")}
                                  </span>
                                  <span className="composer-model-quant">
                                    {pinnedCloudItems.length + pinnedLocalItems.length}
                                  </span>
                                </div>
                                {pinnedCloudItems.map((item) => {
                                  const isActive = modelPath === item.key;
                                  const isHidden = hiddenModels.includes(item.key);
                                  return (
                                    <div
                                      key={`pin-${item.key}`}
                                      className={`model-pop-row ${isActive ? "active" : ""} ${isHidden ? "is-hidden-model" : ""}`}
                                      onClick={() => {
                                        onSelect(item.key);
                                      }}
                                    >
                                      <Cloud size={12} className="u-accent-fg u-shrink-0" />
                                      <span className="model-pop-quality truncate-text" style={{ flex: 1, color: "var(--text)" }}>
                                        {item.label}
                                      </span>
                                      <span className="composer-model-quant">{item.badge}</span>
                                      <div className="model-pop-row-actions has-pinned">
                                        <button
                                          type="button"
                                          className="model-pop-action-btn pinned"
                                          title={tr(locale, "Unpin model")}
                                          onClick={(e) => {
                                            e.stopPropagation();
                                            togglePinModel(item.key);
                                          }}
                                        >
                                          <PinOff size={12} />
                                        </button>
                                        <button
                                          type="button"
                                          className="model-pop-action-btn"
                                          title={
                                            isHidden
                                              ? tr(locale, "Unhide model")
                                              : tr(locale, "Hide model")
                                          }
                                          onClick={(e) => {
                                            e.stopPropagation();
                                            toggleHideModel(item.key);
                                          }}
                                        >
                                          {isHidden ? <Eye size={12} /> : <EyeOff size={12} />}
                                        </button>
                                      </div>
                                      {isActive && <Check size={14} className="u-shrink-0" />}
                                    </div>
                                  );
                                })}
                                {pinnedLocalItems.map(({ file, meta }) => {
                                  const isActive = modelPath === file.path;
                                  const isHidden = hiddenModels.includes(file.path);
                                  const gb = file.size_mb / 1024;
                                  return (
                                    <div
                                      key={`pin-${file.path}`}
                                      className={`model-pop-row ${isActive ? "active" : ""} ${isHidden ? "is-hidden-model" : ""}`}
                                      onClick={() => {
                                        onSelect(file.path);
                                      }}
                                    >
                                      <span className="composer-model-quant">{meta.quant}</span>
                                      <span className="model-pop-quality truncate-text" style={{ color: "var(--text)" }}>
                                        {meta.baseName}
                                      </span>
                                      <span className="model-pop-size tabular-nums">
                                        {gb >= 1 ? `${gb.toFixed(1)} GB` : `${file.size_mb} MB`}
                                      </span>
                                      <div className="model-pop-row-actions has-pinned">
                                        <button
                                          type="button"
                                          className="model-pop-action-btn pinned"
                                          title={tr(locale, "Unpin model")}
                                          onClick={(e) => {
                                            e.stopPropagation();
                                            togglePinModel(file.path);
                                          }}
                                        >
                                          <PinOff size={12} />
                                        </button>
                                        <button
                                          type="button"
                                          className="model-pop-action-btn"
                                          title={
                                            isHidden
                                              ? tr(locale, "Unhide model")
                                              : tr(locale, "Hide model")
                                          }
                                          onClick={(e) => {
                                            e.stopPropagation();
                                            toggleHideModel(file.path);
                                          }}
                                        >
                                          {isHidden ? <Eye size={12} /> : <EyeOff size={12} />}
                                        </button>
                                      </div>
                                      {settingsButton(file.path)}
                                      {isActive && <Check size={14} className="u-shrink-0" />}
                                    </div>
                                  );
                                })}
                              </div>
                            );
                          })()}

                          {cloudProviders
                            .filter(hasAvailableCloudModels)
                            .map((prov) => {
                              const q = modelPickerQuery.trim().toLowerCase();
                              const matchingModels = prov.models.filter((m) => {
                                const uri = `cloud::${prov.id}::${m}`;
                                if (hiddenModels.includes(uri) && !showHiddenModels) return false;
                                return (
                                  !q ||
                                  m.toLowerCase().includes(q) ||
                                  prov.name.toLowerCase().includes(q)
                                );
                              });
                              if (matchingModels.length === 0) return null;
                              const groupKey = `cloud:${prov.id}`;
                              // Big providers (hundreds of models) start folded unless the chosen model is theirs.
                              const startsFolded = prov.models.length > 12 && !modelPath.startsWith(`cloud::${prov.id}::`);
                              const isCollapsed = !q && (collapsedModelGroups[groupKey] ?? startsFolded);
                              return (
                                <div key={prov.id} className="model-pop-group">
                                  <div
                                    className="model-pop-group-head clickable"
                                    onClick={() =>
                                      onToggleGroup(groupKey, !isCollapsed)
                                    }
                                  >
                                    {isCollapsed ? (
                                      <ChevronRight size={12} className="u-muted u-shrink-0" />
                                    ) : (
                                      <ChevronDown size={12} className="u-muted u-shrink-0" />
                                    )}
                                    <span className="truncate-text" style={{ display: "inline-flex", alignItems: "center", gap: 5, flex: 1 }}>
                                      <Cloud size={12} className="u-accent-fg" />
                                      {prov.name}
                                    </span>
                                    <span className="composer-model-quant">{matchingModels.length}</span>
                                    <span className="composer-model-quant">API</span>
                                  </div>
                                  {!isCollapsed &&
                                    matchingModels.map((mid) => {
                                      const uri = `cloud::${prov.id}::${mid}`;
                                      const isActive = modelPath === uri;
                                      const isPinned = pinnedModels.includes(uri);
                                      const isHidden = hiddenModels.includes(uri);
                                      return (
                                        <div
                                          key={uri}
                                          className={`model-pop-row ${isActive ? "active" : ""} ${isHidden ? "is-hidden-model" : ""}`}
                                          onClick={() => {
                                            onSelect(uri);
                                          }}
                                        >
                                          <span className="model-pop-quality truncate-text" style={{ flex: 1, color: "var(--text)" }}>
                                            {mid}
                                          </span>
                                          <div className={`model-pop-row-actions ${isPinned ? "has-pinned" : ""}`}>
                                            <button
                                              type="button"
                                              className={`model-pop-action-btn ${isPinned ? "pinned" : ""}`}
                                              title={
                                                isPinned
                                                  ? tr(locale, "Unpin model")
                                                  : tr(locale, "Pin model")
                                              }
                                              onClick={(e) => {
                                                e.stopPropagation();
                                                togglePinModel(uri);
                                              }}
                                            >
                                              {isPinned ? <PinOff size={12} /> : <Pin size={12} />}
                                            </button>
                                            <button
                                              type="button"
                                              className="model-pop-action-btn"
                                              title={
                                                isHidden
                                                  ? tr(locale, "Unhide model")
                                                  : tr(locale, "Hide model")
                                              }
                                              onClick={(e) => {
                                                e.stopPropagation();
                                                toggleHideModel(uri);
                                              }}
                                            >
                                              {isHidden ? <Eye size={12} /> : <EyeOff size={12} />}
                                            </button>
                                          </div>
                                          {isActive && (
                                            <Check size={14} className="u-shrink-0" />
                                          )}
                                        </div>
                                      );
                                    })}
                                </div>
                              );
                            })}

                          {groupedPickerModels.length === 0 ? (
                            cloudProviders.some(hasAvailableCloudModels) ? null : (
                              <div className="muted-empty" style={{ padding: 10 }}>
                                {localModels.length === 0
                                  ? (tr(locale, "No downloaded models or active APIs yet."))
                                  : (tr(locale, "No matches in your local models."))}
                              </div>
                            )
                          ) : (
                            groupedPickerModels.map((grp) => {
                              const visibleItems = grp.items.filter(
                                ({ file }) => showHiddenModels || !hiddenModels.includes(file.path)
                              );
                              if (visibleItems.length === 0) return null;
                              const groupKey = `local:${grp.family}-${grp.baseName}`;
                              const q = modelPickerQuery.trim();
                              const isCollapsed = !q && Boolean(collapsedModelGroups[groupKey]);
                              return (
                                <div
                                  key={`${grp.family}-${grp.baseName}`}
                                  className="model-pop-group"
                                >
                                  <div
                                    className="model-pop-group-head clickable"
                                    onClick={() =>
                                      onToggleGroup(groupKey, !isCollapsed)
                                    }
                                  >
                                    {isCollapsed ? (
                                      <ChevronRight size={12} className="u-muted u-shrink-0" />
                                    ) : (
                                      <ChevronDown size={12} className="u-muted u-shrink-0" />
                                    )}
                                    <span className="truncate-text u-flex-1">{grp.baseName}</span>
                                    {grp.params && (
                                      <span className="composer-model-quant">{grp.params}</span>
                                    )}
                                  </div>
                                  {!isCollapsed &&
                                    visibleItems.map(({ file, meta }) => {
                                      const isActive = modelPath === file.path;
                                      const isPinned = pinnedModels.includes(file.path);
                                      const isHidden = hiddenModels.includes(file.path);
                                      const gb = file.size_mb / 1024;
                                      return (
                                        <div
                                          key={file.path}
                                          className={`model-pop-row ${isActive ? "active" : ""} ${isHidden ? "is-hidden-model" : ""}`}
                                          onClick={() => {
                                            onSelect(file.path);
                                          }}
                                        >
                                          <span className="composer-model-quant">
                                            {meta.quant}
                                          </span>
                                          <span className="model-pop-quality truncate-text">
                                            {meta.quantQuality}
                                          </span>
                                          <span className="model-pop-size tabular-nums">
                                            {gb >= 1 ? `${gb.toFixed(1)} GB` : `${file.size_mb} MB`}
                                          </span>
                                          <div className={`model-pop-row-actions ${isPinned ? "has-pinned" : ""}`}>
                                            <button
                                              type="button"
                                              className={`model-pop-action-btn ${isPinned ? "pinned" : ""}`}
                                              title={
                                                isPinned
                                                  ? tr(locale, "Unpin model")
                                                  : tr(locale, "Pin model")
                                              }
                                              onClick={(e) => {
                                                e.stopPropagation();
                                                togglePinModel(file.path);
                                              }}
                                            >
                                              {isPinned ? <PinOff size={12} /> : <Pin size={12} />}
                                            </button>
                                            <button
                                              type="button"
                                              className="model-pop-action-btn"
                                              title={
                                                isHidden
                                                  ? tr(locale, "Unhide model")
                                                  : tr(locale, "Hide model")
                                              }
                                              onClick={(e) => {
                                                e.stopPropagation();
                                                toggleHideModel(file.path);
                                              }}
                                            >
                                              {isHidden ? <Eye size={12} /> : <EyeOff size={12} />}
                                            </button>
                                          </div>
                                          {settingsButton(file.path)}
                                          {isActive && (
                                            <Check size={14} className="u-shrink-0" />
                                          )}
                                        </div>
                                      );
                                    })}
                                </div>
                              );
                            })
                          )}
                        </div>);
}
