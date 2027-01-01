/** What the Workflow Designer shows before the first message. */

import { ListChecks, PencilLine, Wand2 } from "lucide-react";
import { DesignerSuggestions, DesignerWelcome } from "./DesignerPanel";
import type { ArchitectChatState } from "./useArchitectChatState";

export function ArchitectEmptyState({ s }: { s: ArchitectChatState }) {
  const {
    t,
    messages,
    setInput,
    sending,
    inputRef,
    L,
  } = s;
  if (messages.length || sending) return null;
  return (
    <DesignerWelcome title={L("Workflow Designer")}
      description={L("Describe what you want and I'll propose changes to this workflow. You review them before applying.")}>
      <DesignerSuggestions items={[
          {
            icon: <Wand2 size={16} />,
            label: L("Create a workflow"),
            hint: L("From a goal, step by step"),
            prompt: t("architect.p2"),
          },
          {
            icon: <ListChecks size={16} />,
            label: L("Review this workflow"),
            hint: L("Find gaps, loops and risks"),
            prompt: t("architect.p4"),
          },
          {
            icon: <PencilLine size={16} />,
            label: L("Improve a node"),
            hint: L("Prompts, limits and wiring"),
            prompt: L("Help me improve a node in this workflow. Ask which node and what I want to change."),
          },
        ]} onSelect={(prompt) => {
        setInput((draft) => draft.trim() ? `${draft}\n\n${prompt}` : prompt);
        inputRef.current?.focus();
      }} />
    </DesignerWelcome>
  );
}
