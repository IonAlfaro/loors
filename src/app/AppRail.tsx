/** The bar on the left edge: the modes of the app and its dialogs. */

import { isTauriDesktop } from "../lib/bridge";
import {
  Inbox,
  MessageSquare,
  Pin,
  Plus,
  Settings,
  Workflow,
} from "lucide-react";
import { DownloadsButton } from "../components/DownloadsButton";
import { LoorsMark } from "../components/LoorsMark";
import { CloudModelsChip, ModelStatusChip, useModelUses } from "./ModelStatusChip";
import type { StudioCtx } from "./useStudioState";
import { tr, translator } from "../translations/translate.ts";
import { useWorkflowShortcuts } from "../store/workflowShortcuts";
import { openLibraryWorkflow } from "../lib/openLibraryWorkflow";
import type { MiniApps } from "./miniapps/useMiniApps";
import { appIcons, readAppIcon } from "./miniapps/appIcons";
import { openWorkflowWithFeedback, useWorkflowOpening } from "./studio/workflowOpening";

export function AppRail({ ctx, miniapps }: { ctx: StudioCtx; miniapps: MiniApps }) {
  const { locale, t, setSettingsOpen, setInboxOpen, setSettingsTab, updateInfo, appMode, setAppMode, agentRunning, anyHarnessRunning, setBanner, setIoOpen, setLauncherOpen } = ctx;
  const newWorkflowLabel = tr(locale, "New workflow");
  const modelUses = useModelUses();
  const pins = useWorkflowShortcuts((s) => s.pins);
  const opening = useWorkflowOpening((state) => state.opening);
  const published = miniapps.apps.filter((app) => !app.hidden);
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
            onClick={() => { miniapps.setActive(null); setAppMode("agent"); }}
          >
            <MessageSquare size={18} />
            <span className="app-rail-label">{t("nav.agent")}</span>
            {agentRunning && <span className="app-rail-dot" />}
          </button>
          <button
            type="button"
            aria-haspopup="dialog"
            aria-label={t("nav.harnesses")}
            className={`app-rail-btn ${appMode === "harness" && !miniapps.active ? "active" : ""}`}
            title={`${t("nav.harnesses")} (Ctrl+2)`}
            onClick={() => { miniapps.setActive(null); setIoOpen(true); }}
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
            onClick={() => { miniapps.setActive(null); setLauncherOpen(true); }}
          >
            <Plus size={20} aria-hidden="true" />
          </button>
        </div>
        {pins.length > 0 && (
          <div className="app-rail-shortcuts" role="group" aria-label={tr(locale, "Pinned workflows")}>
            {pins.map((entry) => (
              <button
                key={entry.path}
                type="button"
                className="app-rail-btn"
                aria-label={tr(locale, "Open {name}", { name: entry.name })}
                title={entry.name}
                disabled={opening}
                onClick={async () => {
                  try {
                    await openWorkflowWithFeedback(async () => {
                      await openLibraryWorkflow(entry, translator(locale));
                      setAppMode("harness");
                    });
                  } catch (error) {
                    setBanner(error instanceof Error ? error.message : String(error));
                  }
                }}
              >
                <Pin size={16} aria-hidden="true" />
              </button>
            ))}
          </div>
        )}
        {published.length > 0 && (
          <div className="app-rail-shortcuts" role="group" aria-label={tr(locale, "Applications")}>
            {published.map((app) => {
              const AppIcon = appIcons[readAppIcon(app.design.icon)];
              return (
              <button key={app.id} type="button" className={`app-rail-btn${miniapps.active?.id === app.id ? " active" : ""}`}
                aria-pressed={miniapps.active?.id === app.id}
                aria-label={tr(locale, "Open {name}", { name: app.name })} title={app.name}
                disabled={opening}
                onClick={async () => {
                  try {
                    await openWorkflowWithFeedback(async () => {
                      await openLibraryWorkflow({ name: app.workflowName, path: app.workflowPath }, translator(locale));
                      setAppMode("harness");
                      miniapps.setActive(app);
                    });
                  } catch (error) {
                    setBanner(error instanceof Error ? error.message : String(error));
                  }
                }}>
                <AppIcon size={16} aria-hidden="true" />
              </button>
              );
            })}
          </div>
        )}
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
