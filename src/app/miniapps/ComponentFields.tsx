/** Field configuration for forms and column configuration for tables. */

import { Plus, Trash2 } from "lucide-react";
import type { Translate } from "../../translations/translate";
import { newInterfaceId } from "./interfaceCatalog";
import { formFieldLabels, type FormFieldKind, type MiniAppColumn, type MiniAppFormField } from "./model";

export function FormFields({ fields, update, L }: {
  fields: MiniAppFormField[];
  update: (fields: MiniAppFormField[]) => void;
  L: Translate;
}) {
  return <div className="miniapp-editor-section">
    <header><h4>{L("Form fields")}</h4>
      <button type="button" className="btn-secondary" disabled={fields.length >= 12} onClick={() => {
        let index = fields.length + 1;
        while (fields.some(({ name }) => name === `field_${index}`)) index++;
        update([...fields, { id: newInterfaceId(), name: `field_${index}`, label: L("Field {number}", { number: index }), kind: "text", required: false }]);
      }}><Plus size={14} />{L("Add field")}</button>
    </header>
    {fields.map((field) => {
      const patch = (change: Partial<MiniAppFormField>) => update(fields.map((row) => row.id === field.id ? { ...row, ...change } : row));
      return <div className="miniapp-port" key={field.id}>
        <label className="field"><span>{L("Label")}</span><input value={field.label} maxLength={120} onChange={(event) => patch({ label: event.target.value })} /></label>
        <label className="field"><span>{L("Field key")}</span><input value={field.name} maxLength={64} onChange={(event) => patch({ name: event.target.value })} /></label>
        <label className="field"><span>{L("Field type")}</span><select value={field.kind} onChange={(event) => patch({ kind: event.target.value as FormFieldKind })}>
          {Object.entries(formFieldLabels).map(([kind, label]) => <option key={kind} value={kind}>{L(label)}</option>)}
        </select></label>
        <label className="miniapp-check"><input type="checkbox" checked={field.required} onChange={(event) => patch({ required: event.target.checked })} />{L("Required")}</label>
        <button type="button" className="icon-btn" aria-label={L("Remove field")} onClick={() => update(fields.filter(({ id }) => id !== field.id))}><Trash2 size={14} /></button>
      </div>;
    })}
  </div>;
}

export function TableColumns({ columns, update, L }: {
  columns: MiniAppColumn[];
  update: (columns: MiniAppColumn[]) => void;
  L: Translate;
}) {
  return <div className="miniapp-editor-section">
    <header><h4>{L("Columns")}</h4>
      <button type="button" className="btn-secondary" disabled={columns.length >= 8}
        onClick={() => update([...columns, { id: newInterfaceId(), label: L("Column {number}", { number: columns.length + 1 }), path: "" }])}>
        <Plus size={14} />{L("Add column")}
      </button>
    </header>
    {columns.length === 0 && <p className="interface-help">{L("Columns are inferred from the output unless you add your own.")}</p>}
    {columns.map((column) => {
      const patch = (change: Partial<MiniAppColumn>) => update(columns.map((row) => row.id === column.id ? { ...row, ...change } : row));
      return <div className="miniapp-port" key={column.id}>
        <label className="field"><span>{L("Label")}</span><input value={column.label} maxLength={120} onChange={(event) => patch({ label: event.target.value })} /></label>
        <label className="field"><span>{L("Data path")}</span><input value={column.path} maxLength={120} onChange={(event) => patch({ path: event.target.value })} /></label>
        <button type="button" className="icon-btn" aria-label={L("Remove column")} onClick={() => update(columns.filter(({ id }) => id !== column.id))}><Trash2 size={14} /></button>
      </div>;
    })}
  </div>;
}
