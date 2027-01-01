/** The component palette, defaults and sample data for the design canvas. */

import { Activity, FileText, FolderOpen, List, MapPin, MessageSquare, MousePointerClick, Table2, TextCursorInput, Type } from "lucide-react";
import type { Translate } from "../../translations/translate";
import { needsRows, widgetLabels, type MiniAppWidget, type PublishedValue, type WidgetKind } from "./model";

export const componentIcons = {
  pdf: FileText,
  directory: FolderOpen,
  chat: MessageSquare, button: MousePointerClick, form: TextCursorInput, text: Type,
  list: List, table: Table2, metric: Activity, map: MapPin,
};

export const componentGroups = [
  { label: "Actions", kinds: ["chat", "form", "button", "directory"] },
  { label: "Display", kinds: ["text", "metric", "list", "table", "map", "pdf"] },
] as const;

export function newInterfaceId() {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

export function newWidget(kind: WidgetKind, L: Translate): MiniAppWidget {
  return {
    id: newInterfaceId(), kind, label: L(widgetLabels[kind]), input: "", output: "", field: "",
    latitude: "", longitude: "", wide: ["chat", "form", "table", "map"].includes(kind),
    ...(kind === "text" && { content: L("Example output") }),
    ...(kind === "form" && { fields: [
      { id: newInterfaceId(), name: "name", label: L("Name"), kind: "text", required: true },
      { id: newInterfaceId(), name: "details", label: L("Details"), kind: "multiline", required: false },
    ] }),
  };
}

function atPath(path: string | undefined, value: unknown, root: unknown = {}): unknown {
  const [key, ...rest] = (path ?? "").split(".").map((part) => part.trim()).filter(Boolean);
  if (!key) return value;
  const previous = root && typeof root === "object" && !Array.isArray(root) ? root as Record<string, unknown> : {};
  const child = Object.prototype.hasOwnProperty.call(previous, key) ? previous[key] : undefined;
  return { ...previous, [key]: atPath(rest.join("."), value, child) };
}

function sampleValue(widget: MiniAppWidget, L: Translate): unknown {
  if (widget.kind === "metric") return atPath(widget.field, 128);
  if (!needsRows(widget.kind)) return atPath(widget.field, L("Example output"));
  const rows = [L("First item"), L("Second item")];
  if (widget.kind === "table") {
    if (widget.columns?.length) return atPath(widget.valuePath, rows.map((item) =>
      widget.columns!.reduce<unknown>((row, column) => atPath(column.path, item, row), {}),
    ));
    return atPath(widget.valuePath, rows.map((name, index) => ({ [L("Name")]: name, [L("Value")]: (index + 1) * 12 })));
  }
  if (widget.kind === "map") {
    const locations = [{ label: "Madrid", lat: 40.42, lon: -3.7 }, { label: "Oslo", lat: 59.91, lon: 10.75 }];
    return atPath(widget.valuePath, locations.map(({ label, lat, lon }) => {
      const point = atPath(widget.latitude || "latitude", lat, atPath(widget.field || "name", label));
      return atPath(widget.longitude || "longitude", lon, point);
    }));
  }
  return atPath(widget.valuePath, rows.map((item) => atPath(widget.field, item)));
}

export function previewData(widgets: MiniAppWidget[], L: Translate): ReadonlyMap<string, PublishedValue[]> {
  return new Map(widgets.map((widget) => [widget.id, [{ seq: 1, port: widget.id, value: sampleValue(widget, L) }]]));
}
