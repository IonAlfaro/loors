/** How the commands of the agent are kept apart from the system. */

import { Shield, ShieldCheck, ShieldOff } from "lucide-react";
import { type Locale, tr } from "../../translations/translate.ts";
import { type GeneralSettingsState, ShellIsolation } from "./useGeneralSettings";

export function ShellIsolationSettings({
  locale,
  shell,
  changeShellIsolation,
}: {
  locale: Locale;
  shell: GeneralSettingsState["shell"];
  changeShellIsolation: GeneralSettingsState["changeShellIsolation"];
}) {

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
  return (
    <>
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
    </>
  );
}
