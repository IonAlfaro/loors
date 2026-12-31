import type { MouseEvent } from "react";
import { GitBranch, MessageSquare, MoreHorizontal, Pencil, Pin, PinOff, RefreshCw, Trash2, Workflow } from "lucide-react";
import { ChatState, chatState } from "./ChatState";
import { type AgentSessionSummary } from "../../types/graph";
import { displaySessionTitle, formatRelativeAge } from "./agentHelpers";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";
import { tr } from "../../translations/translate.ts";

/** A conversation in the sidebar, with its state and its "…" menu. */
export function ChatRow({ ctx, chat: s, plainIcon = false, canDelete, canSelect, onContextMenu }: {
  ctx: AgentWorkspaceCtx;
  chat: AgentSessionSummary;
  /** Shows an icon also when it is not pinned: conversations outside a project. */
  plainIcon?: boolean;
  /** A new conversation that has not been saved yet has nothing to delete. */
  canDelete: boolean;
  canSelect: boolean;
  onContextMenu: (event: MouseEvent) => void;
}) {
  const { locale, session, runningSessionIds, chatMenuId, setChatMenuId, renamingId, setRenamingId, renamingDraft, setRenamingDraft, handleSelectSession, handleRecoverSession, handleSessionAsWorkflow, goFromMessage, handleDeleteSession, handleTogglePinSession, handleStartRenameSession, handleCommitRenameSession } = ctx;
  const isCurrent = s.id === session.id;
  const isLive = runningSessionIds.includes(s.id);
  const isRenaming = renamingId === s.id;
  const isMenuOpen = chatMenuId === s.id;
  return (
    <div
      className={`project-chat-pill ${isCurrent ? "active" : ""} ${isMenuOpen ? "menu-open" : ""}`}
      onContextMenu={onContextMenu}
      onClick={() => {
        if (!isRenaming && canSelect) void handleSelectSession(s.id);
      }}
    >
      {s.pinned ? (
        <Pin size={12} className="u-accent-fg u-shrink-0" />
      ) : plainIcon && (
        <MessageSquare size={12} className="u-subtle u-shrink-0" />
      )}
      {isRenaming ? (
        <input
          type="text"
          autoFocus
          className="chat-rename-input"
          value={renamingDraft}
          onClick={(e) => e.stopPropagation()}
          onChange={(e) => setRenamingDraft(e.target.value)}
          onBlur={() => void handleCommitRenameSession(s.id)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.currentTarget.blur();
            } else if (e.key === "Escape") {
              setRenamingId(null);
            }
          }}
        />
      ) : (
        <button type="button" aria-current={isCurrent ? "true" : undefined} className="project-chat-title truncate-text">
          {displaySessionTitle(s.title, locale)}
        </button>
      )}
      <span className="project-chat-right">
        {chatState(ctx, s.id) ? (
          <ChatState kind={chatState(ctx, s.id)!} locale={locale} />
        ) : (
          <span className="project-chat-age tabular-nums">
            {formatRelativeAge(s.updatedAt, locale)}
          </span>
        )}
        <button
          type="button"
          className="chat-more-btn icon-btn"
          title={tr(locale, "Options")}
          onClick={(e) => {
            e.stopPropagation();
            setChatMenuId(isMenuOpen ? null : s.id);
          }}
        >
          <MoreHorizontal size={14} />
        </button>
      </span>
      {isMenuOpen && (
        <div
          className="chat-row-menu"
          onClick={(e) => e.stopPropagation()}
        >
          {s.recoveryAvailable && (
              <button type="button" className="chat-row-menu-item" onClick={() => void handleRecoverSession(s.id)}>
                <RefreshCw size={12} />
                <span>{tr(locale, "Recover backup as new conversation")}</span>
              </button>
            )}
          <button
            type="button"
            className="chat-row-menu-item"
            disabled={isLive} onClick={() => void handleTogglePinSession(s.id)}
          >
            {s.pinned ? <PinOff size={12} /> : <Pin size={12} />}
            <span>
              {s.pinned
                ? tr(locale, "Unpin")
                : tr(locale, "Pin")}
            </span>
          </button>
          <button
            type="button"
            className="chat-row-menu-item"
            disabled={isLive} onClick={() => handleStartRenameSession(s)}
          >
            <Pencil size={12} />
            <span>{tr(locale, "Rename")}</span>
          </button>
          {canDelete && (
            <button
              type="button"
              className="chat-row-menu-item"
              disabled={isLive} onClick={() => void goFromMessage("fork", s.id)}
            >
              <GitBranch size={12} />
              <span>{tr(locale, "Duplicate")}</span>
            </button>
          )}
          {canDelete && (
            <button
              type="button"
              className="chat-row-menu-item"
              disabled={isLive} onClick={() => void handleSessionAsWorkflow(s.id)}
            >
              <Workflow size={12} />
              <span>{tr(locale, "Turn into a workflow")}</span>
            </button>
          )}
          {canDelete && (
            <button
              type="button"
              className="chat-row-menu-item danger"
              disabled={isLive}
              onClick={(e) => {
                setChatMenuId(null);
                void handleDeleteSession(e, s.id);
              }}
            >
              <Trash2 size={12} />
              <span>{tr(locale, "Delete")}</span>
            </button>
          )}
        </div>
      )}
    </div>
  );
}
