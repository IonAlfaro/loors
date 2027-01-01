/** Settings and direct workflow connections for the component selected on the canvas. */

import { ArrowDown, ArrowUp, Columns2, Square, Trash2 } from "lucide-react";
import type { Translate } from "../../translations/translate";
import { WidgetSizingFields } from "./WidgetSizingFields";
import { CanvasBoundsFields } from "./CanvasBoundsFields";
import { FormFields, TableColumns } from "./ComponentFields";
import { acceptsOutput, needsInput, needsRows, sendsInput, widgetIssues, widgetLabels, type MiniAppWidget } from "./model";
import type { useInterfaceDesign } from "./useInterfaceDesign";

type Editor = ReturnType<typeof useInterfaceDesign>;

function ConnectionField({ editor, widget, direction, L }: {
  editor: Editor;
  widget: MiniAppWidget;
  direction: "input" | "output";
  L: Translate;
}) {
  const input = direction === "input";
  const ports = input ? editor.design.inputs : editor.design.outputs;
  const compatible = input ? editor.design.inputs : editor.design.outputs.filter((port) => acceptsOutput(widget, port.format));
  const nodes = (input ? editor.entries : editor.exits).filter(({ id }) => !ports.some(({ nodeId }) => nodeId === id));
  const required = input ? needsInput(widget.kind) : !(widget.kind === "text" && widget.content?.trim());
  const id = widget[direction];
  const selected = compatible.some((port) => port.id === id) ? `port:${id}` : "";
  return <label className="field">
    <span>{L(input ? "Send to input" : "Show output")}</span>
    <select value={selected} onChange={(event) => editor.connect(widget, direction, event.target.value)}>
      <option value="">{L(required ? "Choose a connection" : "No connection")}</option>
      {compatible.length > 0 && <optgroup label={L("Existing ports")}>
        {compatible.map(({ id, label }) => <option value={`port:${id}`} key={id}>{label}</option>)}
      </optgroup>}
      {nodes.length > 0 && ports.length < 12 && <optgroup label={L("Connect a workflow node")}>
        {nodes.map(({ id, data }) => <option value={`node:${id}`} key={id}>{data.title}</option>)}
      </optgroup>}
    </select>
  </label>;
}

function ComponentOptions({ widget, patch, L }: {
  widget: MiniAppWidget;
  patch: (change: Partial<MiniAppWidget>) => void;
  L: Translate;
}) {
  return <>
    {widget.kind === "pdf" && <label className="field"><span>{L("PDF path")}</span>
      <input value={widget.content ?? ""} onChange={(event) => patch({ content: event.target.value })} placeholder="cv-studio/cv.pdf" />
    </label>}
    {widget.kind === "directory" && <label className="miniapp-check">
      <input type="checkbox" checked={widget.directoryRequired !== false}
        onChange={(event) => patch({ directoryRequired: event.target.checked })} />
      {L("Required directory")}
    </label>}
    {widget.kind === "text" && !widget.output && <label className="field"><span>{L("Fixed text")}</span>
      <textarea value={widget.content ?? ""} maxLength={16000} rows={3} onChange={(event) => patch({ content: event.target.value })} />
    </label>}
    {(["text", "list", "map", "metric"].includes(widget.kind) && !(widget.kind === "text" && !widget.output)) && <label className="field">
      <span>{L("Display field")}</span><input value={widget.field} maxLength={120} placeholder={"name"} onChange={(event) => patch({ field: event.target.value })} />
    </label>}
    {needsRows(widget.kind) && <label className="field"><span>{L("Data path")}</span>
      <input value={widget.valuePath ?? ""} maxLength={120} placeholder={"items"} onChange={(event) => patch({ valuePath: event.target.value })} />
    </label>}
    {widget.kind === "button" && <label className="field"><span>{L("Action payload")}</span>
      <textarea value={widget.payload ?? ""} maxLength={16000} onChange={(event) => patch({ payload: event.target.value })} />
    </label>}
    {widget.kind === "form" && <>
      <label className="field"><span>{L("Submit label")}</span>
        <input value={widget.submitLabel ?? ""} maxLength={120} placeholder={L("Submit")} onChange={(event) => patch({ submitLabel: event.target.value })} />
      </label>
      <FormFields fields={widget.fields ?? []} update={(fields) => patch({ fields })} L={L} />
    </>}
    {widget.kind === "table" && <TableColumns columns={widget.columns ?? []} update={(columns) => patch({ columns })} L={L} />}
    {widget.kind === "metric" && <label className="field"><span>{L("Unit")}</span>
      <input value={widget.unit ?? ""} maxLength={32} onChange={(event) => patch({ unit: event.target.value })} />
    </label>}
    {widget.kind === "map" && <>
      <label className="field"><span>{L("Latitude field")}</span><input value={widget.latitude} maxLength={120}
        placeholder={"latitude"} onChange={(event) => patch({ latitude: event.target.value })} /></label>
      <label className="field"><span>{L("Longitude field")}</span><input value={widget.longitude} maxLength={120}
        placeholder={"longitude"} onChange={(event) => patch({ longitude: event.target.value })} /></label>
    </>}
  </>;
}

