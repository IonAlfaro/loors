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
  const settingsLabel = locale === "es" ? "Configuración" : "Settings";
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
      onNotice(locale === "es"
        ? `${transferred} conversaciones exportadas a ${result.path}${failed ? ` (${failed} no se pudieron leer)` : ""}.`
        : `${transferred} conversations exported to ${result.path}${failed ? ` (${failed} could not be read)` : ""}.`);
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
      const parts = [locale === "es" ? `${summary.transferred} conversaciones importadas` : `${summary.transferred} conversations imported`];
      if (summary.skipped) parts.push(locale === "es" ? `${summary.skipped} ya existían` : `${summary.skipped} already present`);
      if (summary.failed) parts.push(locale === "es" ? `${summary.failed} con errores` : `${summary.failed} failed`);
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

  const modelsGroup = locale === "es" ? "Modelos" : "Models";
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
      label: locale === "es" ? "General e Idioma" : "General & Language",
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
      menuLabel: locale === "es" ? "Motor local" : "Local engine",
      icon: <Cpu size={16} />,
      group: modelsGroup,
    },
    {
      id: "mcp",
      label: locale === "es" ? "Servidores MCP" : "MCP Servers",
      icon: <PlugZap size={16} />,
    },
    {
      id: "accounts",
      label: locale === "es" ? "Cuentas" : "Accounts",
      icon: <KeyRound size={16} />,
    },
    {
      id: "servers",
      label: locale === "es" ? "Servidores" : "Servers",
      icon: <Server size={16} />,
    },
    {
      id: "updates",
      label: locale === "es" ? "Actualizaciones" : "Updates",
      icon: <ArrowDownToLine size={16} />,
      badge: updateInfo?.updateAvailable ? `v${updateInfo.latestVersion}` : undefined,
    },
  ];

  if (isTauriDesktop()) {
    navItems.push({
      id: "diagnostics",
      label: locale === "es" ? "Diagnóstico" : "Diagnostics",
      icon: <Monitor size={16} />,
    });
  }

  const themes: { id: ThemePreference; label: string; icon: React.ReactNode }[] = [
    { id: "dark", label: locale === "es" ? "Oscuro" : "Dark", icon: <Moon size={14} /> },
    { id: "light", label: locale === "es" ? "Claro" : "Light", icon: <Sun size={14} /> },
    { id: "system", label: locale === "es" ? "Sistema" : "System", icon: <Monitor size={14} /> },
  ];

  const shellModes: { id: ShellIsolation; label: string; icon: React.ReactNode; description: string }[] = [
    {
      id: "sandbox",
      label: locale === "es" ? "Sandbox (recomendado)" : "Sandbox (recommended)",
      icon: <ShieldCheck size={14} />,
      description: locale === "es"
        ? "Los comandos pueden leer el sistema, usar tus herramientas (cargo, npm, Homebrew…) y la red, pero solo escriben en el proyecto, en temporales y en las cachés de paquetes."
        : "Commands can read the system, use your toolchains (cargo, npm, Homebrew…) and the network, but only write to the project, temporary files and package caches.",
    },
    {
      id: "host",
      label: locale === "es" ? "Sin sandbox" : "No sandbox",
      icon: <ShieldOff size={14} />,
      description: locale === "es"
        ? "Los comandos se ejecutan directamente en tu sistema, como en Windows. Máxima compatibilidad; confía en las aprobaciones de cada comando."
        : "Commands run directly on your system, as on Windows. Maximum compatibility; relies on per-command approvals.",
    },
    {
      id: "strict",
      label: locale === "es" ? "Estricto" : "Strict",
      icon: <Shield size={14} />,
      description: locale === "es"
        ? "Solo herramientas del sistema, sin red y sin acceso a tu carpeta personal. Muchas herramientas de desarrollo no funcionarán."
        : "System tools only, no network and no access to your home folder. Many development tools will not work.",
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
                    {locale === "es" ? "Idioma de la interfaz" : "Interface language"}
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
                    {locale === "es" ? "Tema" : "Theme"}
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
                    {locale === "es" ? "Estilo" : "Style"}
                  </div>
                  <div className="settings-lang-grid" role="group" aria-labelledby="settings-style-label">
                    {([
                      { id: "modern", label: locale === "es" ? "Moderno" : "Modern", icon: <Sparkles size={14} /> },
                      { id: "terminal", label: locale === "es" ? "Terminal" : "Terminal", icon: <SquareTerminal size={14} /> },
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
                      <strong>{locale === "es" ? "Guardar automáticamente" : "Autosave changes"}</strong>
                      <small>{locale === "es"
                        ? "Guarda los flujos de trabajo de la biblioteca cuando dejas de editar y al cerrar la pestaña."
                        : "Saves library workflows after you stop editing and when you close a tab."}</small>
                    </span>
                    <input type="checkbox" role="switch" checked={autoSaveHarnesses}
                      onChange={(event) => setAutoSaveHarnesses(event.target.checked)} />
                  </label>
                </div>

                {notif && (
                  <div className="settings-group">
                    <div className="settings-group-title settings-section-label">
                      {locale === "es" ? "Notificaciones del sistema" : "System notifications"}
                    </div>
                    {([
                      ["enabled", "Show notifications", "Mostrar notificaciones", "Tells you when something needs you while you are in another window.", "Te avisa cuando algo te necesita mientras estás en otra ventana."],
                      ["onlyWhenUnfocused", "Only when Loors is in the background", "Solo si Loors está en segundo plano", "No interrupts you while you are looking at the app.", "No te interrumpe mientras miras la aplicación."],
                      ["gates", "Human gates", "Decisiones humanas", "A gate is waiting or has escalated.", "Una gate espera o se ha escalado."],
                      ["agentRequests", "Agent permissions and questions", "Permisos y preguntas del agente", "The agent asks to run a tool or needs an answer.", "El agente pide ejecutar una herramienta o necesita una respuesta."],
                      ["runs", "Run finished or failed", "Ejecución terminada o fallida", "A workflow run ends.", "Termina una ejecución de flujo de trabajo."],
                      ["agentTurns", "Agent turn finished", "Turno del agente terminado", "Every time the agent finishes answering.", "Cada vez que el agente termina de responder."],
                    ] as const).map(([key, en, es, descEn, descEs]) => (
                      <label key={key} className="settings-toggle-row">
                        <span>
                          <strong>{locale === "es" ? es : en}</strong>
                          <small>{locale === "es" ? descEs : descEn}</small>
                        </span>
                        <input type="checkbox" role="switch" checked={notif[key]}
                          disabled={key !== "enabled" && !notif.enabled}
                          onChange={(event) => updateNotif({ [key]: event.target.checked })} />
                      </label>
                    ))}
                  </div>
                )}

                <div className="settings-group settings-preference-row">
                  <div id="settings-history-label" className="settings-group-title">
                    {locale === "es" ? "Historial de conversaciones" : "Conversation history"}
                  </div>
                  <div className="settings-lang-grid" role="group" aria-labelledby="settings-history-label">
                    <button type="button" className="settings-lang-card" disabled={transferBusy} onClick={() => void exportConversations()}>
                      <Upload size={14} />
                      {locale === "es" ? "Exportar" : "Export"}
                    </button>
                    <button type="button" className="settings-lang-card" disabled={transferBusy} onClick={() => void importConversations()}>
                      <Download size={14} />
                      {locale === "es" ? "Importar" : "Import"}
                    </button>
                  </div>
                  <small className="settings-pref-note">
                    {locale === "es"
                      ? "El historial guardado está cifrado con el llavero de este equipo. Exporta una copia para conservarlo o llevarlo a otro equipo; el archivo exportado no está cifrado, guárdalo en un lugar seguro. Las conversaciones importadas se añaden como nuevas y sin permisos concedidos."
                      : "Saved history is encrypted with this machine's keyring. Export a copy to keep it or move it to another machine; the exported file is not encrypted, so store it safely. Imported conversations are added as new ones without previously granted permissions."}
                  </small>
                </div>

                {showShellSetting && (
                  <div className="settings-group settings-preference-row">
                    <div id="settings-shell-label" className="settings-group-title">
                      {locale === "es" ? "Ejecución de comandos del agente" : "Agent command execution"}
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
                        ? (locale === "es"
                          ? "Este modo lo fija la configuración del sistema (LOORS_SHELL_ISOLATION o aislamiento obligatorio)."
                          : "This mode is fixed by system configuration (LOORS_SHELL_ISOLATION or required isolation).")
                        : shellModes.find((mode) => mode.id === shell.mode)?.description}
                    </small>
                  </div>
                )}

                {showWindowsShellInfo && (
                  <div className="settings-group settings-preference-row">
                    <div className="settings-group-title">
                      {locale === "es" ? "Ejecución de comandos del agente" : "Agent command execution"}
                    </div>
                    <div className={`settings-shell-info ${windowsStrict ? "is-strict" : ""}`}>
                      <span className="settings-shell-info-icon" aria-hidden="true">
                        {windowsStrict ? <ShieldCheck size={16} /> : <ShieldOff size={16} />}
                      </span>
                      <span className="settings-shell-info-body">
                        <strong>
                          {windowsStrict
                            ? locale === "es" ? "Aislamiento estricto (AppContainer) activo" : "Strict isolation (AppContainer) active"
                            : locale === "es" ? "Sin sandbox en Windows" : "No sandbox on Windows"}
                        </strong>
                        <small>
                          {windowsStrict
                            ? locale === "es"
                              ? "El agente ejecuta los comandos en un AppContainer sobre una copia del proyecto y tú revisas los cambios antes de aplicarlos. Muchas herramientas (comandos normales, MCP…) están desactivadas en este modo."
                              : "The agent runs commands in an AppContainer on a copy of the project, and you review the changes before they are applied. Many tools (regular commands, MCP…) are disabled in this mode."
                            : locale === "es"
                              ? "Los comandos del agente se ejecutan directamente en tu sistema. La protección son las aprobaciones de cada comando: revisa lo que el agente pide ejecutar antes de permitirlo."
                              : "Agent commands run directly on your system. Per-command approvals are the protection: check what the agent asks to run before allowing it."}
                        </small>
                        {!windowsStrict && (
                          <small>
                            {locale === "es" ? "Para un aislamiento estricto, inicia Loors con " : "For strict isolation, start Loors with "}
                            <code>LOORS_REQUIRE_ISOLATED_TOOLS=1</code>
                            {locale === "es"
                              ? ". El agente trabajará sobre una copia del proyecto, pero con muchas menos herramientas."
                              : ". The agent will work on a copy of the project, but with far fewer tools."}
                          </small>
                        )}
                      </span>
                    </div>
                  </div>
                )}

                {isTauriDesktop() && <WebFetchSettings onNotice={onNotice} />}

                <details className="settings-group settings-shortcuts">
                  <summary className="settings-group-title">{locale === "es" ? "Atajos de teclado" : "Keyboard shortcuts"}</summary>
                  <div className="settings-shortcuts-list">
                    <div className="settings-shortcut-row">
                      <span>{locale === "es" ? "Guardar flujo de trabajo actual" : "Save current workflow"}</span>
                      <kbd>Ctrl + S</kbd>
                    </div>
                    <div className="settings-shortcut-row">
                      <span>{locale === "es" ? "Cambiar a Modo Agente" : "Switch to Agent Mode"}</span>
                      <kbd>Ctrl + 1</kbd>
                    </div>
                    <div className="settings-shortcut-row">
                      <span>{locale === "es" ? "Cambiar a flujos de trabajo" : "Switch to Workflows"}</span>
                      <kbd>Ctrl + 2</kbd>
                    </div>
                    <div className="settings-shortcut-row">
                      <span>{locale === "es" ? "Mostrar / ocultar barra lateral" : "Toggle left sidebar"}</span>
                      <kbd>Ctrl + B</kbd>
                    </div>
                    <div className="settings-shortcut-row">
                      <span>{locale === "es" ? "Mostrar / ocultar panel derecho" : "Toggle right panel"}</span>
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

            {tab === "servers" && <ServersSettingsPanel onNotice={onNotice} />}

            {tab === "runtime" && (
              <RuntimeModal open={open} embedded onClose={onClose} />
            )}

            {tab === "diagnostics" && <DiagnosticsPanel spanish={locale === "es"} />}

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
