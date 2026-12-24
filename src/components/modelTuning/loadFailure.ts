/** What a failed "apply and reload" means for the person who asked for it. */
export interface LoadFailure {
  /** `unsaved`: the model is running, only its settings could not be written. */
  kind: "memory" | "unsaved" | "other";
  /** What became of the model that was running before; `null` when the backend does not say. */
  previous: "restored" | "lost" | null;
  /** The runtime's own words, for whoever wants them. */
  detail: string;
}

const RESTORED = "Previous model restored.";
const LOST = "Could not restore previous model:";
const MEMORY = /(memory|ram) exhaust|memory allocation failed|out[ _]?of[ _]?(device|host)?[ _]?memory|not enough memory|cannot allocate memory|bad_alloc|failed to alloc/i;

export function explainLoadFailure(error: unknown): LoadFailure {
  const detail = String(error instanceof Error ? error.message : error).trim();
  // Why the previous model did not come back is another failure: it does not explain this one.
  const cause = detail.split(LOST)[0];
  return {
    kind: detail.startsWith("Model loaded, but") ? "unsaved" : MEMORY.test(cause) ? "memory" : "other",
    previous: detail.includes(LOST) ? "lost" : detail.endsWith(RESTORED) ? "restored" : null,
    detail: detail.replace(RESTORED, "").trim(),
  };
}

/** Half the context that did not fit, in whole thousands of tokens; `null` when it is already small. */
export function smallerContext(context: number): number | null {
  const half = Math.floor(context / 2 / 1024) * 1024;
  return half >= 4096 ? half : null;
}
