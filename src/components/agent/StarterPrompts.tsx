import { useEffect, useState } from "react";
import { invoke } from "../../lib/bridge";
import type { AgentWorkspaceCtx } from "./useAgentWorkspaceState";

/** Ways to start, for the project that is open. A click writes the message; sending it stays with the person. */
export function StarterPrompts({ ctx }: { ctx: AgentWorkspaceCtx }) {
  const { locale, session, setInput, composerInputRef } = ctx;
  const es = locale === "es";
  const project = Boolean(session.workspace) && session.workspace !== ".";
  const [changed, setChanged] = useState(false);
  useEffect(() => {
    if (!project) return;
    let gone = false;
    invoke<string>("get_workspace_diff", { workspace: session.workspace })
      .then((diff) => { if (!gone) setChanged(/^diff --git /m.test(diff)); })
      .catch(() => {});
    return () => { gone = true; };
  }, [project, session.workspace]);
  const prompts = project
    ? [
        es ? "Explícame cómo está organizado este proyecto" : "Explain how this project is organized",
        changed
          ? (es ? "Revisa mis cambios sin confirmar y busca errores" : "Review my uncommitted changes and look for bugs")
          : (es ? "Busca errores probables y dime cuáles arreglarías primero" : "Look for likely bugs and tell me which to fix first"),
        es ? "Ejecuta los tests y arregla lo que falle" : "Run the tests and fix what fails",
      ]
    : [
        es ? "Resume el documento que te adjunto" : "Summarize the document I attach",
        es ? "Ayúdame a planificar un proyecto nuevo" : "Help me plan a new project",
        es ? "Investiga un tema en la web y cita las fuentes" : "Research a topic on the web and cite the sources",
      ];
  return (
    <div className="agent-starters">
      {prompts.map((prompt) => (
        <button key={prompt} type="button" onClick={() => { setInput(prompt); composerInputRef.current?.focus(); }}>{prompt}</button>
      ))}
    </div>
  );
}
