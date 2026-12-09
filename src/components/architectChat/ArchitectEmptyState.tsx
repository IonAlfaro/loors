import { ArrowUpRight, ListChecks, PencilLine, Sparkles, Wand2 } from "lucide-react";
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
  return (
    <>
        {messages.length === 0 && !sending && (
          <div className="architect-welcome">
            <div className="architect-hero-icon" aria-hidden="true">
              <Sparkles size={20} />
            </div>
            <h3>{L("Workflow Designer", "Diseñador de flujos")}</h3>
            <p>
              {L(
                "Describe what you want and I'll propose changes to this workflow. You review them before applying.",
                "Describe lo que quieres y propondré cambios para este flujo de trabajo. Tú los revisas antes de aplicarlos.",
              )}
            </p>
            <div className="architect-quick">
              {[
                {
                  icon: <Wand2 size={16} />,
                  label: L("Create a workflow", "Crear un flujo de trabajo"),
                  hint: L("From a goal, step by step", "A partir de un objetivo, paso a paso"),
                  prompt: t("architect.p2"),
                },
                {
                  icon: <ListChecks size={16} />,
                  label: L("Review this workflow", "Revisar este flujo"),
                  hint: L("Find gaps, loops and risks", "Detecta huecos, bucles y riesgos"),
                  prompt: t("architect.p4"),
                },
                {
                  icon: <PencilLine size={16} />,
                  label: L("Improve a node", "Mejorar un nodo"),
                  hint: L("Prompts, limits and wiring", "Prompts, límites y conexiones"),
                  prompt: L(
                    "Help me improve a node in this workflow. Ask which node and what I want to change.",
                    "Ayúdame a mejorar un nodo de este flujo de trabajo. Pregúntame cuál y qué quiero cambiar.",
                  ),
                },
              ].map(({ icon, label, hint, prompt }) => (
                <button
                  key={label}
                  type="button"
                  className="architect-quick-btn"
                  onClick={() => {
                    setInput((draft) => draft.trim() ? `${draft}\n\n${prompt}` : prompt);
                    inputRef.current?.focus();
                  }}
                >
                  <span className="architect-quick-icon" aria-hidden="true">{icon}</span>
                  <span className="architect-quick-text">
                    <strong>{label}</strong>
                    <small>{hint}</small>
                  </span>
                  <ArrowUpRight size={14} className="architect-quick-arrow" aria-hidden="true" />
                </button>
              ))}
            </div>
          </div>
        )}

    </>
  );
}
