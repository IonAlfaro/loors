/** The menu that chooses how much the agent may do without asking. */

import { Check, ChevronUp, Eye, Lock, Shield, Zap } from "lucide-react";
import { useI18n } from "../i18n";
import type { PermissionMode } from "../types/graph";

export function AgentPermissionPicker({ mode, pendingMode, permMenuOpen, onToggle, onSelect }: {
  mode: PermissionMode;
  /** Chosen while a response runs; shown in place of `mode` until it is applied. */
  pendingMode?: PermissionMode | null;
  permMenuOpen: boolean;
  onToggle: () => void;
  onSelect: (mode: PermissionMode) => void;
}) {
  const { t } = useI18n();
  const shown = pendingMode ?? mode;
  return <><button
                    type="button"
                    className={`composer-env-pill ${permMenuOpen ? "is-open" : ""}`}
                    title={pendingMode ? t("agent.permPendingTip") : t("agent.localPermissions")} aria-expanded={permMenuOpen}
                    onClick={() => onToggle()}
                  >
                    {shown === "read_only" ? (
                      <Eye size={12} />
                    ) : shown === "ask" ? (
                      <Lock size={12} />
                    ) : shown === "auto_review" ? (
                      <Shield size={12} className="u-accent-fg" />
                    ) : (
                      <Zap size={12} className="u-warning" />
                    )}
                    <span>
                      {shown === "read_only"
                        ? t("agent.permReadOnly")
                        : shown === "ask"
                          ? t("agent.permAsk")
                          : shown === "auto_review"
                            ? t("agent.permAuto")
                            : t("agent.permTurbo")}
                    </span>
                    {pendingMode && <span style={{ opacity: 0.7 }}>({t("agent.permPendingShort")})</span>}
                    <ChevronUp size={12} className="effort-pill-chev" />
                  </button>

                  {permMenuOpen && (
                    <div
                      className="effort-popover"
                      role="menu"
                      style={{ left: "auto", right: 0, minWidth: 268, maxWidth: "calc(100vw - 24px)" }}
                    >
                      <div className="effort-popover-title">{t("agent.localPermissions")}</div>
                      {(
                        [
                          {
                            id: "read_only" as PermissionMode,
                            label: t("agent.permReadOnly"),
                            desc: t("agent.permReadOnlyDesc"),
                            icon: <Eye size={14} />,
                          },
                          {
                            id: "ask" as PermissionMode,
                            label: t("agent.permAskBeforeActing"),
                            desc: t("agent.permAskDesc"),
                            icon: <Lock size={14} />,
                          },
                          {
                            id: "auto_review" as PermissionMode,
                            label: t("agent.permAuto"),
                            desc: t("agent.permAutoDesc"),
                            icon: <Shield size={14} className="u-accent-fg" />,
                          },
                          {
                            id: "full_auto" as PermissionMode,
                            label: t("agent.permTurbo"),
                            desc: t("agent.permTurboDesc"),
                            icon: <Zap size={14} className="u-warning" />,
                          },
                        ]
                      ).map((opt) => {
                        const active = shown === opt.id;
                        return (
                          <button
                            key={opt.id}
                            type="button"
                            role="menuitemradio" aria-checked={active}
                            className={`effort-pop-item ${active ? "active" : ""}`}
                            onClick={() => {
                              onSelect(opt.id);
                            }}
                          >
                            <div style={{ display: "flex", alignItems: "flex-start", gap: 9 }}>
                              <span style={{ color: "var(--muted)", marginTop: 2, flexShrink: 0 }}>
                                {opt.icon}
                              </span>
                              <div className="effort-pop-item-text">
                                <span className="effort-pop-item-label">{opt.label}</span>
                                <span className="effort-pop-item-desc">{opt.desc}</span>
                              </div>
                            </div>
                            {active && (
                              <Check size={12} className="u-accent-fg u-shrink-0" />
                            )}
                          </button>
                        );
                      })}
                    </div>
                  )}</>;
}
