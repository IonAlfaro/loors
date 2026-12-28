/** Pure helpers for the provider usage readout (no React, so tests can import them). */
import { tr, type Locale } from "../../../translations/translate.ts";
export interface HourUsage {
  hour: number;
  requests: number;
  inputTokens: number;
  outputTokens: number;
}

export interface RateLimits {
  requestsLimit?: number | null;
  requestsRemaining?: number | null;
  requestsReset?: string | null;
  tokensLimit?: number | null;
  tokensRemaining?: number | null;
  tokensReset?: string | null;
  readAtMs: number;
}

export interface ProviderUsage {
  providerId: string;
  hours: HourUsage[];
  rateLimits?: RateLimits | null;
  limitReached?: { message: string; atMs: number } | null;
}

export interface UsageTotals {
  requests: number;
  inputTokens: number;
  outputTokens: number;
}

/** The provider of a `cloud::provider::model` path, or null for a local model. */
export function cloudProviderOf(modelPath: string): string | null {
  const parts = modelPath.trim().split("::");
  return parts[0] === "cloud" && parts[1] ? parts[1] : null;
}

/** Adds up the hours that fall on the day of `now`, in the local time zone. */
export function usageToday(usage: ProviderUsage | undefined, now: Date = new Date()): UsageTotals {
  const start = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime() / 1000;
  const totals = { requests: 0, inputTokens: 0, outputTokens: 0 };
  for (const hour of usage?.hours ?? []) {
    if (hour.hour + 3600 <= start) continue;
    totals.requests += hour.requests;
    totals.inputTokens += hour.inputTokens;
    totals.outputTokens += hour.outputTokens;
  }
  return totals;
}

/** Rate limits are a snapshot of one minute: after a few minutes they say nothing. */
export const RATE_LIMITS_FRESH_MS = 10 * 60 * 1000;


/**
 * Seconds until a rate limit refills, counted from now. APIs send the reset as a duration
 * ("6m0s", "1m12.5s", "20ms"), as plain seconds, or as an RFC 3339 time (Anthropic).
 * Durations are relative to when the headers were read.
 */
export function resetInSeconds(raw: string | null | undefined, readAtMs: number, nowMs: number = Date.now()): number | null {
  const text = raw?.trim();
  if (!text) return null;
  if (/^\d+(\.\d+)?$/.test(text)) return Math.max(0, (readAtMs + Number(text) * 1000 - nowMs) / 1000);
  const parts = [...text.matchAll(/(\d+(?:\.\d+)?)(ms|h|m|s)/g)];
  if (parts.length && parts.map((p) => p[0]).join("") === text) {
    const unit: Record<string, number> = { h: 3600, m: 60, s: 1, ms: 0.001 };
    const secs = parts.reduce((sum, p) => sum + Number(p[1]) * unit[p[2]], 0);
    return Math.max(0, (readAtMs + secs * 1000 - nowMs) / 1000);
  }
  const at = Date.parse(text);
  return Number.isNaN(at) ? null : Math.max(0, (at - nowMs) / 1000);
}

/** "Refills in 6 min", "Refills in 1 min 12 s", "Refills in 40 s"; null once it has refilled. */
export function formatResetIn(seconds: number | null, locale: Locale): string | null {
  if (seconds == null || seconds < 1) return null;
  const s = Math.round(seconds);
  const min = Math.floor(s / 60);
  const rest = s % 60;
  const body = min >= 60 ? `${Math.floor(min / 60)} h ${min % 60} min`
    : min > 0 ? (rest && min < 10 ? `${min} min ${rest} s` : `${min} min`)
    : `${rest} s`;
  return tr(locale, "Refills in {body}", { body });
}
