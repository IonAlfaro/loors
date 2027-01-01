/** The bar on the left edge: the modes of the app and its dialogs. */

import { isTauriDesktop } from "../lib/bridge";
import {
  Inbox,
  MessageSquare,
  Plus,
  Settings,
  Workflow,
} from "lucide-react";
import { DownloadsButton } from "../components/DownloadsButton";
import { LoorsMark } from "../components/LoorsMark";
import { CloudModelsChip, ModelStatusChip, useModelUses } from "./ModelStatusChip";
import type { StudioCtx } from "./useStudioState";
import { tr } from "../translations/translate.ts";

export function AppRail({ ctx }: { ctx: StudioCtx }) {
  const { locale, t, setSettingsOpen, setInboxOpen, setSettingsTab, updateInfo, appMode, setAppMode, agentRunning, anyHarnessRunning, setBanner, setIoOpen, setLauncherOpen } = ctx;
  const newWorkflowLabel = tr(locale, "New workflow");
  const modelUses = useModelUses();
  return (
    <>
      <nav className="app-rail" aria-label={tr(locale, "Main navigation")}>
        <div className="app-rail-brand" title="Loors">
          <LoorsMark size={26} running={anyHarnessRunning || agentRunning} className="brand-icon" />
        </div>
        <div className="app-rail-group">
          <button
            type="button"
            aria-pressed={appMode === "agent"}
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
            aria-haspopup="dialog"
            aria-label={t("nav.harnesses")}
            className={`app-rail-btn ${appMode === "harness" ? "active" : ""}`}
            title={`${t("nav.harnesses")} (Ctrl+2)`}
            onClick={() => setIoOpen(true)}
          >
            <Workflow size={18} />
            <span className="app-rail-label">{t("nav.workflowsShort")}</span>
            {anyHarnessRunning && <span className="app-rail-dot amber" />}
          </button>
          <button
            type="button"
            className="app-rail-btn"
            aria-haspopup="dialog"
            aria-label={newWorkflowLabel}
            title={newWorkflowLabel}
            onClick={() => setLauncherOpen(true)}
          >
            <Plus size={20} aria-hidden="true" />
          </button>
        </div>
        <div className="app-rail-spacer" />
        <ModelStatusChip ctx={ctx} uses={modelUses} />
        <CloudModelsChip ctx={ctx} uses={modelUses} />
        <span className="app-rail-sep" aria-hidden="true" />
        {!isTauriDesktop() && (
        <button
          type="button"
          className="app-rail-btn"
          aria-label={tr(locale, "Inbox")}
          title={tr(locale, "Inbox: approvals and published workflows")}
          onClick={() => setInboxOpen(true)}
        >
          <Inbox size={18} />
        </button>
        )}
        <DownloadsButton onNotice={setBanner} />
        <button
          type="button"
          className="app-rail-btn"
          aria-label={tr(locale, "Settings")}
          title={
            updateInfo?.updateAvailable
              ? `${tr(locale, "Settings")} · v${updateInfo.latestVersion}`
              : tr(locale, "Settings")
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
