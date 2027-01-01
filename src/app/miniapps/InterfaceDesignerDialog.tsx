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
  const disabled = editor.working || !activeModelPath || !editor.description.trim();
  const generate = async () => {
    if (!disabled && await editor.generate(activeModelPath, effort)) onGenerated();
  };
  const promptLabel = L("What should the interface do?");
  return <DesignerPanel>
    <DesignerMessages>
      {editor.generating
        ? <p role="status">{L("The model is drafting your interface…")}</p>
        : <DesignerWelcome title={L("Interface designer")}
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
    </DesignerMessages>
    <DesignerComposer input={{
      ref: inputRef,
      "aria-label": promptLabel,
      placeholder: promptLabel,
      value: editor.description,
      disabled: editor.working,
      maxLength: 4000,
      onChange: (event) => editor.setDescription(event.target.value),
      onKeyDown: (event) => {
        if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
          event.preventDefault();
          void generate();
        }
      },
    }} controls={<>
      <DesignerModelPicker models={models} locale={locale} disabled={editor.working} />
      <ReasoningEffortSelect value={effort} onChange={setEffort} modelPath={activeModelPath} disabled={editor.working} />
    </>} actions={<DesignerSendButton label={L("Generate design")} disabled={disabled} onClick={() => void generate()} />} />
  </DesignerPanel>;
}
