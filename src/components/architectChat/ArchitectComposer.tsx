/** Where the person writes to the Workflow Designer. */

import { Square } from "lucide-react";
import { ReasoningEffortSelect } from "../ChatActivity";
import { DictationButton } from "../DictationButton";
import type { ArchitectChatState } from "./useArchitectChatState";
import { DesignerComposer, DesignerSendButton } from "./DesignerComposer";
import { DesignerModelPicker } from "./DesignerModelPicker";
import { DesignerAttachmentControls, DesignerAttachmentTray } from "./DesignerAttachments";

export function ArchitectComposer({ s }: { s: ArchitectChatState }) {
  const {
    t,
    setGlobalActiveModelPath,
    input,
    setInput,
    sending,
    pendingAttachments,
    localModels,
    cloudProviders,
    setOverrideModel,
    reasoningEffort,
    setReasoningEffort,
    inputRef,
    activeModelPath,
    stageExternalFiles,
    sendPrompt,
    handleStop,
    L,
  } = s;
  return (
    <>
      <DesignerAttachmentTray attachments={s} L={L} />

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
        <DesignerAttachmentControls attachments={s} L={L} />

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
