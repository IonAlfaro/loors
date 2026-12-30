/** The row under the composer: project, context meter and conversation settings. */

import { Check, ChevronUp, Folder } from "lucide-react";
import { normWs } from "../agentHelpers";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";
import { tr } from "../../../translations/translate.ts";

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
                  title={session.workspace && session.workspace !== "." ? session.workspace : (tr(locale, "No linked project"))}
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
                      {tr(locale, "Conversation workspace")}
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
                          {tr(locale, "No project")}
                        </span>
                        <span className="effort-pop-item-desc">
                          {tr(locale, "General chat")}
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
                          {tr(locale, "+ Choose another folder…")}
                        </span>
                      </div>
                    </button>
                  </div>
                )}
              </div>
              {effectiveMaxTokens > 0 && (
                <div className="composer-ctx-meter tabular-nums" data-level={poolChats > 1 && poolPct >= 90 ? "high" : contextLevel}
                  title={`${contextLabel}: ${formatTokens(usage?.used_tokens ?? 0)} / ${formatTokens(effectiveMaxTokens)} tokens\n${contextHint}${poolChats > 1 ? `\n\n${tr(locale, "{poolChats} conversations are generating at once with this model and share one window: together they use {poolUsedTokens} of {effectiveMaxTokens} tokens. Each bar measures only that conversation's latest request.", { poolChats, poolUsedTokens: formatTokens(poolUsedTokens), effectiveMaxTokens: formatTokens(effectiveMaxTokens) })}` : ""}`}>
                  <span className="composer-ctx-label">{contextLabel}</span>
                  <span className="composer-ctx-bar" aria-hidden="true">
                    <span className="context-fill" style={{ width: `${Math.min(100, usedPct)}%` }} />
                    <span className="context-marker" style={{ left: `${compactPct}%` }} />
                  </span>
                  <span className="composer-ctx-num">{compactTokens(usage?.used_tokens ?? 0)} / {compactTokens(effectiveMaxTokens)}</span>
                  {usage && <span className="composer-ctx-pct">{Math.round(usedPct)}%</span>}
                  {poolChats > 1 && (
                    <span className="composer-ctx-pool" data-level={poolPct >= 90 ? "high" : "ok"}>
                      {tr(locale, "Shared")} {compactTokens(poolUsedTokens)} / {compactTokens(effectiveMaxTokens)} · {poolChats}
                    </span>
                  )}
                </div>
              )}
              </div>
    </>
  );
}
