/** What the conversation uses and its settings: context, project search, limits and skills. */

import { Settings } from "lucide-react";
import { tr } from "../../../translations/translate.ts";
import { AgentLimitSettings } from "../../AgentLimitSettings";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";
import { cloudProviderOf, useProviderUsage } from "./providerUsage";
import { ProviderUsageSection } from "./ProviderUsageSection";

export function ConversationSettings({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const {
    session,
    cloudProviders,
    compactPopoverOpen,
    compactPopoverRef,
    locale,
    usage,
    contextLabel,
    formatTokens,
    effectiveMaxTokens,
    setCompactPopoverOpen,
    contextLevel,
    contextHint,
    usedPct,
    compactPct,
    compactLabel,
    shownCompactTokens,
    isCurrentRunning,
    setCompactDraft,
    compactKey,
    commitCompactThreshold,
    inheritedCompact,
    persistSession,
    sessionRef,
    modelDefaultCompact,
    skills,
  } = ctx;
  const usageProviderId = cloudProviderOf(session.modelPath);
  const usageProvider = cloudProviders.find((provider) => provider.id === usageProviderId);
  const providerUsage = useProviderUsage(usageProviderId, compactPopoverOpen ? 5000 : 30000);
  const limitReached = Boolean(providerUsage?.limitReached);
  return (
    <div className="composer-model-wrap" ref={compactPopoverRef}>
      <button
        type="button"
        className={`ctx-trigger-btn tabular-nums ${compactPopoverOpen ? "active" : ""} ${limitReached ? "has-limit" : ""}`}
        aria-expanded={compactPopoverOpen}
        aria-label={tr(locale, "Conversation settings")}
        title={usage ? `${contextLabel} · ≈ ${formatTokens(usage.used_tokens)} / ${formatTokens(effectiveMaxTokens)} tokens` : contextLabel}
        onClick={() => setCompactPopoverOpen((v) => !v)}
      >
        <Settings size={14} aria-hidden="true" />
        {limitReached && <span className="ctx-limit-dot" aria-hidden="true" />}
      </button>

      {compactPopoverOpen && (
        <div className="compact-popover cs-popover" role="dialog" aria-label={tr(locale, "Conversation settings")}>
          <div className="cs-title">{tr(locale, "Conversation settings")}</div>

          <section className="cs-section" data-level={contextLevel} title={contextHint}>
            <div className="cs-section-label">{contextLabel}</div>
            <div className="cs-usage tabular-nums">
              <span className="cs-usage-num">{formatTokens(usage?.used_tokens ?? 0)}</span>
              {effectiveMaxTokens > 0 && <span className="cs-usage-max">/ {formatTokens(effectiveMaxTokens)} tokens</span>}
              {effectiveMaxTokens > 0 && usage && <span className="cs-usage-pct">{Math.round(usedPct)}%</span>}
            </div>
            <div className="context-track" aria-hidden="true">
              <span className="context-fill" style={{ width: `${Math.min(100, usedPct)}%` }} />
              {effectiveMaxTokens > 0 && (
                <span className="context-marker" style={{ left: `${compactPct}%` }} />
              )}
            </div>
            {effectiveMaxTokens > 0 && (
              <div className="cs-compact">
                <div className="cs-row">
                  <label className="cs-row-title" htmlFor="session-compaction">{compactLabel}</label>
                  <span className="cs-readout tabular-nums">{Math.round(compactPct)}% · {formatTokens(shownCompactTokens)}</span>
                </div>
                <input
                  id="session-compaction"
                  className="context-threshold-slider"
                  type="range"
                  min={1}
                  max={effectiveMaxTokens}
                  step={1}
                  value={Math.max(1, shownCompactTokens)}
                  aria-valuetext={`${Math.round(compactPct)}% · ${formatTokens(shownCompactTokens)} tokens`}
                  disabled={isCurrentRunning}
                  onChange={(event) => setCompactDraft({ key: compactKey, tokens: event.currentTarget.valueAsNumber })}
                  onPointerUp={(event) => commitCompactThreshold(event.currentTarget.valueAsNumber)}
                  onKeyUp={(event) => commitCompactThreshold(event.currentTarget.valueAsNumber)}
                  onBlur={(event) => commitCompactThreshold(event.currentTarget.valueAsNumber)}
                />
                <div className="cs-row">
                  <span className="cs-desc">{tr(locale, "History is summarized when it reaches this point.")}</span>
                  <button
                    type="button"
                    className={`sheet-pill-toggle ${inheritedCompact ? "active" : ""}`}
                    aria-pressed={inheritedCompact}
                    disabled={isCurrentRunning}
                    onClick={() => {
                      setCompactDraft(null);
                      void persistSession({ ...sessionRef.current, compactAtTokens: 0 });
                    }}
                  >
                    {modelDefaultCompact ? (tr(locale, "Model default")) : "Auto · 75%"}
                  </button>
                </div>
              </div>
            )}
          </section>

          {usageProviderId && (
            <ProviderUsageSection usage={providerUsage} provider={usageProvider} locale={locale} />
          )}

          <section className="cs-section">
            <label className="cs-row cs-switch-row">
              <span className="cs-row-text">
                <span className="cs-row-title">{tr(locale, "Project search (RAG)")}</span>
                <span className="cs-desc">{tr(locale, "Adds a project map and lets the agent search for relevant snippets in its files.")}</span>
              </span>
              <input
                type="checkbox"
                className="cs-switch"
                role="switch"
                checked={session.useRag}
                onChange={(e) => void persistSession({ ...session, useRag: e.target.checked })}
              />
            </label>
          </section>

          <AgentLimitSettings
            key={session.id}
            limits={session.agentLimits}
            disabled={isCurrentRunning}
            onSave={(agentLimits) => {
              const current = sessionRef.current;
              if (current.id === session.id) void persistSession({ ...current, agentLimits });
            }}
          />

          {skills.length > 0 && (
            <section className="cs-section">
              <div className="cs-section-label">{tr(locale, "Conversation skills")}</div>
              <div className="cs-skills">
                {skills.map((sk) => {
                  const checked = session.enabledSkills.includes(sk.path);
                  return (
                    <label key={sk.path} className="cs-row cs-switch-row" title={sk.description}>
                      <span className="cs-row-title truncate-text">{sk.name === "architect-loopy"
                        ? tr(locale, "Legacy workflow guide")
                        : sk.name}</span>
                      <input
                        type="checkbox"
                        className="cs-switch"
                        role="switch"
                        checked={checked}
                        onChange={() => {
                          const next = checked
                            ? session.enabledSkills.filter((p) => p !== sk.path)
                            : [...session.enabledSkills, sk.path];
                          void persistSession({ ...session, enabledSkills: next });
                        }}
                      />
                    </label>
                  );
                })}
              </div>
            </section>
          )}
        </div>
      )}
    </div>
  );
}
