/** Where the person writes to the Workflow Designer. */

import { FolderPlus, Paperclip, RefreshCw, Square, X } from "lucide-react";
import { ReasoningEffortSelect } from "../ChatActivity";
import { DictationButton } from "../DictationButton";
import type { ArchitectChatState } from "./useArchitectChatState";
import { DesignerComposer, DesignerSendButton } from "./DesignerComposer";
import { DesignerModelPicker } from "./DesignerModelPicker";
import { getAttachTag } from "./useArchitectChatState";

export function ArchitectComposer({ s }: { s: ArchitectChatState }) {
  const {
    t,
    setGlobalActiveModelPath,
    input,
    setInput,
    sending,
    pendingAttachments,
    setPendingAttachments,
    stagingFiles,
    localModels,
    cloudProviders,
    setOverrideModel,
    reasoningEffort,
    setReasoningEffort,
    inputRef,
    activeModelPath,
    stageExternalFiles,
    handlePickFiles,
    handlePickFolder,
    sendPrompt,
    handleStop,
    L,
  } = s;
  return (
    <>
      {(pendingAttachments.length > 0 || stagingFiles) && (
        <div className="composer-attachments-tray architect-att-tray">
          {pendingAttachments.map((att) => {
            const badge = getAttachTag(att);
            const name = att.split(/[\\/]/).pop() ?? att;
            return (
              <span key={att} className="attachment-chip" title={att}>
                <span className={`attachment-ext-badge ${badge.cls}`}>
                  {badge.tag}
                </span>
                <span className="truncate-text" style={{ maxWidth: 140 }}>
                  {name}
                </span>
                <button
                  type="button"
                  title={L("Remove attachment")}
                  onClick={() =>
                    setPendingAttachments((prev) => prev.filter((x) => x !== att))
                  }
                >
                  <X size={12} />
                </button>
              </span>
            );
          })}
          {stagingFiles && (
            <span className="attachment-chip">
              <RefreshCw size={12} className="spin" />
              <span>{L("Processing…")}</span>
            </span>
          )}
        </div>
      )}

      <DesignerComposer input={{
        ref: inputRef,
        value: input,
        placeholder: sending ? t("architect.queuePlaceholder") : t("architect.placeholder"),
        onChange: (event) => setInput(event.target.value),
        onPaste: (event) => {
          if (event.clipboardData.files.length) {
            event.preventDefault();
            void stageExternalFiles(event.clipboardData.files);
          }
        },
        onKeyDown: (event) => {
          if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
            event.preventDefault();
            void sendPrompt(input);
          }
        },
      }} controls={<>
        <button
          type="button"
          className="composer-icon-pill"
          title={L("Attach files or images")}
          aria-label={L("Attach files or images")}
          onClick={() => void handlePickFiles()}
        >
          <Paperclip size={14} />
        </button>
        <button
          type="button"
          className="composer-icon-pill"
          title={L("Attach a project folder")}
          aria-label={L("Attach a project folder")}
          onClick={() => void handlePickFolder()}
        >
          <FolderPlus size={14} />
        </button>

        <DesignerModelPicker models={{ activeModelPath, localModels, cloudProviders, setOverrideModel }}
          locale={s.locale} disabled={false} onSelect={setGlobalActiveModelPath} />
        <ReasoningEffortSelect
          value={reasoningEffort}
          modelPath={activeModelPath}
          onChange={(next) => {
            setReasoningEffort(next);
            try {
              localStorage.setItem("loors_architect_effort", next);
            } catch {
              // ignore
            }
          }}
        />
      </>} actions={<>
        <DictationButton buttonClass="composer-icon-pill" inputRef={inputRef} onDictated={setInput} />
        {sending && (
          <button
            type="button"
            className="composer-send-btn is-stop"
            title={L("Stop")}
            aria-label={L("Stop")}
            onClick={() => void handleStop()}
          >
            <Square size={12} fill="currentColor" />
          </button>
        )}
        {(!sending || input.trim().length > 0 || pendingAttachments.length > 0) && (
          <DesignerSendButton label={sending ? L("Queue message") : L("Send")}
            disabled={!input.trim() && pendingAttachments.length === 0}
            onClick={() => void sendPrompt(input)} />
        )}
      </>} />
    </>
  );
}
