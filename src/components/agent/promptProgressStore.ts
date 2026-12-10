import { useSyncExternalStore } from "react";

/** Prompt evaluation (prefill) progress of a running local-model turn, per session. */
export interface PromptProgress {
  processed: number;
  total: number;
  cache: number;
}

const progressBySession = new Map<string, PromptProgress>();
const listeners = new Set<() => void>();

function notify() {
  for (const listener of listeners) listener();
}

export function setPromptProgress(sessionId: string, progress: PromptProgress) {
  progressBySession.set(sessionId, progress);
  notify();
}

/** Called when the first token arrives or the turn ends: the prompt is no longer being evaluated. */
export function clearPromptProgress(sessionId: string) {
  if (progressBySession.delete(sessionId)) notify();
}

export function usePromptProgress(sessionId: string): PromptProgress | undefined {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    () => progressBySession.get(sessionId),
  );
}

/** Fraction in 0..1 of the tokens that actually need computing; tokens reused from the cache are excluded. */
export function promptProgressFraction(progress: PromptProgress): number {
  const work = progress.total - progress.cache;
  if (work <= 0) return 1;
  return Math.min(1, Math.max(0, (progress.processed - progress.cache) / work));
}
