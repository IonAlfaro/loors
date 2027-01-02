/** Older workflows used this example path before a model was selected. */
export const LEGACY_EXAMPLE_MODEL_PATH = "models/qwen2.5-coder-7b-instruct-q4_k_m.gguf";

/** Return the selected model, excluding the historical example placeholder. */
export function selectedModelPath(value: unknown): string {
  const path = String(value ?? "").trim();
  return path === LEGACY_EXAMPLE_MODEL_PATH ? "" : path;
}
