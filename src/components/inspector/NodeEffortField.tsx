import { EFFORT_ORDER, useReasoningCaps } from "../chatActivity/ReasoningEffortSelect";

// Without a readable model we offer the common levels; with one, every level it declares (incl. xhigh/max).
const DEFAULT_LEVELS = ["low", "medium", "high"];
const LEVELS = EFFORT_ORDER.filter((id) => id !== "off");
const LABELS: Record<string, [string, string]> = {
  off: ["Off (no thinking, fast)", "Off (sin thinking, rápido)"],
  minimal: ["Minimal", "Mínimo (Minimal)"],
  low: ["Low", "Bajo (Low)"],
  medium: ["Medium", "Medio (Medium)"],
  high: ["High", "Alto (High)"],
  xhigh: ["Extra high", "Muy alto (Extra high)"],
  max: ["Max", "Máximo (Max)"],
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
  // Unset means Medium (the engine sends it), the same default as the agent chat.
  const current = value || "medium";
  const fromModel = caps?.fromModel === true;
  const noReasoning = fromModel && !caps.supported;
  const offered: string[] = [
    ...(!fromModel || caps.canDisable ? ["off"] : []),
    ...LEVELS.filter((level) => (fromModel ? caps.levels.includes(level) : DEFAULT_LEVELS.includes(level))),
  ];
  // A level saved earlier stays visible even if this model no longer offers it.
  const options = !offered.includes(current) ? [...offered, current] : offered;
  return (
    <label className="field">
      <span>{L("Thinking / Reasoning Effort", "Thinking / Esfuerzo")}</span>
      <select value={current} disabled={noReasoning} onChange={(e) => onChange(e.target.value)}>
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
