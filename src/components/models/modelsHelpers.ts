/** Types, provider details and formatting used by the model library. */

import {  } from "../ModalBackdrop";
import {  } from "lucide-react";
import { type DxgiMemoryBudget } from "../../types/graph";
import { tr, type Locale, type Text } from "../../translations/translate.ts";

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
  { badge: string; color: string; bg: string; desc: Text; address?: string; keyUrl?: string }
> = {
  openai: {
    badge: "OA",
    color: "var(--success)",
    bg: "color-mix(in srgb, var(--success) 14%, transparent)",
    desc: "OpenAI API, paid per use with your key",
    keyUrl: "https://platform.openai.com/api-keys",
  },
  chatgpt: {
    badge: "GP",
    color: "var(--success)",
    bg: "color-mix(in srgb, var(--success) 14%, transparent)",
    desc: "Your ChatGPT Plus or Pro plan, no API key",
  },
  anthropic: {
    badge: "AN",
    color: "var(--warning)",
    bg: "color-mix(in srgb, var(--warning) 14%, transparent)",
    desc: "Claude Sonnet, Opus & Haiku",
    keyUrl: "https://console.anthropic.com/settings/keys",
  },
  gemini: {
    badge: "GM",
    color: "var(--info)",
    bg: "color-mix(in srgb, var(--info) 14%, transparent)",
    desc: "Gemini models through Google AI Studio",
    keyUrl: "https://aistudio.google.com/apikey",
  },
  github: {
    badge: "GH",
    color: "var(--text)",
    bg: "color-mix(in srgb, var(--overlay) 9%, transparent)",
    desc: "GitHub Models with a personal access token",
    keyUrl: "https://github.com/settings/tokens",
  },
  openrouter: {
    badge: "OR",
    color: "var(--accent-fg)",
    bg: "color-mix(in srgb, var(--accent) 16%, transparent)",
    desc: "Unified gateway for 200+ cloud models",
    keyUrl: "https://openrouter.ai/keys",
  },
  opencode: {
    badge: "OC",
    color: "var(--info)",
    bg: "color-mix(in srgb, var(--info) 16%, transparent)",
    desc: "OpenCode Zen curated models API",
    keyUrl: "https://opencode.ai/auth",
  },
  deepseek: {
    badge: "DS",
    color: "#4d6bfe",
    bg: "color-mix(in srgb, #4d6bfe 16%, transparent)",
    desc: "DeepSeek V3 & R1 reasoning models",
    keyUrl: "https://platform.deepseek.com/api_keys",
  },
  qwen: {
    badge: "QW",
    color: "#615ced",
    bg: "color-mix(in srgb, #615ced 16%, transparent)",
    desc: "Qwen models via Alibaba Cloud Model Studio (international)",
    keyUrl: "https://www.alibabacloud.com/help/en/model-studio/get-api-key",
  },
  mistral: {
    badge: "MI",
    color: "#fa520f",
    bg: "color-mix(in srgb, #fa520f 16%, transparent)",
    desc: "Mistral Large, Medium, Codestral & open models",
    keyUrl: "https://console.mistral.ai/api-keys",
  },
  xai: {
    badge: "XA",
    color: "var(--text)",
    bg: "color-mix(in srgb, var(--overlay) 9%, transparent)",
    desc: "Grok models from xAI",
    keyUrl: "https://console.x.ai",
  },
  groq: {
    badge: "GQ",
    color: "#f55036",
    bg: "color-mix(in srgb, #f55036 16%, transparent)",
    desc: "Very fast inference for open models",
    keyUrl: "https://console.groq.com/keys",
  },
  moonshot: {
    badge: "KM",
    color: "var(--text)",
    bg: "color-mix(in srgb, var(--overlay) 9%, transparent)",
    desc: "Kimi models from Moonshot AI",
    keyUrl: "https://platform.moonshot.ai/console/api-keys",
  },
  zai: {
    badge: "ZA",
    color: "#3d7cf4",
    bg: "color-mix(in srgb, #3d7cf4 16%, transparent)",
    desc: "GLM models from Z.ai (Zhipu)",
    keyUrl: "https://z.ai/manage-apikey/apikey-list",
  },
  together: {
    badge: "TG",
    color: "#0f6fff",
    bg: "color-mix(in srgb, #0f6fff 16%, transparent)",
    desc: "Hosted open models: Llama, Qwen, DeepSeek and more",
    keyUrl: "https://api.together.ai/settings/api-keys",
  },
  fireworks: {
    badge: "FW",
    color: "#a855f7",
    bg: "color-mix(in srgb, #a855f7 16%, transparent)",
    desc: "Fast hosted open models",
    keyUrl: "https://fireworks.ai/account/api-keys",
  },
  cerebras: {
    badge: "CB",
    color: "#f15a29",
    bg: "color-mix(in srgb, #f15a29 16%, transparent)",
    desc: "Wafer-scale inference for open models",
    keyUrl: "https://cloud.cerebras.ai",
  },
  lmstudio: {
    badge: "LM",
    color: "var(--accent-fg)",
    bg: "color-mix(in srgb, var(--accent) 14%, transparent)",
    desc: "Models served by LM Studio on this computer",
  },
  ollama: {
    badge: "OL",
    color: "var(--info)",
    bg: "color-mix(in srgb, var(--info) 14%, transparent)",
    desc: "Models served by Ollama on this computer",
  },
};

