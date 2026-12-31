/** The limits of a conversation: how long and how far one answer may go. */

import { useI18n } from "../i18n";
import type { AgentLimits } from "../types/graph";
import { tr } from "../translations/translate.ts";

const fields = [
  { key: "iterations", min: 1, max: 200, fallback: 100, label: "Agent iterations",
    help: "Rounds in which the agent decides what to do next." },
  { key: "totalInferences", min: 1, max: 1000, fallback: 300, label: "Total model calls",
    help: "Includes the agent, subagents, and automatic review." },
  { key: "recoveryAttempts", min: 0, max: 10, fallback: 2, label: "Recovery attempts",
    help: "Times the agent can change strategy before pausing. Set to 0 to disable." },
  { key: "identicalResults", min: 2, max: 20, fallback: 4, label: "Identical results",
    help: "Repeats of the same tool call and result before recovery is triggered." },
] as const;

type Props = {
  limits?: AgentLimits;
  disabled: boolean;
  onSave: (limits?: AgentLimits) => void;
};

export function AgentLimitSettings({ limits, disabled, onSave }: Props) {
  const { locale } = useI18n();

  return (
    <details className="cs-section cs-limits agent-limit-settings">
      <summary>{tr(locale, "Agent limits")}</summary>
      <p className="context-hint">
        {tr(locale, "Applies starting with the next turn. Leave a field blank to use its environment setting or built-in default.")}
      </p>
      <form
        key={fields.map(({ key }) => limits?.[key] ?? "").join(",")}
        onSubmit={(event) => {
          event.preventDefault();
          const data = new FormData(event.currentTarget);
          const next: AgentLimits = {};
          for (const { key, min, max } of fields) {
            const value = data.get(key);
            if (typeof value !== "string" || value === "") continue;
            const number = Number(value);
            if (!Number.isInteger(number) || number < min || number > max) return;
            next[key] = number;
          }
          onSave(Object.keys(next).length ? next : undefined);
        }}
        onReset={() => onSave(undefined)}
      >
        <fieldset disabled={disabled}>
          {fields.map(({ key, min, max, fallback, label, help }) => (
            <label key={key}>
              <span>{tr(locale, label)}<small className="context-hint">{tr(locale, help)}</small></span>
              <input name={key} type="number" min={min} max={max} step={1}
                defaultValue={limits?.[key]} placeholder={String(fallback)}
                title={`${min}–${max}`} />
            </label>
          ))}
          <div className="agent-limit-actions">
            <button type="reset" className="btn-secondary btn-xs">{tr(locale, "Reset to defaults")}</button>
            <button type="submit" className="btn-secondary btn-xs">{tr(locale, "Save limits")}</button>
          </div>
        </fieldset>
      </form>
    </details>
  );
}
