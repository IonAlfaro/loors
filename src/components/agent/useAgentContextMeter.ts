import type { MutableRefObject } from "react";
import { sharedContextPool } from "./contextPool";
import {
  isCloudModelPath,
  isLocalApiModelPath,
  type AgentChatEvent,
  type AgentSession,
  type ModelTuningProfile,
} from "../../types/graph";

interface ContextMeterInput {
  session: AgentSession;
  contextUsage: Record<string, Extract<AgentChatEvent, { type: "context_usage" }>>;
  contextProfile: { modelPath: string; profile: ModelTuningProfile } | null;
  isCurrentRunning: boolean;
  runningSessionIds: string[];
  compactDraft: { key: string; tokens: number } | null;
  setCompactDraft: (draft: { key: string; tokens: number } | null) => void;
  sessionRef: MutableRefObject<AgentSession>;
  runningTurns: MutableRefObject<Map<string, AgentSession>>;
  persistSession: (next: AgentSession) => Promise<boolean>;
  locale: string;
}

/** What the context meter shows: tokens used, the compaction threshold and the wording around them. */
export function useAgentContextMeter({
  session,
  contextUsage,
  contextProfile,
  isCurrentRunning,
  runningSessionIds,
  compactDraft,
  setCompactDraft,
  sessionRef,
  runningTurns,
  persistSession,
  locale,
}: ContextMeterInput) {
  const lastUsage = contextUsage[session.id];
  const usage = lastUsage?.model_path === session.modelPath ? lastUsage : null;
  const profile = contextProfile?.modelPath === session.modelPath ? contextProfile.profile : null;
  const localApiModel = isLocalApiModelPath(session.modelPath);
  const cloudContext = isCloudModelPath(session.modelPath) && !localApiModel;
  const effectiveMaxTokens = (isCurrentRunning ? usage?.max_tokens : undefined)
    ?? (profile?.effectiveContextSize ?? usage?.max_tokens ?? 0);
  const modelDefaultCompact = profile?.compactAtTokens ?? 0;
  const inheritedCompact = !session.compactAtTokens;
  const configuredCompactTokens = Math.min(
    effectiveMaxTokens,
    session.compactAtTokens || modelDefaultCompact || Math.round(effectiveMaxTokens * 0.75),
  );
  const effectiveCompactTokens = (isCurrentRunning ? usage?.compact_at_tokens : undefined)
    ?? configuredCompactTokens;
  const compactKey = `${session.id}:${session.modelPath}`;
  const shownCompactTokens = !isCurrentRunning && compactDraft?.key === compactKey
    ? compactDraft.tokens : effectiveCompactTokens;
  const compactPct = effectiveMaxTokens ? (shownCompactTokens / effectiveMaxTokens) * 100 : 0;
  const commitCompactThreshold = (tokens: number) => {
    setCompactDraft(null);
    const current = sessionRef.current;
    if (current.id !== session.id || current.modelPath !== session.modelPath ||
      runningTurns.current.has(current.id) || !Number.isFinite(tokens) || tokens === effectiveCompactTokens) return;
    void persistSession({ ...current, compactAtTokens: tokens });
  };
  const usedPct = effectiveMaxTokens && usage ? (usage.used_tokens / effectiveMaxTokens) * 100 : 0;
  const pool = sharedContextPool(contextUsage, runningSessionIds, session.modelPath, !cloudContext && !localApiModel);
  const poolChats = pool.chats;
  const poolUsedTokens = pool.usedTokens;
  const poolPct = effectiveMaxTokens ? (poolUsedTokens / effectiveMaxTokens) * 100 : 0;
  const formatTokens = (tokens: number) => tokens.toLocaleString(locale);
  const contextLabel = locale === "es" ? "Contexto" : "Context";
  const contextLevel = usedPct >= 90 ? "high" : usedPct >= compactPct && compactPct > 0 ? "warn" : "ok";
  const contextHint = cloudContext
    ? (locale === "es" ? "Entrada estimada. Configura la ventana del modelo en Ajustes de inferencia." : "Estimated input. Set the model context window in Inference settings.")
    : (locale === "es" ? "Entrada estimada de la última solicitud. Puedes ajustar el contexto en las opciones del modelo." : "Estimated input for the latest request. You can adjust the context in model settings.");
  const compactTokens = (tokens: number) => tokens >= 1000 ? `${(tokens / 1000).toFixed(tokens >= 100000 ? 0 : 1)}k` : String(tokens);
  const compactLabel = locale === "es" ? "Umbral de compactación" : "Compaction threshold";
  return {
    lastUsage,
    usage,
    profile,
    localApiModel,
    cloudContext,
    effectiveMaxTokens,
    modelDefaultCompact,
    inheritedCompact,
    configuredCompactTokens,
    effectiveCompactTokens,
    compactKey,
    shownCompactTokens,
    compactPct,
    commitCompactThreshold,
    usedPct,
    poolChats,
    poolUsedTokens,
    poolPct,
    formatTokens,
    contextLabel,
    contextLevel,
    contextHint,
    compactTokens,
    compactLabel,
  };
}
