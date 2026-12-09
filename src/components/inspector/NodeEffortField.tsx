import { useReasoningCaps } from "../chatActivity/ReasoningEffortSelect";

const LEVELS = ["low", "medium", "high"] as const;
const LABELS: Record<string, [string, string]> = {
  off: ["Off (no thinking, fast)", "Off (sin thinking, rápido)"],
  low: ["Low", "Bajo (Low)"],
  medium: ["Medium", "Medio (Medium)"],
  high: ["High", "Alto (High)"],
};

/**
 * Reasoning effort of a workflow node. The levels follow the model wired to the node when it can be read
 * (a model without a thinking mode says so instead of offering choices that do nothing).
 */
export function NodeEffortField({
  value,
  modelPath,
  onChange,
  L,
}: {
  value: string;
  modelPath: string;
  onChange: (next: string) => void;
  L: (en: string, es: string) => string;
}) {
  const caps = useReasoningCaps(modelPath);
  const fromModel = caps?.fromModel === true;
  const noReasoning = fromModel && !caps.supported;
  const offered: string[] = [
    ...(!fromModel || caps.canDisable ? ["off"] : []),
    ...LEVELS.filter((level) => !fromModel || caps.levels.includes(level)),
  ];
  // A level saved earlier stays visible even if this model no longer offers it.
  const options = value && !offered.includes(value) ? [...offered, value] : offered;
  return (
    <label className="field">
      <span>{L("Thinking / Reasoning Effort", "Thinking / Esfuerzo")}</span>
      <select value={value} disabled={noReasoning} onChange={(e) => onChange(e.target.value)}>
        <option value="">{L("Auto (model default)", "Auto (por defecto del modelo)")}</option>
        {options.map((id) => (
          <option key={id} value={id}>{LABELS[id] ? L(...LABELS[id]) : id}</option>
        ))}
      </select>
      <small className="field-hint">
        {noReasoning
          ? L("This model has no thinking mode.", "Este modelo no tiene modo de razonamiento.")
          : fromModel
            ? L("Levels the connected model offers.", "Niveles que ofrece el modelo conectado.")
            : modelPath
              ? ""
              : L("Connect a model to see the levels it offers.", "Conecta un modelo para ver los niveles que ofrece.")}
      </small>
    </label>
  );
}
