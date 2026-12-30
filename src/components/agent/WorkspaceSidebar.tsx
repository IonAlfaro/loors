/** Projects and conversations of Agent Mode. */

import { PanelResizer } from "../PanelResizer";
import { useContextMenu, type ContextMenuItem } from "../ContextMenu";
import {
  Check,
  ChevronRight,
  Copy,
  Folder,
  FolderOpen,
  FolderPlus,
  Pencil,
  Pin,
  PinOff,
  Plus,
  RefreshCw,
  Trash2,
  X,
} from "lucide-react";
import { ChatState, chatState, topChatState } from "./ChatState";
import { type AgentSessionSummary } from "../../types/graph";
import { normWs } from "./agentHelpers";
import { ChatRow } from "./WorkspaceChatRow";
import { useSidebarMinWidth } from "./useAgentWorkspaceLayout";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";
import { tr } from "../../translations/translate.ts";

export function WorkspaceSidebar({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, t, sidebarWidth, setSidebarWidth, projects, collapsedProjects, setCollapsedProjects, confirmRemoveProj, setConfirmRemoveProj, session, runningSessionIds, sidebarOpen, handleNewSession, handleRecoverSession, handleDeleteSession, handleTogglePinSession, handleStartRenameSession, handleAddProject, handleRemoveProject, projectLabels, sidebarSessions, orphanSessions } = ctx;
  const contextMenu = useContextMenu();
  // Same actions as the row's "…" menu, reachable with a right click.
  const chatMenuItems = (s: AgentSessionSummary): ContextMenuItem[] => {
    const isLive = runningSessionIds.includes(s.id);
    const items: ContextMenuItem[] = [];
    if (s.recoveryAvailable) {
      items.push({
        id: "recover", icon: <RefreshCw size={14} />, onSelect: () => void handleRecoverSession(s.id),
        label: tr(locale, "Recover backup as new conversation"),
      });
    }
    items.push(
      {
        id: "pin", disabled: isLive, icon: s.pinned ? <PinOff size={14} /> : <Pin size={14} />,
        label: s.pinned ? (tr(locale, "Unpin")) : (tr(locale, "Pin")),
        onSelect: () => void handleTogglePinSession(s.id),
      },
      { id: "rename", disabled: isLive, icon: <Pencil size={14} />, label: tr(locale, "Rename"), onSelect: () => handleStartRenameSession(s) },
      {
        id: "delete", disabled: isLive, danger: true, separatorBefore: true, icon: <Trash2 size={14} />,
        label: tr(locale, "Delete"),
        onSelect: () => void handleDeleteSession({ stopPropagation() {} } as React.MouseEvent, s.id),
      },
    );
    return items;
  };
  const projectMenuItems = (projPath: string, projName: string): ContextMenuItem[] => [
    { id: "new", icon: <Plus size={14} />, label: tr(locale, "New conversation in {projName}", { projName }), onSelect: () => handleNewSession(projPath) },
    {
      id: "copy", icon: <Copy size={14} />, label: tr(locale, "Copy path"),
      onSelect: () => void navigator.clipboard?.writeText(projPath).catch(() => undefined),
    },
    // Removing a project also deletes its conversations: this only arms the inline confirmation.
    { id: "remove", danger: true, separatorBefore: true, icon: <Trash2 size={14} />, label: tr(locale, "Remove project…"), onSelect: () => setConfirmRemoveProj(projPath) },
  ];
  const { labelRef, minWidth } = useSidebarMinWidth(sidebarOpen);
  const width = Math.max(sidebarWidth, minWidth);
  return (
    <>
      {sidebarOpen && (
        <>
          <aside
            className="agent-sidebar"
            style={{ width, minWidth: width }}
          >
          <div className="sidebar-top-action">
            <button
              type="button"
              className={`sidebar-new-conv-btn${session.messages.length === 0 ? " is-secondary" : ""}`}
              onClick={() => handleNewSession("")}
            >
              <Plus size={14} />
              <span ref={labelRef} className="sidebar-new-conv-label">{t("agent.newConversation")}</span>
            </button>
          </div>

          <div className="projects-tree-scroll">
            {orphanSessions.length > 0 && (
              <div className="standalone-chats-block">
                {orphanSessions.map((s) => (
                  <ChatRow key={s.id} ctx={ctx} chat={s} plainIcon canDelete canSelect
                    onContextMenu={(event) => contextMenu.open(event, chatMenuItems(s))} />
                ))}
              </div>
            )}

            <div className="projects-section-bar">
              <span className="projects-title">
                {tr(locale, "Projects")}
              </span>
              <button
                type="button"
                className="icon-btn"
                title={tr(locale, "Add project folder")}
                aria-label={tr(locale, "Add project folder")}
                onClick={() => void handleAddProject()}
              >
                <FolderPlus size={14} />
              </button>
            </div>
            {projects.length === 0 ? (
              <div className="projects-empty-cta">
                <button
                  type="button"
                  className={`ws-selector-card ${!session.workspace || session.workspace === "." ? "unset" : ""}`}
                  onClick={() => void handleAddProject()}
                >
                  <FolderPlus size={14} />
                  <span>{t("agent.addFirstProject")}</span>
                </button>
              </div>
            ) : (
              projects.map((projPath) => {
                const key = normWs(projPath);
                const projName =
                  projPath.split(/[\\/]/).filter(Boolean).pop() || projPath;
                const isActiveProj = normWs(session.workspace) === key;
                const isProjCollapsed = Boolean(collapsedProjects[key]);

                const savedChats = sidebarSessions.filter(
                  (s) => normWs(s.workspace) === key
                );
                const hasCurrentInSaved = savedChats.some(
                  (s) => s.id === session.id
                );
                const chatList: AgentSessionSummary[] =
                  isActiveProj && !hasCurrentInSaved
                    ? [
                        {
                          id: session.id,
                          title:
                            session.title ||
                            (tr(locale, "New session")),
                          workspace: projPath,
                          updatedAt: session.updatedAt,
                          messageCount: session.messages.length,
                          permissionMode: session.permissionMode,
                        },
                        ...savedChats,
                      ]
                    : savedChats;
                const foldedState = isProjCollapsed ? topChatState(chatList.map((s) => chatState(ctx, s.id))) : null;

                return (
                  <div key={key} className="project-group">
                    <div
                      className={`project-group-header ${isActiveProj ? "is-active" : ""} ${isProjCollapsed ? "is-collapsed" : ""}`}
                      title={projPath}
                      aria-expanded={!isProjCollapsed}
                      onContextMenu={(event) => contextMenu.open(event, projectMenuItems(projPath, projName))}
                      onClick={() =>
                        setCollapsedProjects((prev) => ({
                          ...prev,
                          [key]: !prev[key],
                        }))
                      }
                    >
                      <ChevronRight size={12} className="project-chevron" aria-hidden="true" />
                      <span className="project-folder-icon">
                        {isActiveProj ? <FolderOpen size={14} /> : <Folder size={14} />}
                      </span>
                      <span className="project-group-name truncate-text">
                        {projectLabels.get(projPath) ?? projName}
                      </span>
                      {foldedState && <ChatState kind={foldedState} locale={locale} />}
                      <div className="project-group-actions">
                        <button
                          type="button"
                          className="icon-btn"
                          title={tr(locale, "New conversation in {projName}", { projName })}
                          aria-label={tr(locale, "New conversation in {projName}", { projName })}
                          onClick={(e) => {
                            e.stopPropagation();
                            handleNewSession(projPath);
                          }}
                        >
                          <Plus size={14} />
                        </button>
                        {confirmRemoveProj === projPath ? (
                          <>
                            <button
                              type="button"
                              className="icon-btn danger-hover u-danger"
                              title={
                                tr(locale, "Confirm: remove project and delete its conversations (disk files are kept)")
                              }
                              onClick={(e) => handleRemoveProject(e, projPath)}
                            >
                              <Check size={12} />
                            </button>
                            <button
                              type="button"
                              className="icon-btn"
                              title={tr(locale, "Cancel")}
                              onClick={(e) => {
                                e.stopPropagation();
                                setConfirmRemoveProj(null);
                              }}
                            >
                              <X size={12} />
                            </button>
                          </>
                        ) : (
                          <button
                            type="button"
                            className="icon-btn danger-hover"
                            title={
                              tr(locale, "Remove project and its conversations")
                            }
                            onClick={(e) => {
                              e.stopPropagation();
                              setConfirmRemoveProj(projPath);
                            }}
                          >
                            <Trash2 size={12} />
                          </button>
                        )}
                      </div>
                    </div>

                    {!isProjCollapsed && (
                      <div className="project-chats-list">
                        {chatList.length === 0 ? (
                          <button
                            type="button"
                            className="project-empty-chats"
                            onClick={() => handleNewSession(projPath)}
                          >
                            {tr(locale, "No conversations yet")}
                          </button>
                        ) : (
                          chatList.map((s) => (
                            <ChatRow key={s.id} ctx={ctx} chat={s}
                              canDelete={savedChats.some((saved) => saved.id === s.id)}
                              canSelect={hasCurrentInSaved || s.id !== session.id}
                              onContextMenu={(event) => contextMenu.open(event, chatMenuItems(s))} />
                          ))
                        )}
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
          </aside>
          <PanelResizer
            label={tr(locale, "Resize left panel")}
            side="left"
            width={width}
            min={minWidth}
            max={420}
            defaultWidth={252}
            storageKey="loors_agent_left_w"
            onResize={setSidebarWidth}
          />
        </>
      )}
      {contextMenu.menu}
    </>
  );
}
