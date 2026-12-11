import {  } from "../ModalBackdrop";
import {  } from "lucide-react";
import { type DxgiMemoryBudget } from "../../types/graph";

export interface HfModelRepo {
  id: string;
  downloads: number;
  likes: number;
  last_modified?: string | null;
}

export interface HfGgufFile {
  filename: string;
  size_bytes: number;
  download_url: string;
}

export interface HardwareSnapshot {
  total_ram_mb: number;
  available_ram_mb?: number | null;
  largest_free_vram_mb?: number | null;
  largest_free_gtt_mb?: number | null;
  metal_recommended_working_set_mb?: number | null;
  dxgi_memory_budgets?: DxgiMemoryBudget[];
  shared_memory_likely?: boolean;
  gpus: { name: string; vendor: string; vram_mb: number | null }[];
}

export interface ModelsModalProps {
  open: boolean;
  embedded?: boolean;
  initialTab?: "local" | "discover" | "cloud";
  onClose: () => void;
  onNotice: (msg: string) => void;
}

export const STORED_API_KEY = "__LOORS_SECRET_REDACTED__";
export const BUILTIN_PROVIDER_IDS = [
  "openai", "chatgpt", "anthropic", "gemini", "github", "openrouter", "opencode",
  "deepseek", "qwen", "mistral", "xai", "groq", "moonshot", "zai", "together", "fireworks", "cerebras",
  "lmstudio", "ollama",
];
export const LOCAL_PROVIDER_IDS = ["lmstudio", "ollama"];
/** Provider kind paid with the user's ChatGPT plan (Sign in with ChatGPT). */
export const CHATGPT_PLAN_KIND = "chatgpt_plan";

export const PROVIDER_BRAND: Record<
  string,
  { badge: string; color: string; bg: string; descEn: string; descEs: string; keyUrl?: string }
