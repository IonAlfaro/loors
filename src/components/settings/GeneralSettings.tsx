/** The first settings tab: appearance, notifications, history, commands and shortcuts. */

import {
  Download,
  Upload,
} from "lucide-react";
import { isTauriDesktop } from "../../lib/bridge";
import { useGraphStore } from "../../store/useGraphStore";
import { type Locale, tr } from "../../translations/translate.ts";
import { WebFetchSettings } from "../WebFetchSettings";
import { type GeneralSettingsState } from "./useGeneralSettings";
import { ShellIsolationSettings } from "./ShellIsolationSettings";
import { AppearanceSettings } from "./AppearanceSettings";

export function GeneralSettings({
  general,
  onNotice,
  locale,
  setLocale,
}: {
  general: GeneralSettingsState;
  onNotice: (msg: string) => void;
  locale: Locale;
  setLocale: (locale: Locale) => void;
}) {
  const {
    shell,
    notif,
    updateNotif,
    transferBusy,
    exportConversations,
    importConversations,
    changeShellIsolation,
  } = general;
  const autoSaveHarnesses = useGraphStore((s) => s.autoSaveHarnesses);
  const setAutoSaveHarnesses = useGraphStore((s) => s.setAutoSaveHarnesses);
  return (
    <div className="settings-section-stack">
      <AppearanceSettings locale={locale} setLocale={setLocale} />

      <div className="settings-group">
        <label className="settings-toggle-row">
          <span>
            <strong>{tr(locale, "Autosave changes")}</strong>
            <small>{tr(locale, "Saves library workflows after you stop editing and when you close a tab.")}</small>
          </span>
          <input type="checkbox" role="switch" checked={autoSaveHarnesses}
            onChange={(event) => setAutoSaveHarnesses(event.target.checked)} />
        </label>
      </div>

      {notif && (
        <div className="settings-group">
          <div className="settings-group-title settings-section-label">
            {tr(locale, "System notifications")}
          </div>
          {([
            ["enabled", "Show notifications", "Tells you when something needs you while you are in another window."],
            ["onlyWhenUnfocused", "Only when Loors is in the background", "No interrupts you while you are looking at the app."],
            ["gates", "Human gates", "A gate is waiting or has escalated."],
            ["agentRequests", "Agent permissions and questions", "The agent asks to run a tool or needs an answer."],
            ["runs", "Run finished or failed", "A workflow run ends."],
            ["agentTurns", "Agent turn finished", "Every time the agent finishes answering."],
          ] as const).map(([key, title, description]) => (
            <label key={key} className="settings-toggle-row">
              <span>
                <strong>{tr(locale, title)}</strong>
                <small>{tr(locale, description)}</small>
              </span>
              <input type="checkbox" role="switch" checked={notif[key]}
                disabled={key !== "enabled" && !notif.enabled}
                onChange={(event) => updateNotif({ [key]: event.target.checked })} />
            </label>
          ))}
        </div>
      )}

      {/* Files are chosen with the system's dialogs, which a browser does not have. */}
      {isTauriDesktop() && <div className="settings-group settings-preference-row">
        <div id="settings-history-label" className="settings-group-title">
          {tr(locale, "Conversation history")}
        </div>
        <div className="settings-lang-grid" role="group" aria-labelledby="settings-history-label">
          <button type="button" className="settings-lang-card" disabled={transferBusy} onClick={() => void exportConversations()}>
            <Upload size={14} />
            {tr(locale, "Export")}
          </button>
          <button type="button" className="settings-lang-card" disabled={transferBusy} onClick={() => void importConversations()}>
            <Download size={14} />
            {tr(locale, "Import")}
          </button>
        </div>
        <small className="settings-pref-note">
          {tr(locale, "Saved history is encrypted with this machine's keyring. Export a copy to keep it or move it to another machine; the exported file is not encrypted, so store it safely. Imported conversations are added as new ones without previously granted permissions.")}
        </small>
      </div>}

      <ShellIsolationSettings locale={locale} shell={shell} changeShellIsolation={changeShellIsolation} />

      {isTauriDesktop() && <WebFetchSettings onNotice={onNotice} />}

      <details className="settings-group settings-shortcuts">
        <summary className="settings-group-title">{tr(locale, "Keyboard shortcuts")}</summary>
        <div className="settings-shortcuts-list">
          <div className="settings-shortcut-row">
            <span>{tr(locale, "Save current workflow")}</span>
            <kbd>Ctrl + S</kbd>
          </div>
          <div className="settings-shortcut-row">
            <span>{tr(locale, "Switch to Agent Mode")}</span>
            <kbd>Ctrl + 1</kbd>
          </div>
          <div className="settings-shortcut-row">
            <span>{tr(locale, "Switch to Workflows")}</span>
            <kbd>Ctrl + 2</kbd>
          </div>
          <div className="settings-shortcut-row">
            <span>{tr(locale, "Toggle left sidebar")}</span>
            <kbd>Ctrl + B</kbd>
          </div>
          <div className="settings-shortcut-row">
            <span>{tr(locale, "Toggle right panel")}</span>
            <kbd>Ctrl + Shift + B</kbd>
          </div>
        </div>
      </details>
    </div>
  );
}
