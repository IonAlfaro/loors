/** The first steps: whether llama.cpp is installed, and installing it with one click. */

import { useCallback, useEffect, useState } from "react";
import { invoke, listen } from "../../../lib/bridge";
import { tr } from "../../../translations/translate.ts";
import { type HardwareProfile, type RuntimeBackendKind, type RuntimeDownloadEvent, type RuntimeStatusSnapshot } from "../../../types/graph";
import type { AgentWorkspaceCore } from "./workspaceCore";

export function useAgentSetup(prev: AgentWorkspaceCore) {
  const {
    locale,
    selectedBackend,
    setSelectedBackend,
    modelPickerOpen,
    setError,
    autoInstallingRt,
    setAutoInstallingRt,
    setRtInstallProgress,
  } = prev;
  const [installedBackends, setInstalledBackends] = useState<RuntimeBackendKind[]>([]);
  /** What "Auto" runs on, as the backend picks it. */
  const [autoBackend, setAutoBackend] = useState<RuntimeBackendKind | null>(null);
  const [setupChecked, setSetupChecked] = useState(false);
  const [onboardingDismissed, setOnboardingDismissed] = useState<boolean>(() => {
    try {
      return localStorage.getItem("loors_onboarding_dismissed") === "1";
    } catch {
      return false;
    }
  });

  const handleAutoInstallRuntime = useCallback(async () => {
    if (autoInstallingRt) return;
    setAutoInstallingRt(true);
    setRtInstallProgress(null);
    let unlisten: (() => void) | undefined;
    try {
      unlisten = await listen<RuntimeDownloadEvent>("loors://runtime-download", (ev) => {
        setRtInstallProgress(ev.payload);
      });
      const hw = await invoke<HardwareProfile>("detect_hardware");
      const targetBackend = hw.recommended_backend || "cpu";
      await invoke("install_runtime", { backend: targetBackend });
      const snap = await invoke<RuntimeStatusSnapshot>("get_runtime_status");
      setInstalledBackends((snap.installed ?? []).map((r) => r.backend));
      setAutoBackend(snap.auto_backend ?? null);
      setSelectedBackend(targetBackend);
    } catch (err) {
      setError(
        typeof err === "string"
          ? err
           : (tr(locale, "Could not install llama.cpp automatically."))
      );
    } finally {
      if (unlisten) unlisten();
      setAutoInstallingRt(false);
    }
  }, [autoInstallingRt, setSelectedBackend, locale, setAutoInstallingRt, setError, setRtInstallProgress]);

  const dismissOnboarding = () => {
    setOnboardingDismissed(true);
    try {
      localStorage.setItem("loors_onboarding_dismissed", "1");
    } catch {
      // ignore
    }
  };
  useEffect(() => {
    invoke<RuntimeStatusSnapshot>("get_runtime_status")
      .then((snap) => {
        const inst = snap.installed ?? [];
        setInstalledBackends(inst.map((r) => r.backend));
        setAutoBackend(snap.auto_backend ?? null);
        setSetupChecked(true);
      })
      .catch(() => {
        setSetupChecked(true);
      });
  }, [selectedBackend, modelPickerOpen]);

  return {
    handleAutoInstallRuntime,
    installedBackends,
    autoBackend,
    setupChecked,
    onboardingDismissed,
    dismissOnboarding,
  };
}

export type AgentWorkspaceSetup = ReturnType<typeof useAgentSetup>;
