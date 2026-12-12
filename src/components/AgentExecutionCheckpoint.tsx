type Props = {
  checkpoint: unknown;
  workspace: string;
  locale: string;
  disabled: boolean;
  onContinue: (command: string) => void;
};

type Step = { title: string; status: string };

function object(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

/** The plan saved on the session (version 2): proposed in Plan mode, or approved and running. */
function savedPlan(checkpoint: unknown, workspace: string): { steps: Step[]; awaiting: boolean } | null {
  const data = object(checkpoint);
  if (data?.version !== 2 || data.workspace !== workspace) return null;
  if (typeof data.plan !== "string" || !data.plan.trim()) return null;
  const steps = (Array.isArray(data.steps) ? data.steps : [])
    .map(object)
    .filter((step): step is Record<string, unknown> => typeof step?.title === "string")
    .map(step => ({ title: String(step.title), status: String(step.status ?? "pending") }));
  return { steps, awaiting: data.awaitingApproval === true };
}

/**
 * What a saved plan is waiting for: approval of a proposed plan, or resuming an approved one
 * that stopped early. Null when there is no plan, it belongs to another workspace, or every
 * step is done. The Tasks panel uses it so the plan is shown once, not in two components.
 */
export function pendingCheckpointAction(checkpoint: unknown, workspace: string): { approval: boolean } | null {
  const saved = savedPlan(checkpoint, workspace);
  if (!saved) return null;
  if (!saved.awaiting && saved.steps.length > 0 && saved.steps.every(step => step.status === "done")) return null;
  return { approval: saved.awaiting };
}

/** The buttons for a saved plan: approve it (optionally letting it edit without asking), or resume it. */
export function PlanActions({ approval, locale, disabled, onContinue }: {
  approval: boolean;
  locale: string;
  disabled: boolean;
  onContinue: (command: string) => void;
}) {
  const es = locale === "es";
  const run = (command: string) => (event: { stopPropagation: () => void }) => {
    event.stopPropagation();
    onContinue(command);
  };
  if (!approval) {
    return <button type="button" className="composer-env-pill" disabled={disabled} onClick={run("/resume")}>
      {es ? "Reanudar" : "Resume"}
    </button>;
  }
  return <>
    <button type="button" className="composer-env-pill" disabled={disabled} onClick={run("/approve")}
      title={es ? "Ejecuta el plan; pedirá permiso para cada cambio" : "Runs the plan; asks before each change"}>
      {es ? "Aprobar y ejecutar" : "Approve and run"}
    </button>
    <button type="button" className="composer-env-pill" disabled={disabled} onClick={run("/approve auto")}
      title={es ? "Ejecuta el plan y edita archivos sin preguntar en esta sesión" : "Runs the plan and edits files without asking in this session"}>
      {es ? "Aprobar y editar sin preguntar" : "Approve, edit without asking"}
    </button>
  </>;
}

export function AgentExecutionCheckpoint({ checkpoint, workspace, locale, disabled, onContinue }: Props) {
  const saved = savedPlan(checkpoint, workspace);
  const pending = pendingCheckpointAction(checkpoint, workspace);
  if (!saved || !pending) return null;
  const es = locale === "es";
  const done = saved.steps.filter(step => step.status === "done").length;
  const title = saved.awaiting
    ? (es ? "Plan propuesto" : "Proposed plan")
    : (es ? "Plan aprobado" : "Approved plan");
  return (
    <section aria-label={title} style={{ padding: 12, border: "1px solid var(--border)", borderRadius: 8, marginBottom: 8 }}>
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
        <strong>{title}{saved.steps.length > 0 && ` · ${done}/${saved.steps.length}`}</strong>
        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
          <PlanActions approval={pending.approval} locale={locale} disabled={disabled} onContinue={onContinue} />
        </div>
      </div>
      {saved.awaiting && <div className="context-hint" style={{ marginTop: 6 }}>
        {es ? "El plan completo está en la respuesta. Para cambiarlo, escribe qué quieres distinto."
          : "The full plan is in the reply. To change it, write what you want different."}
      </div>}
      {saved.steps.length > 0 && <ol style={{ maxHeight: 220, overflowY: "auto", paddingLeft: 24, marginBottom: 0 }}>
        {saved.steps.map((step, index) => <li key={index} style={{ marginBottom: 4 }}>
          {step.title}{step.status !== "pending" && <span style={{ opacity: 0.7 }}> · {step.status}</span>}
        </li>)}
      </ol>}
    </section>
  );
}
