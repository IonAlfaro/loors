/** The settings window and its sections. */

import { ModalBackdrop } from "./ModalBackdrop";
import { Fragment, useEffect, useState } from "react";
import {
  ArrowDownToLine,
  Boxes,
  Cloud,
  Cpu,
  Globe,
  Monitor,
  PlugZap,
  KeyRound,
  Settings,
  X,
} from "lucide-react";
import { isTauriDesktop } from "../lib/bridge";
import { DiagnosticsPanel } from "./DiagnosticsPanel";
import { useI18n } from "../i18n";
import { McpSettingsPanel } from "./McpSettingsPanel";
import { AccountsSettingsPanel } from "./AccountsSettingsPanel";
import { SecretsManager } from "./SecretsManager";
import { CONNECTED_ACCOUNTS_ENABLED, REMOTE_SERVERS_ENABLED } from "../lib/experimentalFeatures";
import { ServersSettingsPanel } from "./ServersSettingsPanel";
import { ModelsModal } from "./ModelsModal";
import { RuntimeModal } from "./RuntimeModal";
import { UpdateModal, type UpdateCheckResult } from "./UpdateModal";
import { tr } from "../translations/translate.ts";
import { useGeneralSettings } from "./settings/useGeneralSettings";
import { GeneralSettings } from "./settings/GeneralSettings";

export type SettingsTab = "general" | "models" | "cloud" | "mcp" | "secrets" | "accounts" | "servers" | "runtime" | "updates" | "diagnostics";

interface SettingsModalProps {
  open: boolean;
  initialTab?: SettingsTab;
  updateInfo: UpdateCheckResult | null;
  onUpdateChecked: (res: UpdateCheckResult | null) => void;
  onClose: () => void;
  onNotice: (msg: string) => void;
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
  const [tab, setTab] = useState<SettingsTab>(initialTab);
  useEffect(() => {
    if (open) {
      setTab(initialTab);
    }
  }, [open, initialTab]);
  const general = useGeneralSettings({ open, onNotice, locale });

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
      id: "secrets",
      label: tr(locale, "Secrets"),
      icon: <KeyRound size={16} />,
    },
    // Connected accounts and remote deployments are not exposed until ready.
    ...(CONNECTED_ACCOUNTS_ENABLED ? [{
      id: "accounts" as const,
      label: tr(locale, "Connected accounts"),
      icon: <KeyRound size={16} />,
    }] : []),
    ...(REMOTE_SERVERS_ENABLED && isTauriDesktop() ? [{
      id: "servers" as const,
      label: tr(locale, "Servers"),
      icon: <Globe size={16} />,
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
              <GeneralSettings general={general} onNotice={onNotice} locale={locale} setLocale={setLocale} />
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

            {tab === "secrets" && <SecretsManager />}
            {CONNECTED_ACCOUNTS_ENABLED && tab === "accounts" && <AccountsSettingsPanel onNotice={onNotice} />}

            {REMOTE_SERVERS_ENABLED && tab === "servers" && isTauriDesktop() && <ServersSettingsPanel onNotice={onNotice} />}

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
