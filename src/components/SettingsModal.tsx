/** The settings window and its sections. */

import { ModalBackdrop } from "./ModalBackdrop";
import { Fragment, useEffect, useState } from "react";
import {
  ArrowDownToLine,
  Boxes,
  Cloud,
  Cpu,
  Download,
  Globe,
  Monitor,
  Moon,
  PlugZap,
  KeyRound,
  Settings,
  Shield,
  ShieldOff,
  ShieldCheck,
  Sun,
  Upload,
  X,
  Sparkles,
  SquareTerminal,
  Server,
} from "lucide-react";
import { invoke, isTauriDesktop } from "../lib/bridge";
import { DiagnosticsPanel } from "./DiagnosticsPanel";
import { useI18n, type AppLocale } from "../i18n";
import { useGraphStore } from "../store/useGraphStore";
import { useTheme, type ThemePreference } from "../lib/theme";
import { McpSettingsPanel } from "./McpSettingsPanel";
import { AccountsSettingsPanel } from "./AccountsSettingsPanel";
import { ServersSettingsPanel } from "./ServersSettingsPanel";
import { WebFetchSettings } from "./WebFetchSettings";
import { ModelsModal } from "./ModelsModal";
import { RuntimeModal } from "./RuntimeModal";
import { UpdateModal, type UpdateCheckResult } from "./UpdateModal";
import { tr } from "../translations/translate.ts";

export type SettingsTab = "general" | "models" | "cloud" | "mcp" | "accounts" | "servers" | "runtime" | "updates" | "diagnostics";

type ShellIsolation = "sandbox" | "host" | "strict";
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