> = {
  openai: {
    badge: "OA",
    color: "var(--success)",
    bg: "color-mix(in srgb, var(--success) 14%, transparent)",
    descEn: "GPT-4o, o3, o4-mini & OpenAI API",
    descEs: "GPT-4o, o3, o4-mini y API de OpenAI",
    keyUrl: "https://platform.openai.com/api-keys",
  },
  chatgpt: {
    badge: "GP",
    color: "var(--success)",
    bg: "color-mix(in srgb, var(--success) 14%, transparent)",
    descEn: "Your ChatGPT Plus or Pro plan, no API key",
    descEs: "Tu plan Plus o Pro de ChatGPT, sin clave de API",
  },
  anthropic: {
    badge: "AN",
    color: "var(--warning)",
    bg: "color-mix(in srgb, var(--warning) 14%, transparent)",
    descEn: "Claude Sonnet, Opus & Haiku",
    descEs: "Claude Sonnet, Opus y Haiku",
    keyUrl: "https://console.anthropic.com/settings/keys",
  },
  gemini: {
    badge: "GM",
    color: "var(--info)",
    bg: "color-mix(in srgb, var(--info) 14%, transparent)",
    descEn: "Gemini 2.5 Pro & Flash via Google AI",
    descEs: "Gemini 2.5 Pro y Flash vía Google AI",
    keyUrl: "https://aistudio.google.com/apikey",
  },
  github: {
    badge: "GH",
    color: "var(--text)",
    bg: "color-mix(in srgb, var(--overlay) 9%, transparent)",
    descEn: "GitHub Models & Copilot PAT",
    descEs: "GitHub Models y Copilot PAT",
    keyUrl: "https://github.com/settings/tokens",
  },
  openrouter: {
    badge: "OR",
    color: "var(--accent-fg)",
    bg: "color-mix(in srgb, var(--accent) 16%, transparent)",
    descEn: "Unified gateway for 200+ cloud models",
    descEs: "Pasarela unificada para +200 modelos cloud",
    keyUrl: "https://openrouter.ai/keys",
  },
  opencode: {
    badge: "OC",
    color: "var(--info)",
    bg: "color-mix(in srgb, var(--info) 16%, transparent)",
    descEn: "OpenCode Zen curated models API",
    descEs: "API de modelos curados OpenCode Zen",
    keyUrl: "https://opencode.ai/auth",
  },
  deepseek: {
    badge: "DS",
    color: "#4d6bfe",
    bg: "color-mix(in srgb, #4d6bfe 16%, transparent)",
    descEn: "DeepSeek V3 & R1 reasoning models",
    descEs: "Modelos DeepSeek V3 y de razonamiento R1",
    keyUrl: "https://platform.deepseek.com/api_keys",
  },
  qwen: {
    badge: "QW",
    color: "#615ced",
    bg: "color-mix(in srgb, #615ced 16%, transparent)",
    descEn: "Qwen models via Alibaba Cloud Model Studio (international)",
    descEs: "Modelos Qwen vía Alibaba Cloud Model Studio (internacional)",
    keyUrl: "https://www.alibabacloud.com/help/en/model-studio/get-api-key",
  },
  mistral: {
    badge: "MI",
    color: "#fa520f",
    bg: "color-mix(in srgb, #fa520f 16%, transparent)",
    descEn: "Mistral Large, Medium, Codestral & open models",
    descEs: "Mistral Large, Medium, Codestral y modelos abiertos",
    keyUrl: "https://console.mistral.ai/api-keys",
  },
  xai: {
    badge: "XA",
    color: "var(--text)",
    bg: "color-mix(in srgb, var(--overlay) 9%, transparent)",
    descEn: "Grok models from xAI",
    descEs: "Modelos Grok de xAI",
    keyUrl: "https://console.x.ai",
  },
  groq: {
    badge: "GQ",
    color: "#f55036",
    bg: "color-mix(in srgb, #f55036 16%, transparent)",
    descEn: "Very fast inference for open models",
    descEs: "Inferencia muy rápida de modelos abiertos",
    keyUrl: "https://console.groq.com/keys",
  },
  moonshot: {
    badge: "KM",
    color: "var(--text)",
    bg: "color-mix(in srgb, var(--overlay) 9%, transparent)",
    descEn: "Kimi models from Moonshot AI",
    descEs: "Modelos Kimi de Moonshot AI",
    keyUrl: "https://platform.moonshot.ai/console/api-keys",
  },
  zai: {
    badge: "ZA",
    color: "#3d7cf4",
    bg: "color-mix(in srgb, #3d7cf4 16%, transparent)",
    descEn: "GLM models from Z.ai (Zhipu)",
    descEs: "Modelos GLM de Z.ai (Zhipu)",
    keyUrl: "https://z.ai/manage-apikey/apikey-list",
  },
  together: {
    badge: "TG",
    color: "#0f6fff",
    bg: "color-mix(in srgb, #0f6fff 16%, transparent)",
    descEn: "Hosted open models: Llama, Qwen, DeepSeek and more",
    descEs: "Modelos abiertos alojados: Llama, Qwen, DeepSeek y más",
    keyUrl: "https://api.together.ai/settings/api-keys",
  },
  fireworks: {
    badge: "FW",
    color: "#a855f7",
    bg: "color-mix(in srgb, #a855f7 16%, transparent)",
    descEn: "Fast hosted open models",
    descEs: "Modelos abiertos alojados y rápidos",
    keyUrl: "https://fireworks.ai/account/api-keys",
  },
  cerebras: {
    badge: "CB",
    color: "#f15a29",
    bg: "color-mix(in srgb, #f15a29 16%, transparent)",
    descEn: "Wafer-scale inference for open models",
    descEs: "Inferencia a escala de oblea para modelos abiertos",
    keyUrl: "https://cloud.cerebras.ai",
  },
  lmstudio: {
    badge: "LM",
    color: "var(--accent-fg)",
    bg: "color-mix(in srgb, var(--accent) 14%, transparent)",
    descEn: "Local server on port 1234 (OpenAI / Anthropic + optional secret)",
    descEs: "Servidor local en puerto 1234 (OpenAI / Anthropic + secret opcional)",
  },
  ollama: {
    badge: "OL",
    color: "var(--info)",
    bg: "color-mix(in srgb, var(--info) 14%, transparent)",
    descEn: "Local server on port 11434 (OpenAI / Anthropic + optional secret)",
    descEs: "Servidor local en puerto 11434 (OpenAI / Anthropic + secret opcional)",
  },
};