export type HfSortMode = "trendingScore" | "downloads" | "likes" | "lastModified";

export const HF_SORT_OPTIONS: { id: HfSortMode; label: Text }[] = [
  { id: "trendingScore", label: "Trending" },
  { id: "downloads", label: "Most Downloaded" },
  { id: "likes", label: "Most Liked" },
  { id: "lastModified", label: "Most Recent" },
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
  locale: Locale
): { label: string; cls: "fit-good" | "fit-warn" | "fit-heavy" } {
  if (!Number.isFinite(budgetGb) || !Number.isFinite(sizeGb) || budgetGb <= 0 || sizeGb <= 0) {
    return { label: tr(locale, "Not estimated"), cls: "fit-warn" };
  }
  if (sizeGb <= budgetGb * 0.68) {
    return { label: tr(locale, "Likely fit"), cls: "fit-good" };
  }
  if (sizeGb <= budgetGb * 0.95) {
    return { label: tr(locale, "Tight"), cls: "fit-warn" };
  }
  return { label: tr(locale, "Heavy"), cls: "fit-heavy" };
}

export function getExecutionFit(sizeGb: number, budget: { host: number; gpu: number; gpuMeasured: boolean; sharedLikely: boolean; metalWorkingSet: number | null }, locale: Locale) {
  const gpu = getHardwareFit(sizeGb, budget.gpu, locale);
  const host = getHardwareFit(sizeGb, budget.host, locale);
  if (gpu.cls === "fit-good" && budget.gpuMeasured) {
    return { ...gpu, label: tr(locale, "Weights fit free VRAM") };
  }
  if (host.cls === "fit-good") {
    if (budget.metalWorkingSet != null) {
      const metalFit = getHardwareFit(sizeGb, budget.metalWorkingSet, locale);
      if (metalFit.cls === "fit-good") {
        return { ...host, label: tr(locale, "Weights within Metal guidance") };
      }
      return { cls: "fit-warn" as const, label: tr(locale, "Tight Metal memory") };
    }
    if (budget.sharedLikely) {
      return { ...host, label: tr(locale, "Weights fit RAM (GPU unverified)") };
    }
    return { ...host, label: tr(locale, "Weights fit RAM") };
  }
  if (!budget.gpuMeasured && gpu.cls === "fit-good") {
    return { cls: "fit-warn" as const, label: tr(locale, "Free VRAM unknown") };
  }
  return getHardwareFit(sizeGb, Math.max(budget.host, budget.gpu), locale);
}
