/** How full the context window of the conversation is. */

import { memo } from "react";
import { tr, type Locale } from "../translations/translate.ts";

export const AgentContextMeter = memo(function AgentContextMeter({ tokens, capacity, locale }: {
  tokens?: number | null;
  capacity?: number | null;
  locale: Locale;
}) {
  if (tokens == null || !Number.isFinite(tokens) || tokens < 0) return null;
  const label = tr(locale, "Prompt tokens");
  const format = (n: number) => n.toLocaleString(locale === "es" ? "es-ES" : "en-US");
  if (capacity == null || !Number.isFinite(capacity) || capacity <= 0) {
    return <span className="agent-model-tag" title={label}>{format(tokens)} ctx tokens</span>;
  }
  const percent = tokens / capacity * 100;
  const description = `${label}: ${format(tokens)} / ${format(capacity)} (${percent.toFixed(1)}%)`;
  return <span className="agent-model-tag" title={description} style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
    <span>{format(tokens)} / {format(capacity)} ({percent.toFixed(1)}%)</span>
    <span role="meter" aria-label={label} aria-valuemin={0} aria-valuemax={capacity} aria-valuenow={Math.min(tokens, capacity)} aria-valuetext={description} style={{ width: 48, height: 5, borderRadius: 4, background: "color-mix(in srgb, var(--overlay) 12%, transparent)", overflow: "hidden" }}>
      <span style={{ display: "block", height: "100%", width: `${Math.min(100, percent)}%`, background: percent >= 90 ? "var(--danger)" : percent >= 75 ? "var(--warning)" : "var(--info)" }} />
    </span>
  </span>;
});
