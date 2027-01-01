/** The chat of the Workflow Designer. */

import { NODE_BLUEPRINTS, type LoorsNodeKind } from "../types/graph";
import { Trash2 } from "lucide-react";
import { ArchitectEmptyState } from "./architectChat/ArchitectEmptyState";
import { ArchitectMessages } from "./architectChat/ArchitectMessages";
import { ArchitectPending } from "./architectChat/ArchitectPending";
import { DesignerError, DesignerMessages, DesignerPanel } from "./architectChat/DesignerPanel";
import { ArchitectComposer } from "./architectChat/ArchitectComposer";
import { MessageQueueTray } from "./ChatActivity";
import { useArchitectChatState, type ArchitectChatProps } from "./architectChat/useArchitectChatState";
import { tr } from "../translations/translate.ts";

export function ArchitectChat({ open, onApplyGraph }: ArchitectChatProps) {
  const state = useArchitectChatState({ open, onApplyGraph });
  const {
    locale,
    activeTabId,
    setMessages,
    messages,
    sending,
    queue,
    setQueue,
    nextQueued,
    isDraggingOver,
    setIsDraggingOver,
    error,
    listRef,
    stickToBottomRef,
    stageExternalFiles,
    sendPrompt,
    buildNodeExplainPrompt,
  } = state;
  if (!open) return null;
  return (
    <DesignerPanel
      className={isDraggingOver ? "is-drop-active" : ""}
      onDragOver={(e) => {
        e.preventDefault();
        setIsDraggingOver(true);
      }}
      onDragLeave={() => setIsDraggingOver(false)}
      onDrop={(e) => {
        e.preventDefault();
        setIsDraggingOver(false);
        const droppedKind = e.dataTransfer?.getData("application/loors-node-kind") as LoorsNodeKind;
        if (droppedKind && NODE_BLUEPRINTS[droppedKind]) {
          void sendPrompt(buildNodeExplainPrompt(droppedKind), []);
          return;
        }
        if (e.dataTransfer?.files && e.dataTransfer.files.length > 0) {
          void stageExternalFiles(e.dataTransfer.files);
        }
      }}
    >
      {messages.length > 0 && (
        <div className="architect-subhead">
          <button
            type="button"
            className="icon-btn"
            aria-label={tr(locale, "Clear conversation")}
            title={tr(locale, "Clear conversation")}
            onClick={() => setMessages((prev) => prev.filter((m) => m.tabId !== activeTabId))}
          >
            <Trash2 size={14} />
          </button>
        </div>
      )}

      <DesignerMessages
        ref={listRef}
        onScroll={() => {
          const el = listRef.current;
          if (!el) return;
          stickToBottomRef.current =
            el.scrollHeight - el.scrollTop - el.clientHeight < 48;
        }}
      >
          <ArchitectEmptyState s={state} />
          <ArchitectMessages s={state} />
          <ArchitectPending s={state} />
        {error && <DesignerError>{error}</DesignerError>}
      </DesignerMessages>

      <MessageQueueTray
        items={queue.filter((item) => item.tabId === activeTabId)}
        isBusy={sending}
        onRemove={(id) => setQueue((prev) => prev.filter((q) => q.id !== id))}
        onRunNext={() => {
          if (sending || !nextQueued) return;
          setQueue((prev) => prev.filter((item) => item.id !== nextQueued.id));
          void sendPrompt(nextQueued.text, nextQueued.attachments ?? []);
        }}
      />

          <ArchitectComposer s={state} />
    </DesignerPanel>
  );
}