interface SettingsModalProps {
  open: boolean;
  initialTab?: SettingsTab;
  updateInfo: UpdateCheckResult | null;
  onUpdateChecked: (res: UpdateCheckResult | null) => void;
  onClose: () => void;
  onNotice: (msg: string) => void;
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

export function SettingsModal({
  open,
  initialTab = "general",
  updateInfo,
  onUpdateChecked,
  onClose,
  onNotice,
}: SettingsModalProps) {
  const { locale, setLocale, t } = useI18n();
  const settingsLabel = tr(locale, "Settings");
  const autoSaveHarnesses = useGraphStore((s) => s.autoSaveHarnesses);
  const setAutoSaveHarnesses = useGraphStore((s) => s.setAutoSaveHarnesses);
  const { preference: themePreference, setPreference: setThemePreference, uiStyle, setUiStyle } = useTheme();
  const [tab, setTab] = useState<SettingsTab>(initialTab);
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
    if (open) {
      setTab(initialTab);
    }
  }, [open, initialTab]);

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

  if (!open) return null;

  const modelsGroup = tr(locale, "Models");
  const navItems: {
    id: SettingsTab;
    label: string;
    icon: React.ReactNode;
    badge?: string;
    menuLabel?: string;
    /** Items of one group sit together under a small heading. */
    group?: string;
  }[] = [
    {
      id: "general",
      label: tr(locale, "General & Language"),
      icon: <Globe size={16} />,
    },
    {
      id: "models",
      label: t("models.title"),
      icon: <Boxes size={16} />,
      group: modelsGroup,
    },
    {
      id: "cloud",
      label: t("models.tabCloud"),
      icon: <Cloud size={16} />,
      group: modelsGroup,
    },
    {
      id: "runtime",
      label: t("runtime.title"),
      menuLabel: tr(locale, "Local engine"),
      icon: <Cpu size={16} />,
      group: modelsGroup,
    },
    {
      id: "mcp",
      label: tr(locale, "MCP Servers"),
      icon: <PlugZap size={16} />,
    },
    {
      id: "accounts",
      label: tr(locale, "Accounts"),
      icon: <KeyRound size={16} />,
    },
    // A server has no other servers of its own: they belong to the desktop app.
    ...(isTauriDesktop() ? [{
      id: "servers" as const,
      label: tr(locale, "Servers"),
      icon: <Server size={16} />,
    }] : []),
    {
      id: "updates",
      label: tr(locale, "Updates"),
      icon: <ArrowDownToLine size={16} />,
      badge: updateInfo?.updateAvailable ? `v${updateInfo.latestVersion}` : undefined,
    },
  ];

  if (isTauriDesktop()) {
    navItems.push({
      id: "diagnostics",
      label: tr(locale, "Diagnostics"),
      icon: <Monitor size={16} />,
    });
  }

  const themes: { id: ThemePreference; label: string; icon: React.ReactNode }[] = [
    { id: "dark", label: tr(locale, "Dark"), icon: <Moon size={14} /> },
    { id: "light", label: tr(locale, "Light"), icon: <Sun size={14} /> },
    { id: "system", label: tr(locale, "System"), icon: <Monitor size={14} /> },
  ];

  const shellModes: { id: ShellIsolation; label: string; icon: React.ReactNode; description: string }[] = [
    {
      id: "sandbox",
      label: tr(locale, "Sandbox (recommended)"),
      icon: <ShieldCheck size={14} />,
      description: tr(locale, "Commands can read the system, use your toolchains (cargo, npm, Homebrew…) and the network, but only write to the project, temporary files and package caches."),
    },
    {
      id: "host",
      label: tr(locale, "No sandbox"),
      icon: <ShieldOff size={14} />,
      description: tr(locale, "Commands run directly on your system, as on Windows. Maximum compatibility; relies on per-command approvals."),
    },
    {
      id: "strict",
      label: tr(locale, "Strict"),
      icon: <Shield size={14} />,
      description: tr(locale, "System tools only, no network and no access to your home folder. Many development tools will not work."),
    },
  ];
  const showShellSetting = shell !== null && shell.platform !== "windows";
  // Windows has no selectable shell sandbox: explain what protects commands instead.
  const showWindowsShellInfo = shell !== null && shell.platform === "windows";
  const windowsStrict = !!shell?.isolatedToolsRequired;

  const languages: { code: AppLocale; label: string }[] = [
    { code: "en", label: "English" },
    { code: "es", label: "Español" },
  ];

  return (
    <ModalBackdrop label={settingsLabel} onClose={onClose}>
      <div
        className="modal-card settings-modal-shell"
        onClick={(e) => e.stopPropagation()}
      >
        <header className="settings-window-head">
          <div className="settings-window-title">
            <Settings size={18} aria-hidden="true" />
            <h2>{settingsLabel}</h2>
          </div>
          <button type="button" className="icon-btn" aria-label={t("models.close")} onClick={onClose}>
            <X size={18} />
          </button>
        </header>
        <aside className="settings-sidebar">
          <nav className="settings-nav" role="tablist" aria-label={settingsLabel} aria-orientation="vertical" onKeyDown={(event) => {
            const ids = navItems.map((item) => item.id);
            const current = ids.indexOf(tab);
            const next = { ArrowUp: current - 1, ArrowLeft: current - 1,
              ArrowDown: current + 1, ArrowRight: current + 1, Home: 0, End: ids.length - 1 }[event.key];
            if (typeof next !== "number") return;
            event.preventDefault();
            const target = ids[(next + ids.length) % ids.length];
            setTab(target);
            event.currentTarget.querySelector<HTMLButtonElement>(`#settings-tab-${target}`)?.focus();
          }}>
            {navItems.map((item, index) => {
              const active = tab === item.id;
              const groupStarts = item.group && navItems[index - 1]?.group !== item.group;
              const groupEnds = item.group && navItems[index + 1]?.group !== item.group;
              return (
                <Fragment key={item.id}>
                {groupStarts && <div className="settings-nav-group" role="presentation">{item.group}</div>}
                <button
                  type="button"
                  role="tab"
                  id={`settings-tab-${item.id}`}
                  aria-controls="settings-panel"
                  aria-selected={active}
                  tabIndex={active ? 0 : -1}
                  className={`settings-nav-btn ${active ? "active" : ""}`}
                  onClick={() => setTab(item.id)}
                >
                  <span className="settings-nav-icon">{item.icon}</span>
                  <span className="truncate-text settings-nav-label">
                    {item.menuLabel ?? item.label}
                  </span>
                  {item.badge && (
                    <span className="settings-nav-badge">{item.badge}</span>
                  )}
                </button>
                {groupEnds && <div className="settings-nav-sep" role="presentation" />}
                </Fragment>
              );
            })}
          </nav>
        </aside>

        <div className="settings-main">
          <div key={tab} className="settings-main-body" id="settings-panel" role="tabpanel" aria-labelledby={`settings-tab-${tab}`} tabIndex={0}>
            <h3 className="settings-main-title">{navItems.find((item) => item.id === tab)?.label}</h3>
            {tab === "general" && (
              <div className="settings-section-stack">
                <div className="settings-group settings-preference-row">
                  <div id="settings-language-label" className="settings-group-title">
                    {tr(locale, "Interface language")}
                  </div>
                  <div className="settings-lang-grid" role="group" aria-labelledby="settings-language-label">
                    {languages.map((lang) => {
                      const active = locale === lang.code;
                      return (
                        <button
                          key={lang.code}
                          type="button"
                          className={`settings-lang-card ${active ? "active" : ""}`}
                          aria-pressed={active}
                          onClick={() => setLocale(lang.code)}
                        >
                          {lang.label}
                        </button>
                      );
                    })}
                  </div>
                </div>

                <div className="settings-group settings-preference-row">
                  <div id="settings-theme-label" className="settings-group-title">
                    {tr(locale, "Theme")}
                  </div>
                  <div className="settings-lang-grid settings-theme-grid" role="group" aria-labelledby="settings-theme-label">
                    {themes.map((theme) => {
                      const active = themePreference === theme.id;
                      return (
                        <button
                          key={theme.id}
                          type="button"
                          className={`settings-lang-card ${active ? "active" : ""}`}
                          aria-pressed={active}
                          onClick={() => setThemePreference(theme.id)}
                        >
                          {theme.icon}
                          {theme.label}
                        </button>
                      );
                    })}
                  </div>
                </div>

                <div className="settings-group settings-preference-row">
                  <div id="settings-style-label" className="settings-group-title">
                    {tr(locale, "Style")}
                  </div>
                  <div className="settings-lang-grid" role="group" aria-labelledby="settings-style-label">
                    {([
                      { id: "modern", label: tr(locale, "Modern"), icon: <Sparkles size={14} /> },
                      { id: "terminal", label: tr(locale, "Terminal"), icon: <SquareTerminal size={14} /> },
                    ] as const).map((style) => {
                      const active = uiStyle === style.id;
                      return (
                        <button
                          key={style.id}
                          type="button"
                          className={`settings-lang-card ${active ? "active" : ""}`}
                          aria-pressed={active}
                          onClick={() => setUiStyle(style.id)}
                        >
                          {style.icon}
                          {style.label}
                        </button>
                      );
                    })}
                  </div>
                </div>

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

                {showShellSetting && (
                  <div className="settings-group settings-preference-row">
                    <div id="settings-shell-label" className="settings-group-title">
                      {tr(locale, "Agent command execution")}
                    </div>
                    <div className="settings-lang-grid settings-theme-grid" role="group" aria-labelledby="settings-shell-label">
                      {shellModes.map((mode) => {
                        const active = shell.mode === mode.id;
                        return (
                          <button
                            key={mode.id}
                            type="button"
                            className={`settings-lang-card ${active ? "active" : ""}`}
                            aria-pressed={active}
                            disabled={shell.overridden}
                            title={mode.description}
                            onClick={() => changeShellIsolation(mode.id)}
                          >
                            {mode.icon}
                            {mode.label}
                          </button>
                        );
                      })}
                    </div>
                    <small className="settings-pref-note">
                      {shell.overridden
                        ? (tr(locale, "This mode is fixed by system configuration (LOORS_SHELL_ISOLATION or required isolation)."))
                        : shellModes.find((mode) => mode.id === shell.mode)?.description}
                    </small>
                  </div>
                )}

                {showWindowsShellInfo && (
                  <div className="settings-group settings-preference-row">
                    <div className="settings-group-title">
                      {tr(locale, "Agent command execution")}
                    </div>
                    <div className={`settings-shell-info ${windowsStrict ? "is-strict" : ""}`}>
                      <span className="settings-shell-info-icon" aria-hidden="true">
                        {windowsStrict ? <ShieldCheck size={16} /> : <ShieldOff size={16} />}
                      </span>
                      <span className="settings-shell-info-body">
                        <strong>
                          {windowsStrict
                            ? tr(locale, "Strict isolation (AppContainer) active")
                            : tr(locale, "No sandbox on Windows")}
                        </strong>
                        <small>
                          {windowsStrict
                            ? tr(locale, "The agent runs commands in an AppContainer on a copy of the project, and you review the changes before they are applied. Many tools (regular commands, MCP…) are disabled in this mode.")
                            : tr(locale, "Agent commands run directly on your system. Per-command approvals are the protection: check what the agent asks to run before allowing it.")}
                        </small>
                        {!windowsStrict && (
                          <small>
                            {tr(locale, "For strict isolation, start Loors with ")}
                            <code>LOORS_REQUIRE_ISOLATED_TOOLS=1</code>
                            {tr(locale, ". The agent will work on a copy of the project, but with far fewer tools.")}
                          </small>
                        )}
                      </span>
                    </div>
                  </div>
                )}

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
            )}

            {tab === "models" && (
              <ModelsModal
                open={open}
                embedded
                initialTab="local"
                onClose={onClose}
                onNotice={onNotice}
              />
            )}

            {tab === "cloud" && (
              <ModelsModal
                open={open}
                embedded
                initialTab="cloud"
                onClose={onClose}
                onNotice={onNotice}
              />
            )}

            {tab === "mcp" && <McpSettingsPanel onNotice={onNotice} />}

            {tab === "accounts" && <AccountsSettingsPanel onNotice={onNotice} />}

            {tab === "servers" && isTauriDesktop() && <ServersSettingsPanel onNotice={onNotice} />}

            {tab === "runtime" && (
              <RuntimeModal open={open} embedded onClose={onClose} />
            )}

            {tab === "diagnostics" && <DiagnosticsPanel locale={locale} />}

            {tab === "updates" && (
              <UpdateModal
                open={open}
                embedded
                initialResult={updateInfo}
                onClose={onClose}
                onUpdateChecked={onUpdateChecked}
              />
            )}
          </div>
        </div>
      </div>
    </ModalBackdrop>
  );
}
