/** Attachment controls shared by the Studio designers. */
import { FolderPlus, Paperclip, RefreshCw, X } from "lucide-react";
import type { Translate } from "../../translations/translate";
import { getAttachTag } from "./useArchitectChatState";
import type { useArchitectAttachments } from "./useArchitectAttachments";

type Attachments = ReturnType<typeof useArchitectAttachments>;

export function DesignerAttachmentTray({ attachments, L }: { attachments: Attachments; L: Translate }) {
  const { pendingAttachments, setPendingAttachments, stagingFiles } = attachments;
  if (!pendingAttachments.length && !stagingFiles) return null;
  return <div className="composer-attachments-tray architect-att-tray">
    {pendingAttachments.map((path) => {
      const badge = getAttachTag(path);
      return <span key={path} className="attachment-chip" title={path}>
        <span className={`attachment-ext-badge ${badge.cls}`}>{badge.tag}</span>
        <span className="truncate-text" style={{ maxWidth: 140 }}>{path.split(/[\\/]/).pop() ?? path}</span>
        <button type="button" title={L("Remove attachment")} aria-label={L("Remove attachment")}
          onClick={() => setPendingAttachments((previous) => previous.filter((item) => item !== path))}><X size={12} /></button>
      </span>;
    })}
    {stagingFiles && <span className="attachment-chip"><RefreshCw size={12} className="spin" />{L("Processing…")}</span>}
  </div>;
}

export function DesignerAttachmentControls({ attachments, L }: { attachments: Attachments; L: Translate }) {
  return <>
    <button type="button" className="composer-icon-pill" title={L("Attach files or images")}
      aria-label={L("Attach files or images")} onClick={() => void attachments.handlePickFiles()}><Paperclip size={14} /></button>
    <button type="button" className="composer-icon-pill" title={L("Attach a project folder")}
      aria-label={L("Attach a project folder")} onClick={() => void attachments.handlePickFolder()}><FolderPlus size={14} /></button>
  </>;
}
