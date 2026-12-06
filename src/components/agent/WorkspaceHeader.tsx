import { Folder, GitBranch, Globe } from "lucide-react";
import { displaySessionTitle } from "./agentHelpers";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";

export function WorkspaceHeader({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, t, session, setSession, rightPanelTab, liveBrowserFrame, rightPanelOpen, isCurrentRunning, persistSession, handlePickWorkspace, handleOpenRightTab, activeWsShort, headerExtras } = ctx;
  return (
    <>
        <div className="agent-session-header">
          <div className="agent-session-identity">
            <button
              type="button"
              className="header-crumb-btn truncate-text"
              title={session.workspace && session.workspace !== "." ? session.workspace : (locale === "es" ? "Elegir proyecto" : "Choose project")}
              onClick={() => void handlePickWorkspace()}
            >
              {activeWsShort}
            </button>
            <span className="header-crumb-sep">/</span>
            <input
              className="session-title-input"
              aria-label={locale === "es" ? "Título de la conversación" : "Conversation title"}
              value={displaySessionTitle(session.title, locale)}
              disabled={isCurrentRunning} onChange={(e) => setSession({ ...session, title: e.target.value })}
              onBlur={() => void persistSession(session)}
            />
          </div>
          <div className="agent-session-actions">
            {headerExtras}
            <div className="workbench-tab-group">
              <button
                type="button"
                className={`workbench-tab-btn ${rightPanelOpen && rightPanelTab === "files" ? "active" : ""}`}
                onClick={() => void handleOpenRightTab("files")}
                title={t("agent.files")}
                aria-pressed={rightPanelOpen && rightPanelTab === "files"}
              >
                <Folder size={14} />
                <span>{t("agent.files")}</span>
              </button>
              <button
                type="button"
                className={`workbench-tab-btn ${rightPanelOpen && rightPanelTab === "diff" ? "active" : ""}`}
                aria-pressed={rightPanelOpen && rightPanelTab === "diff"}
                title={t("agent.diff")}
                onClick={() => void handleOpenRightTab("diff")}
              >
                <GitBranch size={14} />
                <span>{t("agent.diff")}</span>
              </button>
              <button
                type="button"
                className={`workbench-tab-btn ${rightPanelOpen && rightPanelTab === "browser" ? "active" : ""}`}
                aria-pressed={rightPanelOpen && rightPanelTab === "browser"}
                title={t("agent.browser")}
                onClick={() => void handleOpenRightTab("browser")}
              >
                <Globe size={14} />
                <span>{t("agent.browser")}</span>
                {liveBrowserFrame && <span className="mode-live-dot" />}
              </button>
            </div>
          </div>
        </div>
    </>
  );
}
