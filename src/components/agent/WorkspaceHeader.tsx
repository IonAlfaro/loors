import { PanelToggle } from "../PanelToggle";
import { displaySessionTitle } from "./agentHelpers";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";

export function WorkspaceHeader({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, session, setSession, isCurrentRunning, persistSession, activeWsShort, headerExtras } = ctx;
  return (
    <>
        <div className="agent-session-header">
          <PanelToggle side="left" locale={locale} />
          <div className="agent-session-identity">
            <span
              className="header-crumb truncate-text"
              title={session.workspace && session.workspace !== "." ? session.workspace : (locale === "es" ? "Sin proyecto enlazado" : "No linked project")}
            >
              {activeWsShort}
            </span>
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
            <PanelToggle side="right" locale={locale} />
          </div>
        </div>
    </>
  );
}
