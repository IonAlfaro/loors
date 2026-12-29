import { EFFORT_ORDER, nearestEffort, useReasoningCaps, type EffortLevel } from "../chatActivity/ReasoningEffortSelect";
import { type Text, type Translate } from "../../translations/translate.ts";

// Without a readable model we offer the common levels; with one, every level it declares (incl. xhigh/max).
const DEFAULT_LEVELS = ["low", "medium", "high"];
const LEVELS = EFFORT_ORDER.filter((id) => id !== "off");
const LABELS: Record<string, Text> = {
  off: "Off (no thinking, fast)##effort",
  minimal: "Minimal##effort",
  low: "Low##effort",
  medium: "Medium##effort",
  high: "High##effort",
  xhigh: "Extra high##effort",
  max: "Max##effort",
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
  L: Translate;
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
  // A level this model lacks runs on the closest one it offers (as the engine sends it), so that is
  // what the field shows; without a readable model a saved level stays visible as it is.
  const shown = fromModel && offered.length > 0
    ? nearestEffort(current as EffortLevel, offered as EffortLevel[])
    : current;
  const snapped = shown !== current;
  const options = !offered.includes(shown) ? [...offered, shown] : offered;
  const label = (id: string) => (LABELS[id] ? L(LABELS[id]) : id);
  return (
    <label className="field">
      <span>{L("Thinking / Reasoning Effort")}</span>
      <select value={shown} disabled={noReasoning} onChange={(e) => onChange(e.target.value)}>
        {options.map((id) => (
          <option key={id} value={id}>{label(id)}</option>
        ))}
      </select>
      <small className="field-hint">
        {noReasoning
          ? L("This model has no thinking mode.")
          : snapped
            ? L("This model has no {current} level; it runs on {shown}, the closest one it offers.", { current: label(current), shown: label(shown) })
          : fromModel
            ? L("Levels the connected model offers.")
            : modelPath
              ? ""
              : L("Connect a model to see the levels it offers.")}
      </small>
    </label>
  );
}
