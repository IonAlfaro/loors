import { parseGgufMetadata } from "./modelMeta.ts";
import type { LogStreamKind } from "./events.ts";

export function isLocalProjector(file: LocalModelFile): boolean {
  return file.is_projector ?? parseGgufMetadata(file.path, undefined, file.architecture).isMmproj;
}

/** The model behind dictation: it turns audio into text and cannot hold a chat. */
export function isSpeechModel(nameOrPath: string): boolean {
  return /qwen3-asr[^\\/]*$/i.test(nameOrPath);
}

/** A file that serves a model or a feature and is never offered as a model to talk to. */
export function isAuxiliaryModel(file: LocalModelFile): boolean {
  return isLocalProjector(file) || isSpeechModel(file.path);
}

export interface LocalModelFile {
  name: string;
  path: string;
  size_mb: number;
  architecture?: string | null;
  is_projector?: boolean;
}

export interface ModelDownloadEvent {
  repo_id: string;
  filename: string;
  downloaded_bytes: number;
  total_bytes: number | null;
  percent: number | null;
  speed_bps?: number | null;
  saved_path?: string | null;
  stage: "starting" | "downloading" | "paused" | "interrupted" | "done" | "error" | "cancelled" | string;
  message: string;
}

/** A download that still owns its partial file and can be paused, resumed or cancelled. */
export function isDownloadInFlight(stage: string): boolean {
  return stage === "starting" || stage === "downloading" || stage === "paused";
}

export interface ModelDownloadItem extends ModelDownloadEvent {
  key: string;
  updatedAt: number;
}

export interface SkillSummary {
  name: string;
  description: string;
  path: string;
  source: string;
}

export interface McpToolInfo {
  name: string;
  description: string;
}

export interface CustomFieldDef {
  key: string;
  label: string;
  fieldType: "text" | "textarea" | "number";
  defaultValue: string;
}

export interface CustomNodeDef {
  id: string;
  label: string;
  category: string;
  accent: string;
  description: string;
  runner: "shell" | "prompt" | "http";
  commandTemplate: string;
  promptTemplate: string;
  httpMethod: string;
  httpUrl: string;
  httpHeaders: string;
  httpBody: string;
  branchOnExit: boolean;
  fields: CustomFieldDef[];
}

export interface RunLogEntry {
  id: string;
  timestamp: string;
  nodeId: string;
  nodeTitle: string;
  iteration: number;
  stream: LogStreamKind;
  text: string;
}

export type AppMode = "agent" | "harness";

export type PermissionMode = "read_only" | "ask" | "auto_review" | "full_auto";

export type ReasoningEffort = "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max";

export interface CloudProviderConfig {
  id: string;
  name: string;
  kind: "openai_compat" | "anthropic" | string;
  baseUrl: string;
  apiKey: string;
  models: string[];
  enabled: boolean;
}

export function isCloudModelPath(modelPath: string): boolean {
  return modelPath.trim().startsWith("cloud::");
}

export function parseCloudModelPath(
  modelPath: string
): { providerId: string; modelId: string } | null {
  if (!isCloudModelPath(modelPath)) return null;
  const parts = modelPath.trim().split("::");
  if (parts.length < 3) return null;
  const providerId = parts[1].trim();
  const modelId = parts.slice(2).join("::").trim();
  if (!providerId || !modelId) return null;
  return { providerId, modelId };
}

export function isLocalApiModelPath(modelPath: string): boolean {
  const providerId = parseCloudModelPath(modelPath)?.providerId;
  return providerId === "ollama" || providerId === "lmstudio";
}

/** Remote cloud models (not local Ollama / LM Studio) set anywhere in a graph's node configs. */
export function remoteCloudModelsInNodes(
  nodes: ReadonlyArray<{ data?: { config?: Record<string, unknown> } }>
): string[] {
  const found = new Set<string>();
  for (const node of nodes) {
    for (const value of Object.values(node.data?.config ?? {})) {
      if (typeof value !== "string") continue;
      const path = value.trim();
      if (parseCloudModelPath(path) && !isLocalApiModelPath(path)) found.add(path);
    }
  }
  return [...found];
}

export interface ModelTuningProfile {
  agentParallelism?: number;
  contextSize: number;
  compactAtTokens?: number;
  cacheTypeK: string;
  cacheTypeV: string;
  flashAttn: boolean;
  gpuLayers: number;
  batchSize: number;
  ubatchSize: number;
  threads: number;
  mlock: boolean;
  noMmap: boolean;
  disableMtp?: boolean;
  gpuMarginMb?: number;
  extraArgs: string;
  temperature: number;
  topP: number;
  minP: number;
  repeatPenalty: number;
  maxTokens: number;
  seed: number;
  mmprojPath: string;
  effectiveContextSize?: number;
  autoContextSize?: number;
}
