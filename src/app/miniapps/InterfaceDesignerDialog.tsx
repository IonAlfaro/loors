/** Connects the shared Designer panel to interface generation. */
import { useRef, useState } from "react";
import { LayoutGrid, ListChecks, PencilLine } from "lucide-react";
import type { Locale, Translate } from "../../translations/translate";
import type { ReasoningEffort } from "../../types/graph";
import { DesignerComposer, DesignerSendButton } from "../../components/architectChat/DesignerComposer";
import { DesignerModelPicker } from "../../components/architectChat/DesignerModelPicker";
import { DesignerError, DesignerMessages, DesignerPanel, DesignerSuggestions, DesignerWelcome } from "../../components/architectChat/DesignerPanel";
import type { useArchitectModels } from "../../components/architectChat/useArchitectModels";
import { ReasoningEffortSelect } from "../../components/chatActivity/ReasoningEffortSelect";
import { DictationButton } from "../../components/DictationButton";
import { DesignerAttachmentControls, DesignerAttachmentTray } from "../../components/architectChat/DesignerAttachments";
import { useArchitectAttachments } from "../../components/architectChat/useArchitectAttachments";
import { getAttachTag } from "../../components/architectChat/useArchitectChatState";
import type { useInterfaceDesign } from "./useInterfaceDesign";

export function InterfaceDesignerDialog({ editor, models, locale, L, onGenerated }: {
  editor: ReturnType<typeof useInterfaceDesign>;
  models: ReturnType<typeof useArchitectModels>;
  locale: Locale;
  L: Translate;
  onGenerated: () => void;
}) {
  const { activeModelPath } = models;
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const [effort, setEffort] = useState<ReasoningEffort>("medium");
  const [attachmentError, setAttachmentError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [turns, setTurns] = useState<{ text: string; paths: string[] }[]>([]);
  const attachments = useArchitectAttachments({ locale, setError: setAttachmentError, graphWorkspace: models.graphWorkspace });
  const disabled = editor.working || attachments.stagingFiles || !activeModelPath
    || (!editor.description.trim() && !attachments.pendingAttachments.length);
  const generate = async () => {
    if (disabled) return;
    const turn = { text: editor.description.trim(), paths: [...attachments.pendingAttachments] };
    setAttachmentError(null);
    if (await editor.generate(activeModelPath, effort, turn.paths)) {
      setTurns((previous) => [...previous, turn]);
      editor.setDescription("");
      attachments.setPendingAttachments([]);
      onGenerated();
    }
  };
  const promptLabel = L("What should the interface do?");
  return <DesignerPanel className={dragging ? "is-drop-active" : ""}
    onDragOver={(event) => { event.preventDefault(); setDragging(true); }}
    onDragLeave={() => setDragging(false)}
    onDrop={(event) => {
      event.preventDefault();
      setDragging(false);
      if (event.dataTransfer.files.length) void attachments.stageExternalFiles(event.dataTransfer.files);
    }}>
    <DesignerMessages>
      {turns.length > 0 && turns.map((turn, index) => <div key={index}>
        <div className="chat-bubble role-user">
          {turn.paths.map((path) => <span key={path} className="attachment-chip sent" title={path}>
            <span className={`attachment-ext-badge ${getAttachTag(path).cls}`}>{getAttachTag(path).tag}</span>
            {path.split(/[\\/]/).pop()}
          </span>)}
          <div className="chat-content">{turn.text}</div>
        </div>
        <div className="chat-bubble role-assistant"><div className="chat-content">{L("Interface updated.")}</div></div>
      </div>)}
      {editor.generating
        ? <p role="status">{L("The model is drafting your interface…")}</p>
        : !turns.length && <DesignerWelcome title={L("Interface designer")}
          description={L("Describe the interface you want to build for this workflow.")}>
          <DesignerSuggestions items={[
            { icon: <LayoutGrid size={16} />, label: L("Create an interface"),
              hint: L("Choose components for this workflow"), prompt: L("Design an interface based on this workflow's inputs and outputs.") },
            { icon: <ListChecks size={16} />, label: L("Connect components"),
              hint: L("Use the workflow inputs and outputs"), prompt: L("Review the interface bindings and connect components to compatible workflow inputs and outputs.") },
            { icon: <PencilLine size={16} />, label: L("Improve the layout"),
              hint: L("Organize the existing components"), prompt: L("Improve the component layout while keeping existing workflow bindings.") },
          ]} onSelect={(prompt) => {
            editor.setDescription(editor.description.trim() ? `${editor.description}\n\n${prompt}` : prompt);
            inputRef.current?.focus();
          }} />
        </DesignerWelcome>}
      {editor.error && <DesignerError>{editor.error}</DesignerError>}
      {attachmentError && <DesignerError>{attachmentError}</DesignerError>}
    </DesignerMessages>
    <DesignerAttachmentTray attachments={attachments} L={L} />
    <DesignerComposer input={{
      ref: inputRef,
      "aria-label": promptLabel,
      placeholder: promptLabel,
      value: editor.description,
      disabled: editor.working,
      maxLength: 4000,
      onChange: (event) => editor.setDescription(event.target.value),
      onPaste: (event) => {
        if (event.clipboardData.files.length) {
          event.preventDefault();
          void attachments.stageExternalFiles(event.clipboardData.files);
        }
      },
      onKeyDown: (event) => {
        if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
          event.preventDefault();
          void generate();
        }
      },
    }} controls={<>
      <DesignerAttachmentControls attachments={attachments} L={L} />
      <DesignerModelPicker models={models} locale={locale} disabled={editor.working} />
      <ReasoningEffortSelect value={effort} onChange={setEffort} modelPath={activeModelPath} disabled={editor.working} />
    </>} actions={<>
      <DictationButton buttonClass="composer-icon-pill" inputRef={inputRef} onDictated={editor.setDescription} />
      <DesignerSendButton label={L("Generate design")} disabled={disabled} onClick={() => void generate()} />
    </>} />
  </DesignerPanel>;
}
