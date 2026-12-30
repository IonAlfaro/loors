/** The menu that attaches files to a message or pins files of the project. */

import { Check, FileText, Paperclip, Plus, Search } from "lucide-react";
import { tr } from "../../../translations/translate.ts";
import type { AgentWorkspaceCtx } from "../useAgentWorkspaceState";

export function AttachMenu({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const {
    attachMenuRef,
    attachMenuOpen,
    locale,
    setAttachMenuOpen,
    handlePickAttachFiles,
    pinQuery,
    handleSearchPin,
    pinResults,
    session,
    togglePinFile,
  } = ctx;
  return (
    <div className="composer-model-wrap" ref={attachMenuRef}>
      <button
        type="button"
        className={`composer-plus-btn ${attachMenuOpen ? "active" : ""}`}
        aria-label={tr(locale, "Attach files")}
        title={tr(locale, "Attach files")}
        aria-expanded={attachMenuOpen}
        onClick={() => setAttachMenuOpen((v) => !v)}
      >
        <Plus size={14} />
      </button>

      {attachMenuOpen && (
        <div className="composer-pin-popover">
          <button
            type="button"
            className="attach-menu-action"
            onClick={() => {
              setAttachMenuOpen(false);
              void handlePickAttachFiles();
            }}
          >
            <Paperclip size={14} />
            <span>
              {tr(locale, "Choose files…")}
            </span>
          </button>
          <p className="attachment-help">
            {tr(locale, "Drop files into the chat or paste a screenshot with Ctrl+V.")}
          </p>
          <div className="model-pop-search">
            <Search size={14} />
            <input
              type="text"
              autoFocus
              placeholder={
                tr(locale, "Pin a project file…")
              }
              value={pinQuery}
              onChange={(e) => void handleSearchPin(e.target.value)}
            />
          </div>
          <div className="composer-pin-results">
            {pinResults.length === 0 ? (
              <div className="muted-empty" style={{ padding: 10 }}>
                {!session.workspace || session.workspace === "."
                  ? (tr(locale, "This conversation has no project. Pick one in the sidebar to pin its files."))
                  : tr(locale, "No matching files in this project.")}
              </div>
            ) : (
              pinResults.map((rel) => {
                const pinned = session.pinnedFiles.includes(rel);
                return (
                  <button
                    key={rel}
                    type="button"
                    className={`pin-result-item ${pinned ? "is-pinned" : ""}`}
                    onClick={() => togglePinFile(rel)}
                  >
                    <FileText size={12} />
                    <span className="truncate-text u-flex-1">
                      {rel}
                    </span>
                    {pinned && <Check size={12} />}
                  </button>
                );
              })
            )}
          </div>
        </div>
      )}
    </div>
  );
}
