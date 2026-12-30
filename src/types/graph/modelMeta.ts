/** Model metadata from a GGUF header, and what a model can do, guessed from its name. */


import { tr, type Locale } from "../../translations/translate.ts";
export interface ParsedGgufMeta {
  filename: string;
  baseName: string;
  family: string;
  params: string | null;
  quant: string;
  quantQuality: string;
  quantColor: "q-balanced" | "q-high" | "q-max" | "q-compact" | "q-vision" | "q-default";
  recommended: boolean;
  isMmproj: boolean;
  sourceLabel: string;
  sizeGb: number;
}

export function parseGgufMetadata(
  filenameOrPath: string,
  sizeBytes?: number,
  architecture?: string | null,
  isProjector?: boolean
): ParsedGgufMeta {
  const norm = filenameOrPath.replace(/\\/g, "/");
  const lowerPath = norm.toLowerCase();
  const filename = norm.split("/").pop() || norm;

  const sourceLabel =
    lowerPath.includes(".lmstudio") || lowerPath.includes("lm-studio")
      ? "LM Studio"
      : lowerPath.includes("/loors/") || lowerPath.includes("\\loors\\")
        ? "Loors"
        : norm.includes("/")
          ? "Local"
          : "Hugging Face";

  let stem = filename.replace(/\.gguf$/i, "");
  stem = stem.replace(/-\d{5}-of-\d{5}$/i, "");

  const isMmproj = isProjector ?? (architecture != null ? architecture === "clip" : /mmproj/i.test(stem));

  const quantRegex =
    /(?:^|[-._])((?:UD-)?(?:IQ[1-4]_[A-Z0-9_]+|Q[2-8](?:_[A-Z0-9]+)*|BF16|F16|FP16|F32|MXFP4(?:_MOE)?))$/i;
  let quant = isMmproj ? "MMPROJ" : "GGUF";
  const i1Match = stem.match(/\.(i1[-_](?:IQ|Q)[0-9A-Z_]+)$/i);
  if (i1Match) {
    quant = i1Match[1].toUpperCase();
    stem = stem.slice(0, i1Match.index);
  } else {
    const qm = stem.match(quantRegex);
    if (qm) {
      quant = qm[1].toUpperCase();
      stem = stem.slice(0, stem.length - qm[0].length);
    }
  }

  stem = stem.replace(/^[^_]+_gguf_/i, "");
  const orgPrefixMatch = stem.match(/^([a-z0-9-]+)_([A-Za-z].*)/);
  const cleanStem =
    orgPrefixMatch && !/^[0-9]/.test(orgPrefixMatch[1])
      ? orgPrefixMatch[2]
      : stem;

  const baseName = cleanStem.replace(/[-_.]+$/g, "") || filename;

  const lowName = baseName.toLowerCase();
  let family = "GGUF";
  if (isMmproj) family = "Vision / mmproj";
  else if (lowName.includes("qwen")) family = "Qwen";
  else if (lowName.includes("gemma")) family = "Gemma";
  else if (lowName.includes("deepseek")) family = "DeepSeek";
  else if (lowName.includes("llama") || lowName.includes("codellama")) family = "Llama";
  else if (lowName.includes("mistral") || lowName.includes("devstral") || lowName.includes("codestral")) family = "Mistral";
  else if (lowName.includes("phi")) family = "Phi";
  else if (lowName.includes("gpt-oss") || lowName.includes("glm")) family = lowName.includes("glm") ? "GLM" : "GPT-OSS";

  const paramsMatch = baseName.match(/(?:^|[-_.\s])(\d+(?:\.\d+)?[BM](?:-[A-Z]\d+B)?)(?:$|[-_.\s])/i);
  const params = paramsMatch ? paramsMatch[1].toUpperCase() : null;

  let quantQuality = "GGUF Quantization";
  let quantColor: ParsedGgufMeta["quantColor"] = "q-default";
  let recommended = false;

  const qUp = quant.toUpperCase();
  if (isMmproj) {
    quantQuality = "Vision Projector (VLM)";
    quantColor = "q-vision";
  } else if (
    qUp.includes("Q4_K_M") ||
    qUp.includes("Q4_K_XL") ||
    qUp.includes("IQ4_NL") ||
    qUp.includes("Q4_K_L")
  ) {
    quantQuality = "Balanced";
    quantColor = "q-balanced";
    recommended = true;
  } else if (qUp.includes("Q5") || qUp.includes("Q6")) {
    quantQuality = "High precision";
    quantColor = "q-high";
  } else if (qUp.includes("Q8") || qUp.includes("F16") || qUp.includes("BF16") || qUp.includes("F32")) {
    quantQuality = "Max fidelity";
    quantColor = "q-max";
  } else if (
    qUp.includes("Q2") ||
    qUp.includes("Q3") ||
    qUp.includes("IQ2") ||
    qUp.includes("IQ3") ||
    qUp.includes("Q4_0") ||
    qUp.includes("Q4_K_S") ||
    qUp.includes("IQ4_XS")
  ) {
    quantQuality = "Compact · Low VRAM";
    quantColor = "q-compact";
  }

  return {
    filename,
    baseName,
    family,
    params,
    quant,
    quantQuality,
    quantColor,
    recommended,
    isMmproj,
    sourceLabel,
    sizeGb: sizeBytes ? sizeBytes / (1024 * 1024 * 1024) : 0,
  };
}


