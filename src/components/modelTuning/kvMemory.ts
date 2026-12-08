/** How much memory the context window costs, and how that changes with the cache quantization. */

/** Bytes one cache element takes for each llama.cpp cache type (block formats include their scales). */
const BYTES_PER_ELEMENT: Record<string, number> = {
  f32: 4,
  f16: 2,
  bf16: 2,
  q8_0: 34 / 32,
  q5_1: 24 / 32,
  q5_0: 22 / 32,
  q4_1: 20 / 32,
  q4_0: 18 / 32,
  iq4_nl: 18 / 32,
};

export interface CacheTypes {
  k: string;
  v: string;
}

function bytesPerElement(type: string): number {
  return BYTES_PER_ELEMENT[type] ?? BYTES_PER_ELEMENT.f16;
}

/**
 * The estimate the backend gives is for the cache types currently chosen. K and V hold the same number of
 * elements in the usual attention layouts, so another quantization scales it by the ratio of element sizes.
 */
export function rescaleForCacheTypes(bytesPerToken: number, from: CacheTypes, to: CacheTypes): number {
  const before = bytesPerElement(from.k) + bytesPerElement(from.v);
  const after = bytesPerElement(to.k) + bytesPerElement(to.v);
  return bytesPerToken * (after / before);
}

const GIB = 1073741824;

/** GiB the cache takes at `contextTokens`: a per-token part plus a fixed part (recurrent state of hybrid models). */
export function cacheGibAt(bytesPerToken: number, fixedBytes: number, contextTokens: number): number {
  return (bytesPerToken * contextTokens + fixedBytes) / GIB;
}

export type MemoryFit = "ok" | "tight" | "over";

/** Whether `usedGib` leaves room in `budgetGib`: the system needs memory too, so "tight" starts early. */
export function memoryFit(usedGib: number, budgetGib: number): MemoryFit {
  if (budgetGib <= 0) return "ok";
  const share = usedGib / budgetGib;
  if (share >= 0.9) return "over";
  if (share >= 0.7) return "tight";
  return "ok";
}

/** Context sizes worth showing as quick picks, limited to what the model supports. */
export function contextPicks(limit: number | null | undefined): number[] {
  const all = [8192, 16384, 32768, 65536, 131072, 262144];
  const cap = limit && limit > 0 ? limit : Infinity;
  const picks = all.filter((tokens) => tokens <= cap);
  return picks.length ? picks : [Math.min(8192, cap)];
}

export function shortTokens(tokens: number): string {
  return tokens >= 1024 ? `${Math.round(tokens / 1024)}k` : String(tokens);
}
