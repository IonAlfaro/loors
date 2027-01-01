/** Declarative interface documents and the values that flow through their ports. */

import type { LoorsFlowNode } from "../../types/graph";
import { canvasWithinLimits } from "./canvasBounds";
import { readAppIcon, type AppIconName } from "./appIcons";

export interface MiniAppInput {
  id: string;
  label: string;
  nodeId: string;
}

export interface MiniAppOutput {
  id: string;
  label: string;
  nodeId: string;
  format: "text" | "json";
  template: string;
}

export type WidgetKind = "chat" | "button" | "form" | "text" | "list" | "table" | "metric" | "map" | "directory" | "pdf";

export type FormFieldKind = "text" | "multiline" | "number" | "checkbox";

export interface MiniAppFormField {
  id: string;
  name: string;
  label: string;
  kind: FormFieldKind;
  required: boolean;
}

export interface MiniAppColumn {
  id: string;
  label: string;
  path: string;
}

export interface MiniAppWidget {
  directoryRequired?: boolean;
  viewGroup?: string;
  viewLabel?: string;
  editPrefix?: string;
  contentTag?: string;
  id: string;
  kind: WidgetKind;
  label: string;
  input: string;
  output: string;
  valuePath?: string;
  field: string;
  latitude: string;
  longitude: string;
  wide: boolean;
  /** Adjacent widgets with the same pair are displayed side by side. */
  pair?: string;
  bounds?: { x: number; y: number; width: number; height: number; unit?: "px" };
  sizing?: {
    width: "content" | "fixed" | "fill";
    height: "content" | "fixed" | "fill";
    widthPx?: number;
    heightPx?: number;
    horizontal: "start" | "center" | "end";
    vertical: "start" | "center" | "end";
  };
  placement?: { column: number; row: number; width: number; height: number };
  payload?: string;
  fields?: MiniAppFormField[];
  submitLabel?: string;
  columns?: MiniAppColumn[];
  unit?: string;
  content?: string;
}

export interface MiniAppDesign {
  version: 1;
  icon?: AppIconName;
  inputs: MiniAppInput[];
  outputs: MiniAppOutput[];
  widgets: MiniAppWidget[];
}

export interface MiniApp {
  id: string;
  name: string;
  workflowName: string;
  workflowPath: string;
  design: MiniAppDesign;
  hidden?: boolean;
}

export interface PublishedValue {
  seq: number;
  port: string;
  value: unknown;
}

export const emptyDesign: MiniAppDesign = { version: 1, inputs: [], outputs: [], widgets: [] };

export const widgetLabels = {
  pdf: "PDF viewer",
  directory: "Directory selector",
  chat: "Chat",
  button: "Button",
  form: "Form",
  text: "Text",
  list: "List",
  table: "Table",
  metric: "Metric",
  map: "Map",
} as const;

export const formFieldLabels = {
  text: "Text",
  multiline: "Multiline text",
  number: "Number",
  checkbox: "Checkbox",
} as const;

export const sendsInput = (kind: WidgetKind) => kind !== "metric";
export const needsInput = (kind: WidgetKind) => kind === "button" || kind === "form" || kind === "directory";
export const needsRows = (kind: WidgetKind) => kind === "list" || kind === "table" || kind === "map";

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

export function defaultWidgetSizing(kind: WidgetKind): NonNullable<MiniAppWidget["sizing"]> {
  return { width: kind === "button" ? "content" : "fill", height: "content", horizontal: "start", vertical: "start" };
}

function readWidgetBounds(value: unknown): MiniAppWidget["bounds"] {
  const { x, y, width, height, unit } = record(value);
  if (typeof x !== "number" || typeof y !== "number" || typeof width !== "number" || typeof height !== "number"
    || ![x, y, width, height].every(Number.isFinite) || width <= 0 || height <= 0) return undefined;
  if (unit === "px") return { x, y, width, height, unit };
  if (x < 0 || x >= 100 || width > 100 - x + 0.01) return undefined;
  return { x, y, width, height };
}