export interface ModelModalityCaps {
  text: boolean;
  vision: boolean;
  thinking: boolean;
  tools: boolean;
}

export function detectModelModalities(
  nameOrPath: string,
  hasMmproj = false
): ModelModalityCaps {
  const n = (nameOrPath.split(/[\\/]/).pop() ?? nameOrPath).toLowerCase();
  const isMmproj = n.includes("mmproj");
  const vision =
    hasMmproj ||
    isMmproj ||
    /(?:^|[-_.\s])(vl|vlm|vision|llava|pixtral|internvl|minicpm-v|paligemma|molmo|qwen2\.?5-vl|qwen3-vl|qwen3\.?[5-9]|gemma-?[34]|inkling|gpt-4o|gpt-5|claude-3|claude-4|gemini-[23])/.test(
      n
    );
  const thinking = detectModelReasoningCaps(nameOrPath).supported || /inkling|gemma-?4|glm-?4\.[56]/.test(n);
  const tools = !isMmproj;
  return {
    text: !isMmproj,
    vision,
    thinking: !isMmproj && thinking,
    tools,
  };
}

export interface ModelReasoningCaps {
  supported: boolean;
  allowOff: boolean;
  hint: string;
}

export function detectModelReasoningCaps(modelPath: string, locale: Locale = "es"): ModelReasoningCaps {
  const name = (modelPath.split(/[\\/]/).pop() ?? modelPath).toLowerCase();
  if (!name.trim()) {
    return { supported: false, allowOff: false, hint: "" };
  }
  if (name.includes("gpt-oss") || /(^|[:/])o[134](-|$)/.test(name)) {
    return {
      supported: true,
      allowOff: false,
      hint: tr(locale, "Native low, medium, and high levels"),
    };
  }
  if (
    /claude-(3-7|sonnet-4|opus-4|4|[a-z]+-?[5-9])|gpt-?5|grok-?[34]|gemini-(2\.5|[3-9])|qwen[._ -]?[34]|qwq|deepseek[._ -]?(r1|v3\.1|v3\.2)|r1[._ -]?distill|glm[._ -]?(4\.[5-9]|z1|5)|thinking|reasoner|magistral|cogito|nemotron|seed-oss|kimi-k2|minimax-m1|phi-4-reasoning/.test(
      name
    )
  ) {
    return {
      supported: true,
      allowOff: true,
      hint: tr(locale, "Reasoning with a token budget"),
    };
  }
  return {
    supported: false,
    allowOff: false,
    hint: tr(locale, "Reasoning support not detected for this model"),
  };
}
