/** Arrange adjacent widgets into rows while preserving the document's reading order. */
import type { MiniAppWidget } from "./model";

export type DropSide = "before" | "after" | "left" | "right";

export function placeWidget(widgets: MiniAppWidget[], id: string, targetId: string, side: DropSide): MiniAppWidget[] {
  const moved = widgets.find((widget) => widget.id === id);
  const target = widgets.find((widget) => widget.id === targetId);
  if (!moved || !target || id === targetId) return widgets;

  // Detach both widgets from any previous pair before forming the new row.
  const oldPairs = new Set([moved.pair, ...(side === "left" || side === "right" ? [target.pair] : [])].filter(Boolean));
  const detached = widgets.filter((widget) => widget.id !== id).map((widget) =>
    widget.pair && oldPairs.has(widget.pair) ? { ...widget, pair: undefined } : widget,
  );
  const index = detached.findIndex((widget) => widget.id === targetId);
  if (side === "left" || side === "right") {
    const pair = targetId;
    const anchor = { ...detached[index], wide: false, pair };
    const item = { ...moved, wide: false, pair };
    detached.splice(index, 1, ...(side === "left" ? [item, anchor] : [anchor, item]));
  } else {
    const targetPair = detached[index].pair;
    const boundary = side === "after" && targetPair && detached[index + 1]?.pair === targetPair
      ? index + 2 : side === "before" && targetPair && detached[index - 1]?.pair === targetPair ? index - 1
      : index + (side === "after" ? 1 : 0);
    detached.splice(boundary, 0, { ...moved, pair: undefined });
  }
  return detached;
}

export function dropSide(rect: DOMRect, x: number, y: number): DropSide {
  const horizontal = (x - rect.left) / Math.max(1, rect.width);
  const vertical = (y - rect.top) / Math.max(1, rect.height);
  if (horizontal < 0.25) return "left";
  if (horizontal > 0.75) return "right";
  return vertical < 0.5 ? "before" : "after";
}

export function widgetPairSide(widgets: MiniAppWidget[], index: number): "left" | "right" | undefined {
  const pair = widgets[index].pair;
  if (!pair) return undefined;
  if (index > 0 && widgets[index - 1].pair === pair) return "right";
  if (widgets[index + 1]?.pair === pair) return "left";
  return undefined;
}