function readWidgetSizing(value: unknown, kind: WidgetKind): MiniAppWidget["sizing"] {
  if (!value || typeof value !== "object") return undefined;
  const raw = record(value);
  const defaults = defaultWidgetSizing(kind);
  const mode = (v: unknown, fallback: typeof defaults.width) =>
    v === "content" || v === "fixed" || v === "fill" ? v : fallback;
  const alignment = (v: unknown) => v === "center" || v === "end" ? v : "start";
  const pixels = (v: unknown) => typeof v === "number" && Number.isFinite(v) ? Math.min(2000, Math.max(24, v)) : undefined;
  return { width: mode(raw.width, defaults.width), height: mode(raw.height, defaults.height),
    widthPx: pixels(raw.widthPx), heightPx: pixels(raw.heightPx),
    horizontal: alignment(raw.horizontal), vertical: alignment(raw.vertical) };
}

export function readWidgetPlacement(value: unknown): MiniAppWidget["placement"] {
  const { column, row, width, height } = record(value);
  if (typeof column !== "number" || !Number.isInteger(column) || column < 1 || column > 12
    || typeof row !== "number" || !Number.isInteger(row) || row < 1 || row > 100
    || typeof width !== "number" || !Number.isInteger(width) || width < 1 || width > 13 - column
    || typeof height !== "number" || !Number.isInteger(height) || height < 1 || height > 24) return undefined;
  return { column, row, width, height };
}

export function parseDesignProposal(value: unknown, allowEmpty = false): { name: string; design: MiniAppDesign } | null {
  const proposal = record(value);
  const raw = record(proposal.design);
  if (raw.version !== 1 || !Array.isArray(raw.inputs) || !Array.isArray(raw.outputs)
    || !Array.isArray(raw.widgets) || (!allowEmpty && raw.widgets.length === 0)
    || raw.inputs.length > 12 || raw.outputs.length > 12 || raw.widgets.length > 24) return null;

  const string = (item: unknown, limit = 120) => typeof item === "string" ? item.slice(0, limit) : "";
  const rows = (items: unknown[]) => items.map(record);
  const inputs = rows(raw.inputs).map((row): MiniAppInput => ({
    id: string(row.id), label: string(row.label), nodeId: string(row.nodeId, 400),
  }));
  const outputs = rows(raw.outputs).map((row): MiniAppOutput => ({
    id: string(row.id), label: string(row.label), nodeId: string(row.nodeId, 400),
    format: row.format === "json" ? "json" : "text", template: string(row.template, 16000),
  }));
  const widgets = rows(raw.widgets).filter((row) =>
    typeof row.kind === "string" && Object.prototype.hasOwnProperty.call(widgetLabels, row.kind))
    .map((row): MiniAppWidget => ({
      id: string(row.id), kind: row.kind as WidgetKind, label: string(row.label),
      directoryRequired: row.directoryRequired !== false,
      viewGroup: string(row.viewGroup).trim() || undefined,
      viewLabel: string(row.viewLabel).trim() || undefined,
      editPrefix: string(row.editPrefix, 400) || undefined,
      contentTag: string(row.contentTag, 64).trim() || undefined,
      input: string(row.input), output: string(row.output), field: string(row.field),
      valuePath: string(row.valuePath), payload: string(row.payload, 16000),
      latitude: string(row.latitude), longitude: string(row.longitude), wide: row.wide === true,
      pair: string(row.pair, 80) || undefined,
      placement: readWidgetPlacement(row.placement),
      bounds: readWidgetBounds(row.bounds),
      sizing: readWidgetSizing(row.sizing, row.kind as WidgetKind),
      submitLabel: string(row.submitLabel), unit: string(row.unit, 32), content: string(row.content, 16000),
      columns: Array.isArray(row.columns) ? rows(row.columns.slice(0, 8)).map((column, index) => ({
        id: `column-${index}`, label: string(column.label), path: string(column.path),
      })) : undefined,
      fields: Array.isArray(row.fields) ? rows(row.fields.slice(0, 12)).map((field, index) => ({
        id: `field-${index}`, name: string(field.name, 64), label: string(field.label),
        kind: typeof field.kind === "string" && Object.prototype.hasOwnProperty.call(formFieldLabels, field.kind)
          ? field.kind as FormFieldKind : "text",
        required: field.required === true,
      })) : undefined,
    }));
  if (widgets.length !== raw.widgets.length
    || raw.widgets.some((row, index) => record(row).bounds != null && !widgets[index].bounds)) return null;
  for (const group of [inputs, outputs, widgets]) {
    if (new Set(group.map(({ id }) => id)).size !== group.length
      || group.some(({ id }) => !/^[A-Za-z0-9_-]{1,80}$/.test(id))) return null;
  }
  return { name: string(proposal.name, 100).trim(), design: { version: 1, icon: readAppIcon(raw.icon), inputs, outputs, widgets } };
}

