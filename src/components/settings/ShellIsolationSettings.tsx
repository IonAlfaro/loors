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

  const onWindows = shell?.platform === "windows";
  const shellModes: { id: ShellIsolation; label: string; icon: React.ReactNode; description: string }[] = [
    {
      id: "sandbox",
      label: onWindows ? tr(locale, "Sandbox") : tr(locale, "Sandbox (recommended)"),
      icon: <ShieldCheck size={14} />,
      description: onWindows
        ? tr(locale, "Commands can read your files and use the network, but Windows only lets them change the project, temporary files and package caches of their own. The first command of a project marks its files, which are unmarked when you turn this off. The programs of Git Bash do not run in it.")
        : tr(locale, "Commands can read the system, use your toolchains (cargo, npm, Homebrew…) and the network, but only write to the project, temporary files and package caches."),
    },
    {
      id: "host",
      label: tr(locale, "No sandbox"),
      icon: <ShieldOff size={14} />,
      description: tr(locale, "Commands run directly on your system. Maximum compatibility; relies on per-command approvals."),
    },
  ];
  // On Windows the strict one is not chosen here: Loors has to be started for it.
  if (!onWindows) {
    shellModes.push({
      id: "strict",
      label: tr(locale, "Strict"),
      icon: <Shield size={14} />,
      description: tr(locale, "System tools only, no network and no access to your home folder. Many development tools will not work."),
    });
  }
  const windowsStrict = onWindows && !!shell?.isolatedToolsRequired;
  const showShellSetting = shell !== null && !windowsStrict;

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

      {windowsStrict && (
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
                {tr(locale, "Strict isolation (AppContainer) active")}
              </strong>
              <small>
                {tr(locale, "The agent runs commands in an AppContainer on a copy of the project, and you review the changes before they are applied. Many tools (regular commands, MCP…) are disabled in this mode.")}
              </small>
            </span>
          </div>
        </div>
      )}
    </>
  );
}
