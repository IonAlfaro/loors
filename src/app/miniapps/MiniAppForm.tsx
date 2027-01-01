/** A miniapp form serializes its named fields into one workflow input. */

import { useId } from "react";
import type { Translate } from "../../translations/translate";
import type { MiniAppFormField } from "./model";

export function MiniAppForm({ fields, submitLabel, busy, send, L }: {
  fields: MiniAppFormField[];
  submitLabel?: string;
  busy: boolean;
  send: (payload: string) => Promise<boolean>;
  L: Translate;
}) {
  const prefix = useId();
  return <form className="miniapp-form" onSubmit={async (event) => {
    event.preventDefault();
    if (busy) return;
    const form = event.currentTarget;
    const data = new FormData(form);
    const values = fields.map(({ id, name, kind }) => {
      const raw = data.get(id);
      if (kind === "checkbox") return [name.trim(), raw === "on"];
      if (kind === "number") return [name.trim(), raw === "" ? null : Number(raw)];
      return [name.trim(), raw];
    });
    if (await send(JSON.stringify(Object.fromEntries(values)))) form.reset();
  }}>
    {fields.map((field) => {
      const id = `${prefix}-${field.id}`;
      if (field.kind === "checkbox") return (
        <label key={field.id} className="miniapp-check">
          <input type="checkbox" name={field.id} required={field.required} disabled={busy} />
          {field.label}
        </label>
      );
      return <label key={field.id} className="field" htmlFor={id}>
        <span>{field.label}{field.required && <span aria-hidden="true"> *</span>}</span>
        {field.kind === "multiline"
          ? <textarea id={id} name={field.id} rows={3} required={field.required} disabled={busy} maxLength={16000} />
          : <input id={id} name={field.id} type={field.kind} step={field.kind === "number" ? "any" : undefined}
              required={field.required} disabled={busy} maxLength={4000} />}
      </label>;
    })}
    <button type="submit" className="btn-primary" disabled={busy || !fields.length}>
      {submitLabel?.trim() || L("Submit")}
    </button>
  </form>;
}
