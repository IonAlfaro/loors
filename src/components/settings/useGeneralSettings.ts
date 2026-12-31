/** Settings kept outside the interface: notifications, command isolation and saved conversations. */

import { useEffect, useState } from "react";
import { invoke } from "../../lib/bridge";
import { type Locale, tr } from "../../translations/translate.ts";

export type ShellIsolation = "sandbox" | "host" | "strict";

interface TransferSummary {
  transferred: number;
  skipped: number;
  failed: number;
}

interface ShellIsolationState {
  mode: ShellIsolation;
  platform: string;
  overridden: boolean;
  isolatedToolsRequired?: boolean;
}

interface NotificationPrefs {
  enabled: boolean;
  onlyWhenUnfocused: boolean;
  gates: boolean;
  agentRequests: boolean;
  runs: boolean;
  agentTurns: boolean;
  language: string;
}

export function useGeneralSettings({ open, onNotice, locale }: { open: boolean; onNotice: (msg: string) => void; locale: Locale }) {
  const [shell, setShell] = useState<ShellIsolationState | null>(null);
  const [transferBusy, setTransferBusy] = useState(false);
  const [notif, setNotif] = useState<NotificationPrefs | null>(null);

  useEffect(() => {
    if (!open) return;
    invoke<NotificationPrefs>("get_notification_prefs").then(setNotif).catch(() => setNotif(null));
  }, [open]);

  const updateNotif = (patch: Partial<NotificationPrefs>) => {
    if (!notif) return;
    const next = { ...notif, ...patch, language: locale };
    setNotif(next);
    invoke("set_notification_prefs", { prefs: next }).catch((err) => onNotice?.(String(err)));
  };

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    invoke<ShellIsolationState>("get_shell_isolation")
      .then((state) => { if (!cancelled) setShell(state); })
      .catch(() => { if (!cancelled) setShell(null); });
    return () => { cancelled = true; };
  }, [open]);

  const exportConversations = async () => {
    setTransferBusy(true);
    try {
      const result = await invoke<{ summary: TransferSummary; path: string } | null>("export_agent_sessions");
      if (!result) return;
      const { transferred, failed } = result.summary;
      const values = { transferred, path: result.path, failed };
      onNotice(failed
        ? tr(locale, "{transferred} conversations exported to {path} ({failed} could not be read).", values)
        : tr(locale, "{transferred} conversations exported to {path}.", values));
    } catch (err) {
      onNotice(String(err));
    } finally {
      setTransferBusy(false);
    }
  };

  const importConversations = async () => {
    setTransferBusy(true);
    try {
      const summary = await invoke<TransferSummary | null>("import_agent_sessions");
      if (!summary) return;
      window.dispatchEvent(new Event("loors:sessions-changed"));
      const parts = [tr(locale, "{transferred} conversations imported", { transferred: summary.transferred })];
      if (summary.skipped) parts.push(tr(locale, "{skipped} already present", { skipped: summary.skipped }));
      if (summary.failed) parts.push(tr(locale, "{failed} failed", { failed: summary.failed }));
      onNotice(parts.join(", ") + ".");
    } catch (err) {
      onNotice(String(err));
    } finally {
      setTransferBusy(false);
    }
  };

  const changeShellIsolation = (mode: ShellIsolation) => {
    if (!shell || shell.mode === mode) return;
    const previous = shell;
    setShell({ ...shell, mode });
    invoke("set_shell_isolation", { mode }).catch((err) => {
      setShell(previous);
      onNotice(String(err));
    });
  };

  return {
    shell,
    notif,
    updateNotif,
    transferBusy,
    exportConversations,
    importConversations,
    changeShellIsolation,
  };
}

export type GeneralSettingsState = ReturnType<typeof useGeneralSettings>;
