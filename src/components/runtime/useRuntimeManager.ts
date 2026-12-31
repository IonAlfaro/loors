/** The installed llama.cpp engines: status, updates, and installing, switching and removing them. */

import { useEffect, useState } from "react";
import { invoke, isTauriDesktop, listen } from "../../lib/bridge";
import { type Locale, tr } from "../../translations/translate.ts";
import type { HardwareProfile, RuntimeBackendKind, RuntimeDownloadEvent, RuntimeStatusSnapshot } from "../../types/graph";

export function useRuntimeManager({ open, locale }: { open: boolean; locale: Locale }) {
  const [hardware, setHardware] = useState<HardwareProfile | null>(null);
  const [status, setStatus] = useState<RuntimeStatusSnapshot | null>(null);
  const [updates, setUpdates] = useState<Partial<Record<RuntimeBackendKind, string>>>({});
  const [updateCheck, setUpdateCheck] = useState<"idle" | "checking" | "done" | "error">("idle");
  const [customPath, setCustomPath] = useState("");
  const [savingCustom, setSavingCustom] = useState(false);
  const [customNotice, setCustomNotice] = useState<string | null>(null);
  // The backend being installed, so only its button says it is downloading.
  const [installing, setInstalling] = useState<RuntimeBackendKind | null>(null);
  const downloading = installing !== null;
  const [progress, setProgress] = useState<RuntimeDownloadEvent | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [previewNote, setPreviewNote] = useState(false);
  const [versions, setVersions] = useState<{ backend: RuntimeBackendKind; version: string; binary_path: string; active: boolean }[]>([]);
  const [switching, setSwitching] = useState(false);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [checkNonce, setCheckNonce] = useState(0);
  const [reloadNote, setReloadNote] = useState<{ status: "reloading" | "loaded" | "failed"; model: string; message?: string | null } | null>(null);

  const refreshStatus = () => {
    invoke<typeof versions>("list_runtime_versions").then(setVersions).catch(() => {});
    invoke<RuntimeStatusSnapshot>("get_runtime_status")
      .then((snap) => {
        setStatus(snap);
        setCustomPath(snap.custom_binary_path ?? "");
      })
      .catch(() => {});
  };

  const handleSaveCustomRuntime = async (pathOverride?: string) => {
    const nextPath = (pathOverride ?? customPath).trim();
    setSavingCustom(true);
    setError(null);
    setCustomNotice(null);
    try {
      await invoke("set_custom_runtime_binary", { path: nextPath });
      setCustomPath(nextPath);
      refreshStatus();
      setCustomNotice(
        nextPath
          ? tr(locale, "Custom runtime saved")
          : tr(locale, "Reset to Loors-managed runtime")
      );
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    } finally {
      setSavingCustom(false);
    }
  };

  const handleBrowseCustomRuntime = async () => {
    try {
      const files = await invoke<string[]>("pick_files", { initialDir: null });
      if (files && files[0]) {
        setCustomPath(files[0]);
        await handleSaveCustomRuntime(files[0]);
      }
    } catch {
      // ignore
    }
  };

  useEffect(() => {
    if (!open) {
      setStatus(null);
      return;
    }
    let cancelled = false;
    setError(null);

    invoke<HardwareProfile>("detect_hardware")
      .then((profile) => {
        if (!cancelled) setHardware(profile);
      })
      .catch(() => {
        if (cancelled) return;
        // In a plain browser there is no engine to ask: that is a note, not a failure.
        if (!isTauriDesktop()) setPreviewNote(true);
        else setError(tr(locale, "Could not detect the hardware."));
      });

    refreshStatus();

    let unlisten: (() => void) | undefined;
    let unlistenReload: (() => void) | undefined;
    listen<RuntimeDownloadEvent>("loors://runtime-download", (ev) => {
      if (!cancelled) setProgress(ev.payload);
    })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {});
    listen<{ status: "reloading" | "loaded" | "failed"; model: string; message?: string | null }>("loors://runtime-reload", (ev) => {
      if (!cancelled) setReloadNote(ev.payload);
    })
      .then((fn) => {
        unlistenReload = fn;
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
      if (unlistenReload) unlistenReload();
    };
  // eslint-disable-next-line react-hooks/exhaustive-deps -- runs when the dialog opens; the status refresh and locale are read at that moment
  }, [open]);

  useEffect(() => {
    if (!open || !status?.installed.length) return;
    let cancelled = false;
    setUpdates({});
    setUpdateCheck("checking");
    invoke<Partial<Record<RuntimeBackendKind, string>>>("check_runtime_updates")
      .then((available) => {
        if (cancelled) return;
        setUpdates(available);
        setUpdateCheck("done");
      })
      .catch(() => {
        if (!cancelled) setUpdateCheck("error");
      });
    return () => { cancelled = true; };
  }, [open, status, locale, checkNonce]);

  const backends: RuntimeBackendKind[] = hardware?.available_backends ?? [
    "auto",
    "cuda",
    "vulkan",
    "cpu",
  ];

  const handleInstall = async (backend: RuntimeBackendKind) => {
    setInstalling(backend);
    setError(null);
    setProgress(null);
    setReloadNote(null);
    try {
      await invoke("install_runtime", { backend });
      refreshStatus();
      return true;
    } catch (err) {
      setError(typeof err === "string" ? err : (tr(locale, "Error installing llama.cpp")));
      return false;
    } finally {
      setInstalling(null);
    }
  };

  const handleUseVersion = async (backend: RuntimeBackendKind, version: string) => {
    setSwitching(true);
    setError(null);
    setReloadNote(null);
    try {
      await invoke("activate_runtime_version", { backend, version });
      refreshStatus();
    } catch (err) {
      setError(typeof err === "string" ? err : (tr(locale, "Error switching version")));
    } finally {
      setSwitching(false);
    }
  };

  const handleDeleteVersion = async (backend: RuntimeBackendKind, version: string) => {
    try {
      await invoke("delete_runtime_version", { backend, version });
      refreshStatus();
    } catch (err) {
      setError(typeof err === "string" ? err : (tr(locale, "Error removing the version")));
    }
  };

  const handleUninstall = async (backend: RuntimeBackendKind) => {
    try {
      await invoke("uninstall_runtime", { backend });
      refreshStatus();
    } catch (err) {
      setError(typeof err === "string" ? err : (tr(locale, "Error removing runtime")));
    }
  };

  return {
    status,
    hardware,
    backends,
    updates,
    handleInstall,
    error,
    previewNote,
    downloading,
    switching,
    updateCheck,
    setCheckNonce,
    reloadNote,
    versions,
    confirming,
    setConfirming,
    handleUninstall,
    handleUseVersion,
    handleDeleteVersion,
    installing,
    progress,
    customPath,
    setCustomPath,
    savingCustom,
    handleBrowseCustomRuntime,
    handleSaveCustomRuntime,
    customNotice,
  };
}

export type RuntimeManager = ReturnType<typeof useRuntimeManager>;
