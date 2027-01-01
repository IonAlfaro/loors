/** Initial desktop canvas geometry for newly placed components. */
import type { MiniAppWidget, WidgetKind } from "./model";

const initialSizes: Record<WidgetKind, [number, number]> = {
  pdf: [560, 600],
  directory: [320, 100],
  chat: [520, 300],
  form: [400, 280],
  button: [160, 56],
  text: [320, 96],
  metric: [200, 100],
  list: [280, 150],
  table: [480, 220],
  map: [440, 280],
};

export function nextCanvasBounds(kind: WidgetKind, widgets: MiniAppWidget[]): NonNullable<MiniAppWidget["bounds"]> {
  const [width, height] = initialSizes[kind];
  const bottom = Math.max(0, ...widgets.map((widget) => widget.bounds ? widget.bounds.y + widget.bounds.height : 0));
  return { x: 0, y: bottom ? bottom + 16 : 0, width, height, unit: "px" };
}

export function withCanvasBounds(widgets: MiniAppWidget[]): MiniAppWidget[] {
  const positioned: MiniAppWidget[] = [];
  for (const widget of widgets) {
    positioned.push(widget.bounds ? widget : { ...widget, bounds: nextCanvasBounds(widget.kind, positioned) });
  }
  return positioned;
}