export function parseMiniApp(value: unknown): MiniApp | null {
  const app = record(value);
  const parsed = parseDesignProposal(app);
  if (!parsed || !parsed.name || typeof app.id !== "string"
    || typeof app.workflowName !== "string" || typeof app.workflowPath !== "string") return null;
  return { ...parsed, id: app.id, workflowName: app.workflowName, workflowPath: app.workflowPath, hidden: app.hidden === true };
}

export function acceptsOutput(widget: MiniAppWidget, format: MiniAppOutput["format"]) {
  if (needsInput(widget.kind)) return false;
  if (widget.kind === "chat") return format === "text";
  if (needsRows(widget.kind)) return format === "json";
  return true;
}

export function widgetIssues(widget: MiniAppWidget, design: MiniAppDesign) {
  const input = design.inputs.some(({ id }) => id === widget.input);
  const output = design.outputs.find(({ id }) => id === widget.output);
  const fields = widget.fields ?? [];
  const fieldNames = new Set(fields.map(({ name }) => name.trim()));
  return {
    label: !widget.label.trim(),
    input: (needsInput(widget.kind) || Boolean(widget.input)) && !input,
    output: !needsInput(widget.kind) && widget.kind !== "pdf" && !(widget.kind === "text" && !widget.output && widget.content?.trim())
      && (!output || !acceptsOutput(widget, output.format)),
    options: widget.kind === "form" && (!fields.length || fieldNames.size !== fields.length || fields.some(({ name, label }) => !name.trim() || !label.trim()))
      || widget.kind === "table" && Boolean(widget.columns?.some(({ label }) => !label.trim())),
  };
}

export function validPorts(design: MiniAppDesign, nodes: LoorsFlowNode[]) {
  const outputNodes = new Set(design.outputs.map((output) => output.nodeId));
  return outputNodes.size === design.outputs.length
    && design.inputs.every((input) => input.label.trim() &&
      nodes.some((node) => node.id === input.nodeId && ["task_input", "trigger"].includes(node.data.kind)))
    && design.outputs.every((output) => output.label.trim() && output.template.trim() &&
      nodes.some((node) => node.id === output.nodeId && node.data.kind === "output"));
}

export function validDesign(design: MiniAppDesign, nodes: LoorsFlowNode[]) {
  return design.widgets.length > 0 && canvasWithinLimits(design.widgets) && validPorts(design, nodes)
    && design.widgets.every((widget) => !Object.values(widgetIssues(widget, design)).some(Boolean));
}

export function outputBinding(appId: string, output: MiniAppOutput) {
  return { appId, port: output.id, format: output.format, template: output.template };
}

export function getField(value: unknown, field: string): unknown {
  if (!field.trim()) return value;
  return field.trim().split(".").reduce<unknown>((current, part) => (
    current !== null && typeof current === "object" && Object.prototype.hasOwnProperty.call(current, part)
      ? (current as Record<string, unknown>)[part]
      : undefined
  ), value);
}

export function valueText(value: unknown): string {
  return typeof value === "string" ? value : value == null ? "" : JSON.stringify(value, null, 2);
}
