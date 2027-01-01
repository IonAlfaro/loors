/** Initial desktop canvas geometry for newly placed components. */
import type { MiniAppWidget, WidgetKind } from "./model";
import limits from "./canvasLimits.json" with { type: "json" };

export const MAX_CANVAS_EXTENT = limits.maxExtent;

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

/** Resolves the older mixed layouts that still have components without bounds. */
export function canvasPositions(widgets: MiniAppWidget[]) {
  const authored = widgets.flatMap(({ bounds }) => bounds ? [bounds] : []);
  const bottom = authored.length ? Math.max(...authored.map(({ y, height }) => y + height + 12)) : 0;
  return widgets.map((widget, index): NonNullable<MiniAppWidget["bounds"]> => widget.bounds ?? {
    x: 0, y: bottom + index * 160, width: widget.wide ? 100 : 48, height: 148,
  });
}

export function canvasExtent(positions: NonNullable<MiniAppWidget["bounds"]>[]) {
  const pixelBounds = positions.filter(({ unit }) => unit === "px");
  const left = pixelBounds.length ? Math.min(...pixelBounds.map(({ x }) => x)) : 0;
  const right = pixelBounds.length ? Math.max(...pixelBounds.map(({ x, width }) => x + width)) : 0;
  const top = positions.length ? Math.min(...positions.map(({ y }) => y)) : 0;
  const bottom = positions.length ? Math.max(...positions.map(({ y, height }) => y + height)) : 0;
  return { left, right, top, bottom, width: right - left, height: bottom - top };
}

export function canvasWithinLimits(widgets: MiniAppWidget[]) {
  if (!widgets.some(({ bounds }) => bounds)) return true;
  const positions = canvasPositions(widgets);
  const extent = canvasExtent(positions);
  return extent.width <= MAX_CANVAS_EXTENT && extent.height <= MAX_CANVAS_EXTENT
    && positions.every(({ x, y, width, height }) =>
      [x, y, x + width, y + height].every((value) => Number.isSafeInteger(Math.trunc(value)))
      && width > 0 && width <= MAX_CANVAS_EXTENT && height > 0 && height <= MAX_CANVAS_EXTENT);
}
