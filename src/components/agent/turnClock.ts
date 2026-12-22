/** When each session's turn started and how long its last one took, also while another chat is open. */
const started = new Map<string, number>();
const lasted = new Map<string, number>();

export function startTurnClock(sessionId: string) {
  started.set(sessionId, Date.now());
  lasted.delete(sessionId);
}

export function stopTurnClock(sessionId: string) {
  const since = started.get(sessionId);
  if (since !== undefined) lasted.set(sessionId, Date.now() - since);
  started.delete(sessionId);
}

export const turnStartedAt = (sessionId: string) => started.get(sessionId);
export const lastTurnMs = (sessionId: string) => lasted.get(sessionId);
