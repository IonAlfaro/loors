import { PanelResizer } from "../PanelResizer";
import { useContextMenu, type ContextMenuItem } from "../ContextMenu";
import {
  Check,
  ChevronRight,
  Copy,
  Folder,
  FolderOpen,
  FolderPlus,
  MessageSquare,
  MoreHorizontal,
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
import { normWs, displaySessionTitle, formatRelativeAge } from "./agentHelpers";
import { useSidebarMinWidth } from "./useAgentWorkspaceLayout";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";

export function WorkspaceSidebar({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, t, sidebarWidth, setSidebarWidth, projects, collapsedProjects, setCollapsedProjects, confirmRemoveProj, setConfirmRemoveProj, session, runningSessionIds, chatMenuId, setChatMenuId, renamingId, setRenamingId, renamingDraft, setRenamingDraft, sidebarOpen, handleNewSession, handleSelectSession, handleRecoverSession, handleDeleteSession, handleTogglePinSession, handleStartRenameSession, handleCommitRenameSession, handleAddProject, handleRemoveProject, projectLabels, sidebarSessions, orphanSessions } = ctx;
  const contextMenu = useContextMenu();
  const es = locale === "es";
  // Same actions as the row's "…" menu, reachable with a right click.
  const chatMenuItems = (s: AgentSessionSummary): ContextMenuItem[] => {
    const isLive = runningSessionIds.includes(s.id);
    const items: ContextMenuItem[] = [];
    if (s.recoveryAvailable) {
      items.push({
        id: "recover", icon: <RefreshCw size={14} />, onSelect: () => void handleRecoverSession(s.id),
        label: es ? "Recuperar copia como conversación nueva" : "Recover backup as new conversation",
      });
    }
    items.push(
      {
        id: "pin", disabled: isLive, icon: s.pinned ? <PinOff size={14} /> : <Pin size={14} />,
        label: s.pinned ? (es ? "Desfijar" : "Unpin") : (es ? "Fijar" : "Pin"),
        onSelect: () => void handleTogglePinSession(s.id),
      },
      { id: "rename", disabled: isLive, icon: <Pencil size={14} />, label: es ? "Renombrar" : "Rename", onSelect: () => handleStartRenameSession(s) },
      {
        id: "delete", disabled: isLive, danger: true, separatorBefore: true, icon: <Trash2 size={14} />,
        label: es ? "Eliminar" : "Delete",
        onSelect: () => void handleDeleteSession({ stopPropagation() {} } as React.MouseEvent, s.id),
      },
    );
    return items;
  };
  const projectMenuItems = (projPath: string, projName: string): ContextMenuItem[] => [
    { id: "new", icon: <Plus size={14} />, label: es ? `Nueva conversación en ${projName}` : `New conversation in ${projName}`, onSelect: () => handleNewSession(projPath) },
    {
      id: "copy", icon: <Copy size={14} />, label: es ? "Copiar ruta" : "Copy path",
      onSelect: () => void navigator.clipboard?.writeText(projPath).catch(() => undefined),
    },
    // Removing a project also deletes its conversations: this only arms the inline confirmation.
    { id: "remove", danger: true, separatorBefore: true, icon: <Trash2 size={14} />, label: es ? "Quitar proyecto…" : "Remove project…", onSelect: () => setConfirmRemoveProj(projPath) },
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
                {orphanSessions.map((s) => {
                  const isCurrent = s.id === session.id;
                  const isLive = runningSessionIds.includes(s.id);
                  const isRenaming = renamingId === s.id;
                  const isMenuOpen = chatMenuId === s.id;
                  return (
                    <div
                      key={s.id}
                      className={`project-chat-pill ${isCurrent ? "active" : ""} ${isMenuOpen ? "menu-open" : ""}`}
                      onContextMenu={(event) => contextMenu.open(event, chatMenuItems(s))}
                      onClick={() => {
                        if (!isRenaming) void handleSelectSession(s.id);
                      }}
                    >
                      {s.pinned ? (
                        <Pin size={12} className="u-accent-fg u-shrink-0" />
                      ) : (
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
                          title={locale === "es" ? "Opciones" : "Options"}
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
                                <span>{locale === "es" ? "Recuperar copia como conversación nueva" : "Recover backup as new conversation"}</span>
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
                                ? locale === "es" ? "Desfijar" : "Unpin"
                                : locale === "es" ? "Fijar" : "Pin"}
                            </span>
                          </button>
                          <button
                            type="button"
                            className="chat-row-menu-item"
                            disabled={isLive} onClick={() => handleStartRenameSession(s)}
                          >
                            <Pencil size={12} />
                            <span>{locale === "es" ? "Renombrar" : "Rename"}</span>
                          </button>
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
                            <span>{locale === "es" ? "Eliminar" : "Delete"}</span>
                          </button>
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}

            <div className="projects-section-bar">
              <span className="projects-title">
                {locale === "es" ? "Proyectos" : "Projects"}
              </span>
              <button
                type="button"
                className="icon-btn"
                title={locale === "es" ? "Añadir carpeta de proyecto" : "Add project folder"}
                aria-label={locale === "es" ? "Añadir carpeta de proyecto" : "Add project folder"}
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
                            (locale === "es" ? "Nueva sesión" : "New session"),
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
                          title={locale === "es" ? `Nueva conversación en ${projName}` : `New conversation in ${projName}`}
                          aria-label={locale === "es" ? `Nueva conversación en ${projName}` : `New conversation in ${projName}`}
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
                                locale === "es"
                                  ? "Confirmar: quitar proyecto y borrar sus conversaciones (no borra archivos en disco)"
                                  : "Confirm: remove project and delete its conversations (disk files are kept)"
                              }
                              onClick={(e) => handleRemoveProject(e, projPath)}
                            >
                              <Check size={12} />
                            </button>
                            <button
                              type="button"
                              className="icon-btn"
                              title={locale === "es" ? "Cancelar" : "Cancel"}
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
                              locale === "es"
                                ? "Quitar proyecto y sus conversaciones"
                                : "Remove project and its conversations"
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
                            {locale === "es"
                              ? "Sin conversaciones aún"
                              : "No conversations yet"}
                          </button>
                        ) : (
                          chatList.map((s) => {
                            const isCurrent = s.id === session.id;
                            const isLive = runningSessionIds.includes(s.id);
                            const isRenaming = renamingId === s.id;
                            const isMenuOpen = chatMenuId === s.id;
                            const isSaved = savedChats.some((saved) => saved.id === s.id);
                            return (
                              <div
                                key={s.id}
                                className={`project-chat-pill ${isCurrent ? "active" : ""} ${isMenuOpen ? "menu-open" : ""}`}
                                onContextMenu={(event) => contextMenu.open(event, chatMenuItems(s))}
                                onClick={() => {
                                  if (!isRenaming && (hasCurrentInSaved || !isCurrent)) {
                                    void handleSelectSession(s.id);
                                  }
                                }}
                              >
                                {s.pinned && (
                                  <Pin size={12} className="u-accent-fg u-shrink-0" />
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
                                    title={locale === "es" ? "Opciones" : "Options"}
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
                                          <span>{locale === "es" ? "Recuperar copia como conversación nueva" : "Recover backup as new conversation"}</span>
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
                                          ? locale === "es" ? "Desfijar" : "Unpin"
                                          : locale === "es" ? "Fijar" : "Pin"}
                                      </span>
                                    </button>
                                    <button
                                      type="button"
                                      className="chat-row-menu-item"
                                      disabled={isLive} onClick={() => handleStartRenameSession(s)}
                                    >
                                      <Pencil size={12} />
                                      <span>{locale === "es" ? "Renombrar" : "Rename"}</span>
                                    </button>
                                    {isSaved && (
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
                                        <span>{locale === "es" ? "Eliminar" : "Delete"}</span>
                                      </button>
                                    )}
                                  </div>
                                )}
                              </div>
                            );
                          })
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
            label={locale === "es" ? "Ajustar panel izquierdo" : "Resize left panel"}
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
