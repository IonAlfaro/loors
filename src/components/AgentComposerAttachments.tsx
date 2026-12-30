/** The files that will go with the next message. */

import { Pin, RefreshCw, X } from "lucide-react";
import { getAttachmentBadge } from "./AgentUserMessage";
import { tr, type Locale } from "../translations/translate.ts";

export function AgentComposerAttachments({ pendingAttachments, pinnedFiles, stagingFiles, locale, onRemove, onUnpin }: {
  pendingAttachments: string[];
  pinnedFiles: string[];
  stagingFiles: boolean;
  locale: Locale;
  onRemove: (path: string) => void;
  onUnpin: (path: string) => void;
}) {
  return <>{(pendingAttachments.length > 0 || pinnedFiles.length > 0 || stagingFiles) && (
                <div className="composer-attachments-tray">
                  {pendingAttachments.map((att) => {
                    const badge = getAttachmentBadge(att);
                    const name = att.split(/[\\/]/).pop() ?? att;
                    return (
                      <span key={att} className="attachment-chip" title={att}>
                        <span className={`attachment-ext-badge ${badge.cls}`}>
                          {badge.tag}
                        </span>
                        <span className="truncate-text" style={{ maxWidth: 160 }}>
                          {name}
                        </span>
                        <button
                          type="button"
                          title={tr(locale, "Remove attachment")}
                          onClick={() =>
                            onRemove(att)
                          }
                        >
                          <X size={12} />
                        </button>
                      </span>
                    );
                  })}
                  {pinnedFiles.map((rel) => (
                    <span key={`pin-${rel}`} className="pinned-chip" title={`${tr(locale, "Pinned project file")}: ${rel}`}>
                      <Pin size={12} />
                      <span className="truncate-text" style={{ maxWidth: 150 }}>
                        {rel.split("/").pop()}
                      </span>
                      <button
                        type="button"
                        title={tr(locale, "Unpin project file")}
                        onClick={() => onUnpin(rel)}
                      >
                        <X size={12} />
                      </button>
                    </span>
                  ))}
                  {stagingFiles && (
                    <span className="attachment-chip">
                      <RefreshCw size={12} className="spin" />
                      <span>{tr(locale, "Processing file…")}</span>
                    </span>
                  )}
                </div>
              )}</>;
}
