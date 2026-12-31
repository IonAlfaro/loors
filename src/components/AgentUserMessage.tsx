/** One message of the person, with its attachments. */

import { memo, useState, type CSSProperties } from "react";
import { Copy, GitBranch, RotateCcw, Undo2 } from "lucide-react";
import { hasTextSelection, useContextMenu, type ContextMenuItem } from "./ContextMenu";
import type { AgentChatMessage } from "../types/graph";
import { BG_NOTICE_MARKER } from "./agent/backgroundTasks";
import { tr, type Locale } from "../translations/translate.ts";

export function getAttachmentBadge(pathOrName: string): { tag: string; cls: string } {
  const lower = pathOrName.toLowerCase();
  if (lower.endsWith(".pdf")) return { tag: "PDF", cls: "att-pdf" };
  if (/\.(docx?|odt)$/.test(lower)) return { tag: "DOC", cls: "att-doc" };
  if (/\.(xlsx?|csv)$/.test(lower)) return { tag: "XLS", cls: "att-xls" };
  if (/\.pptx?$/.test(lower)) return { tag: "PPT", cls: "att-doc" };
  if (lower.endsWith(".epub")) return { tag: "EPUB", cls: "att-doc" };
  if (/\.(png|jpe?g|webp|gif|bmp)$/i.test(lower)) return { tag: "IMG", cls: "att-img" };
  const ext = lower.split(".").pop();
  return {
    tag: ext && ext.length <= 5 ? ext.toUpperCase() : "FILE",
    cls: "att-file",
  };
}

/** Where to go from an earlier message: back to it, with or without the files, or on in another conversation. */
export type FromMessage = "files" | "conversation" | "fork";

export const AgentUserMessage = memo(function AgentUserMessage({ msg, index, live = false, locale, canRetry, deferred, onRetry, onFrom, editsAfter = false }: {
  msg: AgentChatMessage;
  /** Its place in the conversation, for the marks at the side (TurnNav). */
  index?: number;
  /** Sent just now: it comes in moving, unlike the ones already in the conversation. */
  live?: boolean;
  locale: Locale;
  canRetry: boolean;
  deferred: boolean;
  onRetry: (msg: AgentChatMessage) => void;
  /** Missing while the agent works. */
  onFrom?: (msg: AgentChatMessage, where: FromMessage) => void;
  /** The agent edited files after this message. */
  editsAfter?: boolean;
}) {
  const historyStyle: CSSProperties | undefined = deferred ? { contentVisibility: "auto", containIntrinsicSize: "auto 160px" } : undefined;
  const contextMenu = useContextMenu();
  const [entering] = useState(live);
  if (msg.content.startsWith(BG_NOTICE_MARKER)) {
    const field = (name: string) => msg.content.match(new RegExp(`^${name}: (.*)$`, "m"))?.[1] ?? "";
    return (
      <div className="agent-bg-notice" style={historyStyle}>
        <details>
          <summary>{tr(locale, "Background task finished")} · <code>{field("command")}</code> · {field("result")}</summary>
          <pre>{msg.content.split("--- last lines ---\n").slice(1).join("")}</pre>
        </details>
      </div>
    );
  }
  const from: ContextMenuItem[] = !onFrom ? [] : [
    ...(editsAfter ? [{ id: "files", icon: <Undo2 size={14} />, label: tr(locale, "Go back here and undo the file changes"), onSelect: () => onFrom(msg, "files") }] : []),
    {
      id: "conversation", icon: <Undo2 size={14} />, onSelect: () => onFrom(msg, "conversation"),
      label: editsAfter ? tr(locale, "Go back here and keep the files") : tr(locale, "Go back here"),
    },
    { id: "fork", icon: <GitBranch size={14} />, label: tr(locale, "Go on from here in a new conversation"), onSelect: () => onFrom(msg, "fork") },
  ];
  return (
    <div className={`agent-user-row${entering ? " is-entering" : ""}`} data-index={index} style={historyStyle}
      onContextMenu={(event) => {
        if (hasTextSelection()) return;
        contextMenu.open(event, [
          {
            id: "copy", icon: <Copy size={14} />, label: tr(locale, "Copy message"),
            disabled: !msg.content, onSelect: () => void navigator.clipboard?.writeText(msg.content).catch(() => undefined),
          },
          ...(canRetry ? [{ id: "retry", icon: <RotateCcw size={14} />, label: tr(locale, "Retry"), onSelect: () => onRetry(msg) }] : []),
          ...from.map((item, at) => ({ ...item, separatorBefore: at === 0 })),
        ]);
      }}>
      {contextMenu.menu}
      {from.length > 0 && (
        <button type="button" className="micro-action-btn agent-user-from" aria-haspopup="menu"
          title={tr(locale, "Go back or fork")} aria-label={tr(locale, "Go back or fork")}
          onClick={(event) => contextMenu.open(event, from)}>
          <Undo2 size={13} />
        </button>
      )}
                      <div className="agent-user-bubble">
                        {msg.attachments && msg.attachments.length > 0 && (
                          <div className="user-msg-attachments">
                            {msg.attachments.map((att) => {
                              const badge = getAttachmentBadge(att);
                              const name = att.split(/[\\/]/).pop() ?? att;
                              return (
                                <span key={att} className="attachment-chip sent" title={att}>
                                  <span className={`attachment-ext-badge ${badge.cls}`}>
                                    {badge.tag}
                                  </span>
                                  <span className="truncate-text">{name}</span>
                                </span>
                              );
                            })}
                          </div>
                        )}
                        {msg.content && (
                          <div className="agent-msg-text">{msg.content}</div>
                        )}
                        {canRetry && (
                          <button
                            type="button"
                            className="micro-action-btn"
                            title={tr(locale, "Retry this message")}
                            onClick={() => onRetry(msg)}
                          >
                            <RotateCcw size={12} />
                            <span>{tr(locale, "Retry")}</span>
                          </button>
                        )}
                      </div>
                    </div>
  );
});
