/** Settings and usage for the current conversation. */

import { useRef } from "react";
import { Settings } from "lucide-react";
import { tr, type Text } from "../../../translations/translate.ts";
import { AgentLimitSettings } from "../../AgentLimitSettings";
import { FinalCheckSettings } from "../../FinalCheckSettings";
import { FormatEditsSetting } from "../../FormatEditsSetting";
import { HelperModelSettings } from "../../HelperModelSettings";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";
import { cloudProviderOf, useProviderUsage } from "./providerUsage";
import { ProviderUsageSection } from "./ProviderUsageSection";

export function ConversationSettings({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const {
    session, cloudProviders, localModels, hiddenModels, skills,
    compactPopoverOpen, compactPopoverRef, setCompactPopoverOpen, locale,
    usage, contextLabel, formatTokens, effectiveMaxTokens, contextLevel, contextHint,
    usedPct, compactPct, shownCompactTokens, compactKey,
    setCompactDraft, commitCompactThreshold, inheritedCompact,
    isCurrentRunning, persistSession, sessionRef,
  } = ctx;
  const triggerRef = useRef<HTMLButtonElement>(null);
  const L = (text: Text) => tr(locale, text);
  const providerId = cloudProviderOf(session.modelPath);
  const provider = cloudProviders.find((item) => item.id === providerId);
  const providerUsage = useProviderUsage(providerId, compactPopoverOpen ? 5000 : 30000);
  const limitReached = Boolean(providerUsage?.limitReached);
  const hasProject = Boolean(session.workspace && session.workspace !== ".");

  return (
    <div className="composer-model-wrap" ref={compactPopoverRef}
      onKeyDown={(event) => {
        if (compactPopoverOpen && event.key === "Escape") {
          event.stopPropagation();
          setCompactPopoverOpen(false);
          triggerRef.current?.focus();
        }
      }}>
      <button
        type="button"
        ref={triggerRef}
        aria-haspopup="dialog"
        className={`ctx-trigger-btn tabular-nums ${compactPopoverOpen ? "active" : ""} ${limitReached ? "has-limit" : ""}`}
        aria-expanded={compactPopoverOpen}
        aria-label={L("Conversation settings")}
        title={L("Conversation settings")}
        onClick={() => setCompactPopoverOpen((open) => !open)}
      >
        <Settings size={15} aria-hidden="true" />
        {limitReached && <span className="ctx-limit-dot" aria-hidden="true" />}
      </button>

      {compactPopoverOpen && (
        <div className="compact-popover cs-popover conversation-settings" role="dialog" aria-label={L("Conversation settings")}>
          <header className="conversation-settings-header">
            <h2>{L("Conversation settings")}</h2>
            <p>{L("Applies to this conversation.")}</p>
          </header>

          <section className="cs-section conversation-context" data-level={contextLevel} title={contextHint}>
            <div className="cs-row">
              <span className="cs-row-title">{contextLabel}</span>
              {effectiveMaxTokens > 0 && usage && <span className="cs-readout tabular-nums">{Math.round(usedPct)}%</span>}
            </div>
            {effectiveMaxTokens > 0 && usage ? (
              <>
                <div className="context-track" aria-hidden="true">
                  <span className="context-fill" style={{ width: `${Math.min(100, usedPct)}%` }} />
                  <span className="context-marker" style={{ left: `${compactPct}%` }} />
                </div>
                <span className="cs-desc tabular-nums">{formatTokens(usage.used_tokens)} / {formatTokens(effectiveMaxTokens)} tokens</span>
              </>
            ) : <span className="cs-desc">{L("Context usage is not available yet.")}</span>}
          </section>

          {(hasProject || session.useRag) && (
            <section className="conversation-setting-row">
              <label className="cs-row cs-switch-row">
                <span className="cs-row-text">
                  <span className="cs-row-title">{L("Project search")}</span>
                  <span className="cs-desc">{L("Let the agent find relevant files in the project.")}</span>
                </span>
                <input type="checkbox" className="cs-switch" role="switch" checked={session.useRag}
                  disabled={isCurrentRunning}
                  onChange={(event) => void persistSession({ ...sessionRef.current, useRag: event.target.checked })} />
              </label>
            </section>
          )}

          {providerId && (
            <details className="conversation-disclosure" open={limitReached || undefined}>
              <summary>{L("Provider usage")}</summary>
              <ProviderUsageSection usage={providerUsage} provider={provider} locale={locale} />
            </details>
          )}

          {skills.length > 0 && (
            <details className="conversation-disclosure">
              <summary>{L("Conversation skills")} <span className="conversation-count">{session.enabledSkills.length} / {skills.length}</span></summary>
              <div className="cs-skills">
                {skills.map((skill) => {
                  const checked = session.enabledSkills.includes(skill.path);
                  return (
                    <label key={skill.path} className="cs-row cs-switch-row">
                      <span className="cs-row-text">
                        <span className="cs-row-title">{skill.name === "architect-loopy" ? L("Legacy workflow guide") : skill.name}</span>
                        {skill.description && <span className="cs-desc">{skill.description}</span>}
                      </span>
                      <input type="checkbox" className="cs-switch" role="switch" checked={checked} disabled={isCurrentRunning}
                        onChange={() => {
                          const current = sessionRef.current;
                          const next = checked ? current.enabledSkills.filter((path) => path !== skill.path) : [...current.enabledSkills, skill.path];
                          void persistSession({ ...current, enabledSkills: next });
                        }} />
                    </label>
                  );
                })}
              </div>
            </details>
          )}

          <details className="conversation-disclosure">
            <summary>{L("Advanced")}</summary>
            <div className="conversation-advanced">
              {effectiveMaxTokens > 0 && (
                <section className="cs-section">
                  <div className="cs-row">
                    <label className="cs-row-title" htmlFor="session-compaction">{L("Summarize history at")}</label>
                    <span className="cs-readout tabular-nums">{Math.round(compactPct)}% · {formatTokens(shownCompactTokens)}</span>
                  </div>
                  <input id="session-compaction" className="context-threshold-slider" type="range"
                    min={1} max={effectiveMaxTokens} step={1} value={Math.max(1, shownCompactTokens)}
                    aria-valuetext={`${Math.round(compactPct)}% · ${formatTokens(shownCompactTokens)} tokens`}
                    disabled={isCurrentRunning}
                    onChange={(event) => setCompactDraft({ key: compactKey, tokens: event.currentTarget.valueAsNumber })}
                    onPointerUp={(event) => commitCompactThreshold(event.currentTarget.valueAsNumber)}
                    onKeyUp={(event) => commitCompactThreshold(event.currentTarget.valueAsNumber)}
                    onBlur={(event) => commitCompactThreshold(event.currentTarget.valueAsNumber)} />
                  <span className="cs-desc">{L("History is summarized when it reaches this point.")}</span>
                  {!inheritedCompact && (
                    <button type="button" className="btn-secondary btn-xs" disabled={isCurrentRunning}
                      onClick={() => {
                        setCompactDraft(null);
                        void persistSession({ ...sessionRef.current, compactAtTokens: 0 });
                      }}>
                      {L("Reset to defaults")}
                    </button>
                  )}
                </section>
              )}
              <FinalCheckSettings value={session.finalCheck} attempts={session.attempts} disabled={isCurrentRunning}
                onAttempts={(attempts) => void persistSession({ ...sessionRef.current, attempts })}
                onSave={(finalCheck) => void persistSession({ ...sessionRef.current, finalCheck })} />
              <FormatEditsSetting value={session.formatEdits} disabled={isCurrentRunning}
                onSave={(formatEdits) => void persistSession({ ...sessionRef.current, formatEdits })} />
              <HelperModelSettings value={session.helperModel} sessionModel={session.modelPath}
                localModels={localModels} cloudProviders={cloudProviders} hiddenModels={hiddenModels}
                disabled={isCurrentRunning} onSave={(helperModel) => void persistSession({ ...sessionRef.current, helperModel })} />
              <AgentLimitSettings key={session.id} limits={session.agentLimits} disabled={isCurrentRunning}
                onSave={(agentLimits) => {
                  const current = sessionRef.current;
                  if (current.id === session.id) void persistSession({ ...current, agentLimits });
                }} />
            </div>
          </details>
        </div>
      )}
    </div>
  );
}