export function ComponentInspector({ editor, L }: { editor: Editor; L: Translate }) {
  const widget = editor.selected;
  if (!widget) return null;
  const index = editor.design.widgets.indexOf(widget);
  const before = editor.design.widgets[index - 1];
  const after = editor.design.widgets[index + 1];
  const issues = widgetIssues(widget, editor.design);
  const patch = (change: Partial<MiniAppWidget>) => editor.patch(widget.id, change);
  return <section className="miniapp-editor-section miniapp-component-settings" aria-label={L("Component settings")}>
    <header>
      <h3>{L(widgetLabels[widget.kind])}</h3>
      {!widget.bounds && <button type="button" className="icon-btn" aria-label={L("Move up")} disabled={!before}
        onClick={() => before && editor.move(widget.id, before.id)}><ArrowUp size={14} /></button>}
      {!widget.bounds && <button type="button" className="icon-btn" aria-label={L("Move down")} disabled={!after}
        onClick={() => after && editor.move(widget.id, after.id)}><ArrowDown size={14} /></button>}
      <button type="button" className="icon-btn" aria-label={L("Remove component")}
        onClick={() => editor.replace("widgets", editor.design.widgets.filter(({ id }) => id !== widget.id))}><Trash2 size={14} /></button>
    </header>
    <label className="field"><span>{L("Label")}</span><input value={widget.label} maxLength={120} onChange={(event) => patch({ label: event.target.value })} /></label>
    {sendsInput(widget.kind) && <ConnectionField editor={editor} widget={widget} direction="input" L={L} />}
    {!needsInput(widget.kind) && <ConnectionField editor={editor} widget={widget} direction="output" L={L} />}
    {issues.input && <p className="interface-help">{L("Connect this action to a workflow input.")}</p>}
    {issues.output && <p className="interface-help">{L("Choose the workflow output this component will display.")}</p>}
    <ComponentOptions widget={widget} patch={patch} L={L} />
    {widget.bounds ? <CanvasBoundsFields bounds={widget.bounds} update={(bounds) => patch({ bounds })} L={L} /> : <><div className="field">
      <span>{L("Layout")}</span>
      <div className="miniapp-width-options" role="group" aria-label={L("Layout")}>
        <button type="button" aria-pressed={!widget.wide} onClick={() => patch({ wide: false, placement: undefined })}>
          <Columns2 size={15} aria-hidden="true" />{L("Half width")}
        </button>
        <button type="button" aria-pressed={widget.wide} onClick={() => patch({ wide: true, placement: undefined })}>
          <Square size={15} aria-hidden="true" />{L("Full width")}
        </button>
      </div>
      <label className="miniapp-check">
        <input type="checkbox" checked={Boolean(widget.placement)} onChange={(event) => patch({
          placement: event.target.checked ? { column: 1, row: index + 1, width: widget.wide ? 12 : 6, height: 1 } : undefined,
        })} />
        {L("Custom position and size")}
      </label>
      {widget.placement && <div className="miniapp-position-fields">
        {([
          ["column", "Grid column", 12],
          ["row", "Grid row", 100],
          ["width", "Columns spanned", 13 - widget.placement.column],
          ["height", "Rows spanned", 24],
        ] as const).map(([key, label, max]) => <label className="field" key={key}>
          <span>{L(label)}</span>
          <input type="number" min={1} max={max} value={widget.placement?.[key]} onChange={(event) => {
            const value = event.currentTarget.valueAsNumber;
            if (!widget.placement || !Number.isInteger(value)) return;
            const placement = { ...widget.placement, [key]: Math.min(max, Math.max(1, value)) };
            placement.width = Math.min(placement.width, 13 - placement.column);
            patch({ placement });
          }} />
        </label>)}
      </div>}
    </div>
    <WidgetSizingFields widget={widget} patch={patch} L={L} /></>}
  </section>;
}