export type HfSortMode = "trendingScore" | "downloads" | "likes" | "lastModified";

export const HF_SORT_OPTIONS: { id: HfSortMode; labelEn: string; labelEs: string }[] = [
  { id: "trendingScore", labelEn: "Trending", labelEs: "Tendencia" },
  { id: "downloads", labelEn: "Most Downloaded", labelEs: "Más descargados" },
  { id: "likes", labelEn: "Most Liked", labelEs: "Más valorados" },
  { id: "lastModified", labelEn: "Most Recent", labelEs: "Más recientes" },
];

export function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }
  return `${Math.max(1, Math.round(bytes / (1024 * 1024)))} MB`;
}

export function getFileRevision(file: HfGgufFile): string | undefined {
  return /^https:\/\/huggingface\.co\/[^/]+\/[^/]+\/resolve\/([a-f0-9]{40})\//i.exec(file.download_url)?.[1]?.toLowerCase();
}

export function formatCount(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

export function getHardwareFit(
  sizeGb: number,
  budgetGb: number,
  locale: "en" | "es"
): { label: string; cls: "fit-good" | "fit-warn" | "fit-heavy" } {
  if (!Number.isFinite(budgetGb) || !Number.isFinite(sizeGb) || budgetGb <= 0 || sizeGb <= 0) {
    return { label: locale === "es" ? "Sin estimación" : "Not estimated", cls: "fit-warn" };
  }
  if (sizeGb <= budgetGb * 0.68) {
    return { label: locale === "es" ? "Probable ajuste" : "Likely fit", cls: "fit-good" };
  }
  if (sizeGb <= budgetGb * 0.95) {
    return { label: locale === "es" ? "Ajustado" : "Tight", cls: "fit-warn" };
  }
  return { label: locale === "es" ? "Pesado" : "Heavy", cls: "fit-heavy" };
}

export function getExecutionFit(sizeGb: number, budget: { host: number; gpu: number; gpuMeasured: boolean; sharedLikely: boolean; metalWorkingSet: number | null }, locale: "en" | "es") {
  const gpu = getHardwareFit(sizeGb, budget.gpu, locale);
  const host = getHardwareFit(sizeGb, budget.host, locale);
  if (gpu.cls === "fit-good" && budget.gpuMeasured) {
    return { ...gpu, label: locale === "es" ? "Pesos en VRAM libre" : "Weights fit free VRAM" };
  }
  if (host.cls === "fit-good") {
    if (budget.metalWorkingSet != null) {
      const metalFit = getHardwareFit(sizeGb, budget.metalWorkingSet, locale);
      if (metalFit.cls === "fit-good") {
        return { ...host, label: locale === "es" ? "Pesos dentro del umbral Metal" : "Weights within Metal guidance" };
      }
      return { cls: "fit-warn" as const, label: locale === "es" ? "Memoria Metal ajustada" : "Tight Metal memory" };
    }
    if (budget.sharedLikely) {
      return { ...host, label: locale === "es" ? "Pesos en RAM (GPU por verificar)" : "Weights fit RAM (GPU unverified)" };
    }
    return { ...host, label: locale === "es" ? "Pesos en RAM" : "Weights fit RAM" };
  }
  if (!budget.gpuMeasured && gpu.cls === "fit-good") {
    return { cls: "fit-warn" as const, label: locale === "es" ? "VRAM libre desconocida" : "Free VRAM unknown" };
  }
  return getHardwareFit(sizeGb, Math.max(budget.host, budget.gpu), locale);
}
