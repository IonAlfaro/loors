/** The local engine in use and whether a trigger is listening. */

import { useEffect, useMemo, useState } from "react";
import { invoke } from "../../lib/bridge";
import { type Locale, tr } from "../../translations/translate.ts";
import type { RuntimeBackendKind, RuntimeStatusSnapshot } from "../../types/graph";
import { useTriggerProblems } from "./useTriggerProblems";

export function useEngineSummary({
  locale,
  selectedBackend,
  settingsOpen,
  setBanner,
}: {
  locale: Locale;
  selectedBackend: RuntimeBackendKind;
  settingsOpen: boolean;
  setBanner: (text: string | null) => void;
}) {
  const [runtimeSnap, setRuntimeSnap] = useState<RuntimeStatusSnapshot | null>(null);
  const [triggerArmed, setTriggerArmed] = useState(false);
  useTriggerProblems(triggerArmed, (workflowName, reason) => setBanner(tr(locale, "The trigger of \"{workflowName}\" is not receiving anything: {reason}", { workflowName, reason })));

  useEffect(() => {
    invoke<RuntimeStatusSnapshot>("get_runtime_status")
      .then(setRuntimeSnap)
      .catch(() => {});
    invoke<{
      webhook_running: boolean;
      interval_running: boolean;
      telegram_running?: boolean;
      services?: Array<{ running: boolean }>;
    }>("get_trigger_status")
      .then((st) =>
        setTriggerArmed(
          Boolean(st.services?.some((service) => service.running) ||
            st.webhook_running || st.interval_running || st.telegram_running)
        )
      )
      .catch(() => {});
  }, [settingsOpen, selectedBackend]);

  const activeRuntimeInfo = useMemo(() => {
    const installed = runtimeSnap?.installed ?? [];
    if (installed.length === 0) return null;
    if (selectedBackend !== "auto") {
      return (
        installed.find((rt) => rt.backend === selectedBackend) ?? installed[0]
      );
    }
    // The backend says which one Auto picks (the recommended one for this hardware when installed).
    return installed.find((rt) => rt.backend === runtimeSnap?.auto_backend) ?? installed[0];
  }, [runtimeSnap, selectedBackend]);

  const activeRuntimeLabel = activeRuntimeInfo
    ? `llama.cpp ${activeRuntimeInfo.backend}`
    : `llama.cpp ${selectedBackend}`;

  return {
    runtimeSnap,
    setRuntimeSnap,
    triggerArmed,
    setTriggerArmed,
    activeRuntimeInfo,
    activeRuntimeLabel,
  };
}
