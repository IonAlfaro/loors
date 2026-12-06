import { isTauriDesktop } from "../lib/bridge";
import {
  Boxes,
  Inbox,
  MessageSquare,
  PanelLeftClose,
  PanelLeftOpen,
  PanelRightClose,
  PanelRightOpen,
  RefreshCw,
  Settings,
  Workflow,
} from "lucide-react";
import type { StudioCtx } from "./useStudioState";

export function AppRail({ ctx }: { ctx: StudioCtx }) {
  const { locale, t, setSettingsOpen, setInboxOpen, setSettingsTab, updateInfo, appMode, setAppMode, agentRunning, leftPanelOpen, setLeftPanelOpen, rightPanelOpen, setRightPanelOpen, anyHarnessRunning } = ctx;
  return (
    <>
      <nav className="app-rail" aria-label={locale === "es" ? "Navegación principal" : "Main navigation"}>
        <div className="app-rail-brand" title="Loors">
          <RefreshCw
            size={18}
            className={`brand-icon ${anyHarnessRunning || agentRunning ? "spin" : ""}`}
          />
        </div>
        <div className="app-rail-group" role="tablist" aria-orientation="vertical" aria-label={locale === "es" ? "Modo de trabajo" : "Work mode"}>
          <button
            type="button"
            role="tab"
            aria-selected={appMode === "agent"}
            aria-label={t("nav.agent")}
            className={`app-rail-btn ${appMode === "agent" ? "active" : ""}`}
            title={`${t("nav.agent")} (Ctrl+1)`}
            onClick={() => setAppMode("agent")}
          >
            <MessageSquare size={18} />
            <span className="app-rail-label">{t("nav.agent")}</span>
            {agentRunning && <span className="app-rail-dot" />}
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={appMode === "harness"}
            aria-label={t("nav.harnesses")}
            className={`app-rail-btn ${appMode === "harness" ? "active" : ""}`}
            title={`${t("nav.harnesses")} (Ctrl+2)`}
            onClick={() => setAppMode("harness")}
          >
            <Workflow size={18} />
            <span className="app-rail-label">Studio</span>
            {anyHarnessRunning && <span className="app-rail-dot amber" />}
          </button>
        </div>
        <div className="app-rail-spacer" />
        <button
          type="button"
          className="app-rail-btn"
          aria-label={leftPanelOpen ? (locale === "es" ? "Ocultar panel izquierdo" : "Hide left panel") : (locale === "es" ? "Mostrar panel izquierdo" : "Show left panel")}
          title={`${leftPanelOpen ? (locale === "es" ? "Ocultar panel izquierdo" : "Hide left panel") : (locale === "es" ? "Mostrar panel izquierdo" : "Show left panel")} (Ctrl+B)`}
          onClick={() => setLeftPanelOpen(!leftPanelOpen)}
        >
          {leftPanelOpen ? <PanelLeftClose size={18} /> : <PanelLeftOpen size={18} />}
        </button>
        <button
          type="button"
          className="app-rail-btn"
          aria-label={rightPanelOpen ? (locale === "es" ? "Ocultar panel derecho" : "Hide right panel") : (locale === "es" ? "Mostrar panel derecho" : "Show right panel")}
          title={`${rightPanelOpen ? (locale === "es" ? "Ocultar panel derecho" : "Hide right panel") : (locale === "es" ? "Mostrar panel derecho" : "Show right panel")} (Ctrl+Shift+B)`}
          onClick={() => setRightPanelOpen(!rightPanelOpen)}
        >
          {rightPanelOpen ? <PanelRightClose size={18} /> : <PanelRightOpen size={18} />}
        </button>
        <span className="app-rail-sep" aria-hidden="true" />
        {!isTauriDesktop() && (
        <button
          type="button"
          className="app-rail-btn"
          aria-label={locale === "es" ? "Bandeja" : "Inbox"}
          title={locale === "es" ? "Bandeja: aprobaciones y flujos publicados" : "Inbox: approvals and published workflows"}
          onClick={() => setInboxOpen(true)}
        >
          <Inbox size={18} />
        </button>
        )}
        <button
          type="button"
          className="app-rail-btn"
          aria-label={t("models.title")}
          title={t("nav.modelsTooltip")}
          onClick={() => {
            setSettingsTab("models");
            setSettingsOpen(true);
          }}
        >
          <Boxes size={18} />
        </button>
        <button
          type="button"
          className="app-rail-btn"
          aria-label={locale === "es" ? "Configuración" : "Settings"}
          title={
            updateInfo?.updateAvailable
              ? `${locale === "es" ? "Configuración" : "Settings"} · v${updateInfo.latestVersion}`
              : locale === "es" ? "Configuración" : "Settings"
          }
          onClick={() => {
            setSettingsTab(updateInfo?.updateAvailable ? "updates" : "general");
            setSettingsOpen(true);
          }}
        >
          <Settings size={18} />
          {updateInfo?.updateAvailable && <span className="app-rail-dot" />}
        </button>
      </nav>
    </>
  );
}
