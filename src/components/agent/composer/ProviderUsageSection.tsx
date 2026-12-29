import { AlertTriangle, ExternalLink } from "lucide-react";
import type { CloudProviderConfig } from "../../../types/graph";
import { RATE_LIMITS_FRESH_MS, formatResetIn, resetInSeconds, usageToday, type ProviderUsage } from "./providerUsage";
import { tr, type Locale } from "../../../translations/translate.ts";

const PLAN_KIND = "chatgpt_plan";
const PLAN_USAGE_URL = "https://chatgpt.com/settings/usage";

function compact(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(n >= 10_000_000 ? 0 : 1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(n >= 10_000 ? 0 : 1)}k`;
  return String(n);
}

function LimitBar({ label, remaining, limit, reset, locale }: {
  label: string;
  remaining?: number | null;
  limit?: number | null;
  reset?: string | null;
  locale: Locale;
}) {
  if (remaining == null && limit == null) return null;
  const pct = remaining != null && limit ? Math.max(0, Math.min(100, (remaining / limit) * 100)) : null;
  return (
    <div className="usage-limit">
      <div className="cs-row">
        <span className="cs-row-title">{label}</span>
        <span className="cs-readout tabular-nums">
          {remaining != null ? compact(remaining) : "—"}
          {limit != null && ` / ${compact(limit)}`}
          {tr(locale, " left")}
        </span>
      </div>
      {pct != null && (
        <div className="context-track" aria-hidden="true" data-low={pct < 15 ? "true" : undefined}>
          <span className="context-fill" style={{ width: `${pct}%` }} />
        </div>
      )}
      {reset && <span className="cs-desc">{reset}</span>}
    </div>
  );
}

/**
 * Usage of the conversation's cloud provider: tokens today, the per-minute limits an API
 * reported on its last answer, and a notice when a limit stopped the agent. A ChatGPT plan
 * tells apps nothing about what is left, so that case links to ChatGPT's own usage page.
 */
export function ProviderUsageSection({ usage, provider, locale }: {
  usage: ProviderUsage | undefined;
  provider: CloudProviderConfig | undefined;
  locale: Locale;
}) {
  const plan = provider?.kind === PLAN_KIND;
  const today = usageToday(usage);
  const limits = usage?.rateLimits;
  const freshLimits = limits && Date.now() - limits.readAtMs < RATE_LIMITS_FRESH_MS ? limits : null;
  const reached = usage?.limitReached;
  const name = provider?.name ?? usage?.providerId ?? "";
  return (
    <section className="cs-section usage-section">
      <div className="cs-section-label">{tr(locale, "{name} usage", { name })}</div>
      {reached && (
        <div className="usage-alert" role="status">
          <AlertTriangle size={14} aria-hidden="true" />
          <span>
            {tr(locale, "A limit was reached ")}
            {new Date(reached.atMs).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" })}
            {". "}
            {plan
              ? tr(locale, "The agent can continue once the plan allows it.")
              : tr(locale, "Wait for it to refill or check your account.")}
          </span>
        </div>
      )}
      <div className="usage-today tabular-nums">
        <span className="cs-usage-num">{compact(today.inputTokens + today.outputTokens)}</span>
        <span className="cs-usage-max">{tr(locale, "tokens today")}</span>
        <span className="cs-desc">
          {tr(locale, "{inputTokens} in · {outputTokens} out · {requests} requests", { inputTokens: compact(today.inputTokens), outputTokens: compact(today.outputTokens), requests: today.requests })}
        </span>
      </div>
      {freshLimits && (
        <>
          <LimitBar locale={locale} label={tr(locale, "Requests per minute")}
            remaining={freshLimits.requestsRemaining} limit={freshLimits.requestsLimit} reset={formatResetIn(resetInSeconds(freshLimits.requestsReset, freshLimits.readAtMs), locale)} />
          <LimitBar locale={locale} label={tr(locale, "Tokens per minute")}
            remaining={freshLimits.tokensRemaining} limit={freshLimits.tokensLimit} reset={formatResetIn(resetInSeconds(freshLimits.tokensReset, freshLimits.readAtMs), locale)} />
        </>
      )}
      {plan && (
        <div className="cs-row">
          <span className="cs-desc">
            {tr(locale, "ChatGPT does not tell apps how much of the plan is left.")}
          </span>
          <a className="usage-link" href={PLAN_USAGE_URL} target="_blank" rel="noreferrer">
            {tr(locale, "Open in ChatGPT")}
            <ExternalLink size={12} aria-hidden="true" />
          </a>
        </div>
      )}
    </section>
  );
}
