// Provider logos from @lobehub/icons-static-svg (MIT). Vite turns each import
// into an asset URL, so only the icons listed here end up in the bundle.
// "mono" icons are single-colour (fill="currentColor"); they are drawn as a CSS
// mask so they follow the theme's text colour. "color" icons keep their brand
// colours and render as a plain image.
import openai from "@lobehub/icons-static-svg/icons/openai.svg?url";
import anthropic from "@lobehub/icons-static-svg/icons/anthropic.svg?url";
import gemini from "@lobehub/icons-static-svg/icons/gemini-color.svg?url";
import github from "@lobehub/icons-static-svg/icons/github.svg?url";
import openrouter from "@lobehub/icons-static-svg/icons/openrouter.svg?url";
import opencode from "@lobehub/icons-static-svg/icons/opencode.svg?url";
import deepseek from "@lobehub/icons-static-svg/icons/deepseek-color.svg?url";
import qwen from "@lobehub/icons-static-svg/icons/qwen-color.svg?url";
import mistral from "@lobehub/icons-static-svg/icons/mistral-color.svg?url";
import xai from "@lobehub/icons-static-svg/icons/xai.svg?url";
import groq from "@lobehub/icons-static-svg/icons/groq.svg?url";
import kimi from "@lobehub/icons-static-svg/icons/kimi-color.svg?url";
import zai from "@lobehub/icons-static-svg/icons/zai.svg?url";
import together from "@lobehub/icons-static-svg/icons/together-color.svg?url";
import fireworks from "@lobehub/icons-static-svg/icons/fireworks-color.svg?url";
import cerebras from "@lobehub/icons-static-svg/icons/cerebras-color.svg?url";
import lmstudio from "@lobehub/icons-static-svg/icons/lmstudio.svg?url";
import ollama from "@lobehub/icons-static-svg/icons/ollama.svg?url";

export interface ProviderLogo {
  src: string;
  mode: "mono" | "color";
}

export const PROVIDER_LOGOS: Record<string, ProviderLogo> = {
  openai: { src: openai, mode: "mono" },
  chatgpt: { src: openai, mode: "mono" },
  anthropic: { src: anthropic, mode: "mono" },
  gemini: { src: gemini, mode: "color" },
  github: { src: github, mode: "mono" },
  openrouter: { src: openrouter, mode: "mono" },
  opencode: { src: opencode, mode: "mono" },
  deepseek: { src: deepseek, mode: "color" },
  qwen: { src: qwen, mode: "color" },
  mistral: { src: mistral, mode: "color" },
  xai: { src: xai, mode: "mono" },
  groq: { src: groq, mode: "mono" },
  moonshot: { src: kimi, mode: "color" },
  zai: { src: zai, mode: "mono" },
  together: { src: together, mode: "color" },
  fireworks: { src: fireworks, mode: "color" },
  cerebras: { src: cerebras, mode: "color" },
  lmstudio: { src: lmstudio, mode: "mono" },
  ollama: { src: ollama, mode: "mono" },
};
