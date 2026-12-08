import { Check, ChevronUp, Folder } from "lucide-react";
import { normWs } from "../agentHelpers";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";

export function ComposerMeta({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const {
    locale,
    projects,
    wsMenuOpen,
    setWsMenuOpen,
    session,
    wsMenuRef,
    persistSession,
    handlePickWorkspace,
    usage,
    effectiveMaxTokens,
    compactPct,
    usedPct,
    poolChats,
    poolUsedTokens,
    poolPct,
    formatTokens,
    contextLabel,
    contextLevel,
    contextHint,
    compactTokens,
    activeWsShort,
  } = ctx;
  return (
    <>
              <div className="composer-meta-row">
              <div className="effort-pop-wrap composer-project-row" ref={wsMenuRef}>
                <button
                  type="button"
                  className={`composer-env-pill ${!session.workspace || session.workspace === "." ? "is-none" : ""}`}
                  title={session.workspace && session.workspace !== "." ? session.workspace : (locale === "es" ? "Sin proyecto enlazado" : "No linked project")}
                  onClick={() => setWsMenuOpen((v) => !v)}
                >
                  <Folder size={12} />
                  <span className="truncate-text" style={{ maxWidth: 160 }}>
                    {activeWsShort}
                  </span>
                  <ChevronUp size={12} className="effort-pill-chev" />
                </button>

                {wsMenuOpen && (
                  <div className="effort-popover" role="menu" style={{ minWidth: 220 }}>
                    <div className="effort-popover-title">
                      {locale === "es"
                        ? "Proyecto de esta conversación"
                        : "Conversation workspace"}
                    </div>
                    <button
                      type="button"
                      role="menuitem"
                      className={`effort-pop-item ${!session.workspace || session.workspace === "." ? "active" : ""}`}
                      onClick={() => {
                        setWsMenuOpen(false);
                        void persistSession({ ...session, workspace: "", pinnedFiles: [] });
                      }}
                    >
                      <div className="effort-pop-item-text">
                        <span className="effort-pop-item-label">
                          {locale === "es" ? "Sin proyecto" : "No project"}
                        </span>
                        <span className="effort-pop-item-desc">
                          {locale === "es" ? "Conversación libre" : "General chat"}
                        </span>
                      </div>
                      {(!session.workspace || session.workspace === ".") && (
                        <Check size={12} className="u-accent-fg u-shrink-0" />
                      )}
                    </button>
                    {projects.map((p) => {
                      const name = p.split(/[\\/]/).filter(Boolean).pop() || p;
                      const active = normWs(session.workspace) === normWs(p);
                      return (
                        <button
                          key={p}
                          type="button"
                          role="menuitem"
                          className={`effort-pop-item ${active ? "active" : ""}`}
                          title={p}
                          onClick={() => {
                            setWsMenuOpen(false);
                            void persistSession({ ...session, workspace: p, pinnedFiles: [] });
                          }}
                        >
                          <div className="effort-pop-item-text">
                            <span className="effort-pop-item-label truncate-text">{name}</span>
                          </div>
                          {active && (
                            <Check size={12} className="u-accent-fg u-shrink-0" />
                          )}
                        </button>
                      );
                    })}
                    <button
                      type="button"
                      role="menuitem"
                      className="effort-pop-item"
                      onClick={() => {
                        setWsMenuOpen(false);
                        void handlePickWorkspace();
                      }}
                    >
                      <div className="effort-pop-item-text">
                        <span className="effort-pop-item-label u-accent-fg">
                          {locale === "es"
                            ? "+ Elegir otra carpeta…"
                            : "+ Choose another folder…"}
                        </span>
                      </div>
                    </button>
                  </div>
                )}
              </div>
              {effectiveMaxTokens > 0 && (
                <div className="composer-ctx-meter tabular-nums" data-level={poolChats > 1 && poolPct >= 90 ? "high" : contextLevel}
                  title={`${contextLabel}: ${usage ? formatTokens(usage.used_tokens) : "—"} / ${formatTokens(effectiveMaxTokens)} tokens\n${contextHint}${poolChats > 1 ? `\n\n${locale === "es"
                    ? `Hay ${poolChats} conversaciones generando a la vez con este modelo y comparten la misma ventana: ahora suman ${formatTokens(poolUsedTokens)} de ${formatTokens(effectiveMaxTokens)} tokens. Cada barra mide solo la última petición de su conversación.`
                    : `${poolChats} conversations are generating at once with this model and share one window: together they use ${formatTokens(poolUsedTokens)} of ${formatTokens(effectiveMaxTokens)} tokens. Each bar measures only that conversation's latest request.`}` : ""}`}>
                  <span className="composer-ctx-label">{contextLabel}</span>
                  <span className="composer-ctx-bar" aria-hidden="true">
                    <span className="context-fill" style={{ width: `${Math.min(100, usedPct)}%` }} />
                    <span className="context-marker" style={{ left: `${compactPct}%` }} />
                  </span>
                  <span className="composer-ctx-num">{usage ? compactTokens(usage.used_tokens) : "—"} / {compactTokens(effectiveMaxTokens)}</span>
                  {usage && <span className="composer-ctx-pct">{Math.round(usedPct)}%</span>}
                  {poolChats > 1 && (
                    <span className="composer-ctx-pool" data-level={poolPct >= 90 ? "high" : "ok"}>
                      {locale === "es" ? "Compartido" : "Shared"} {compactTokens(poolUsedTokens)} / {compactTokens(effectiveMaxTokens)} · {poolChats}
                    </span>
                  )}
                </div>
              )}
              </div>
    </>
  );
}
