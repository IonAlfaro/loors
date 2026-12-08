/** One request's context usage, as the engine reports it. */
export interface PoolUsage { model_path: string; used_tokens: number }

/**
 * Conversations that generate at the same time on the same local model draw from one context
 * window, so a chat's own bar understates how full the window is. This sums what the chats
 * running right now are sending. Cloud and API models have no shared local window.
 */
export function sharedContextPool(
  usage: Record<string, PoolUsage>,
  runningSessionIds: string[],
  modelPath: string,
  hasSharedWindow: boolean,
): { chats: number; usedTokens: number } {
  if (!hasSharedWindow) return { chats: 0, usedTokens: 0 };
  const sharing = runningSessionIds.filter((id) => usage[id]?.model_path === modelPath);
  return { chats: sharing.length, usedTokens: sharing.reduce((sum, id) => sum + usage[id].used_tokens, 0) };
}
