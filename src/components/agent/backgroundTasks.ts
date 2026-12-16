import { useEffect, useRef, useState } from "react";
import { invoke } from "../../lib/bridge";

/** Start of the message that tells the agent a background task ended (`bg_tasks.rs`). */
export const BG_NOTICE_MARKER = "[Background task finished]";
/** Turns that finished tasks may start in a row without a message from the user. */
export const MAX_BG_WAKE_UPS = 10;

export interface BgTask {
  id: string;
  command: string;
  running: boolean;
  exitCode: number | null;
  elapsedSecs: number;
  output: string;
}

interface BgNotice {
  sessionId: string;
  message: string;
}

/**
 * Hands finished-task notices to `deliver`, and returns how many tasks of the open session
 * are running. Only that number is state, so polling does not redraw the workspace.
 */
export function useBackgroundTasks(sessionId: string, deliver: (sessionId: string, message: string) => Promise<void>) {
  const [running, setRunning] = useState(0);
  const deliverRef = useRef(deliver);
  deliverRef.current = deliver;

  useEffect(() => {
    let stopped = false;
    let timer: number | undefined;
    const tick = async () => {
      try {
        const notices = await invoke<BgNotice[]>("take_bg_notices");
        const bySession = new Map<string, string[]>();
        for (const notice of Array.isArray(notices) ? notices : []) {
          bySession.set(notice.sessionId, [...(bySession.get(notice.sessionId) ?? []), notice.message]);
        }
        // Not awaited: a delivery lasts as long as the turn it starts.
        for (const [id, messages] of bySession) void deliverRef.current(id, messages.join("\n\n"));
        const tasks = await invoke<BgTask[]>("list_bg_tasks", { sessionId });
        if (!stopped) setRunning(Array.isArray(tasks) ? tasks.filter((task) => task.running).length : 0);
      } catch {
        // No backend (or it is restarting): try again on the next tick.
      }
      if (!stopped) timer = window.setTimeout(tick, 1500);
    };
    void tick();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [sessionId]);

  return running;
}
