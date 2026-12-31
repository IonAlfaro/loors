import { useRef } from "react";
import { useI18n } from "../i18n";
import { tr } from "../translations/translate.ts";

type Props = {
  /** `undefined` finds the check by itself, "off" makes none, and anything else is the command. */
  value?: string;
  /** How many times a request may be tried until its check passes. */
  attempts?: number;
  disabled: boolean;
  onSave: (value?: string) => void;
  onAttempts: (attempts?: number) => void;
};

/** How Loors checks the work of each turn once the agent says it is done. */
export function FinalCheckSettings({ value, attempts, disabled, onSave, onAttempts }: Props) {
  const { locale } = useI18n();
  const off = value === "off";
  // Turning the check off takes the place of the command, which comes back with it.
  const command = useRef<string | undefined>(undefined);
  const turn = (on: boolean) => {
    if (!on) command.current = value;
    onSave(on ? command.current : "off");
  };
  return (
    <section className="cs-section">
      <label className="cs-row cs-switch-row">
        <span className="cs-row-text">
          <span className="cs-row-title">{tr(locale, "Check finished work")}</span>
          <span className="cs-desc">{tr(locale, "Loors runs the project's tests when the agent says it is done, and gives any failure back to it.")}</span>
        </span>
        <input type="checkbox" className="cs-switch" role="switch" checked={!off} disabled={disabled}
          onChange={(event) => turn(event.target.checked)} />
      </label>
      {!off && (
        <input key={value ?? ""} type="text" className="cs-text" defaultValue={value ?? ""} disabled={disabled}
          aria-label={tr(locale, "Check command")} placeholder={tr(locale, "Found automatically, or a command such as npm test")}
          onKeyDown={(event) => { if (event.key === "Enter") event.currentTarget.blur(); }}
          onBlur={(event) => {
            const next = event.target.value.trim() || undefined;
            if (next !== value) onSave(next);
          }} />
      )}
      {!off && (
        <label className="cs-choice">
          <span className="cs-desc">{tr(locale, "If the check still fails at the end")}</span>
          <select className="cs-text" value={attempts ?? 1} disabled={disabled}
            title={tr(locale, "Undoing needs a git repository. Files that git ignores are not undone, and what each attempt wrote is kept.")}
            onChange={(event) => onAttempts(Number(event.target.value) > 1 ? Number(event.target.value) : undefined)}>
            <option value={1}>{tr(locale, "Leave the work as it is")}</option>
            {[2, 3, 4].map((count) => (
              <option key={count} value={count}>{tr(locale, "Undo it and start over, up to {count} attempts", { count })}</option>
            ))}
          </select>
        </label>
      )}
    </section>
  );
}
