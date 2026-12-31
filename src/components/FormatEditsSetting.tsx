import { useI18n } from "../i18n";
import { tr } from "../translations/translate.ts";

/** Whether the files the agent edits go through the project's own formatter. */
export function FormatEditsSetting({ value, disabled, onSave }: {
  value?: boolean;
  disabled: boolean;
  onSave: (value?: boolean) => void;
}) {
  const { locale } = useI18n();
  return (
    <section className="cs-section">
      <label className="cs-row cs-switch-row">
        <span className="cs-row-text">
          <span className="cs-row-title">{tr(locale, "Format edited files")}</span>
          <span className="cs-desc">{tr(locale, "With the formatter the project has set up, and only files that already followed it.")}</span>
        </span>
        <input type="checkbox" className="cs-switch" role="switch" checked={value !== false} disabled={disabled}
          onChange={(event) => onSave(event.target.checked ? undefined : false)} />
      </label>
    </section>
  );
}
