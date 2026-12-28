import { useEffect, useRef } from "react";
import { invoke } from "../../lib/bridge";

interface TriggerService {
  id: string;
  workflowName: string;
  running: boolean;
  /** Why it is not receiving anything (a refused password, a server that is down). */
  lastError?: string | null;
}

/** While a trigger is on, tells once about each one that has stopped receiving messages, and why. */
export function useTriggerProblems(armed: boolean, report: (workflowName: string, reason: string) => void) {
  const latest = useRef(report);
  useEffect(() => { latest.current = report; }, [report]);
  useEffect(() => {
    if (!armed) return;
    let cancelled = false;
    const told = new Map<string, string>();
    const check = async () => {
      const status = await invoke<{ services?: TriggerService[] }>("get_trigger_status").catch(() => null);
      if (cancelled || !status) return;
      for (const service of status.services ?? []) {
        if (!service.running || !service.lastError) told.delete(service.id);
        else if (told.get(service.id) !== service.lastError) {
          told.set(service.id, service.lastError);
          latest.current(service.workflowName, service.lastError);
        }
      }
    };
    void check();
    const timer = window.setInterval(() => void check(), 15000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [armed]);
}
