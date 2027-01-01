/** Pointer-based movement and resizing for the interface canvas. */
import { useRef, useState, type PointerEvent } from "react";
import type { MiniAppWidget } from "./model";

type Bounds = NonNullable<MiniAppWidget["bounds"]>;
type BoundsMap = Record<string, Bounds>;
type Direction = "move" | "n" | "s" | "e" | "w" | "ne" | "nw" | "se" | "sw";

export function useFreeCanvas(commit?: (bounds: BoundsMap) => void, panBy?: (x: number, y: number) => void,
  origin = { x: 0, y: 0 }, withinLimits?: (bounds: BoundsMap) => boolean) {
  const canvas = useRef<HTMLDivElement>(null);
  const [draft, setDraft] = useState<BoundsMap | null>(null);

  function start(event: PointerEvent<HTMLElement>, id: string, direction: Direction) {
    if (!commit || event.button !== 0 || !canvas.current) return;
    const element = canvas.current;
    const area = element.getBoundingClientRect();
    if (!area.width || !element.offsetWidth) return;
    const zoom = area.width / element.offsetWidth;
    event.preventDefault();
    event.stopPropagation();
    const initial: BoundsMap = {};
    element.querySelectorAll<HTMLElement>("[data-widget-id]").forEach((cell) => {
      const widgetId = cell.dataset.widgetId;
      const box = (cell.querySelector(".miniapp-widget") ?? cell).getBoundingClientRect();
      if (widgetId) initial[widgetId] = {
        x: (box.left - area.left) / zoom + origin.x,
        y: (box.top - area.top) / zoom + origin.y,
        width: Math.max(48, box.width / zoom),
        unit: "px",
        height: Math.max(44, box.height / zoom),
      };
    });
    const original = initial[id];
    if (!original) return;
    const startX = event.clientX;
    const startY = event.clientY;
    const scroller = element.closest<HTMLElement>(".interface-stage");
    let pointerX = startX;
    let pointerY = startY;
    let frame = 0;
    let latest = initial;
    let moved = false;
    let needsUpdate = false;
    setDraft(initial);
    const update = () => {
      const currentArea = element.getBoundingClientRect();
      const dx = (pointerX - currentArea.left - (startX - area.left)) / zoom;
      const dy = (pointerY - currentArea.top - (startY - area.top)) / zoom;
      const next = { ...original };
      if (direction === "move") {
        next.x = original.x + dx;
        next.y = original.y + dy;
      } else {
        const minimumWidth = 48;
        if (direction.includes("e")) next.width = Math.max(minimumWidth, original.width + dx);
        if (direction.includes("w")) {
          next.x = Math.min(original.x + original.width - minimumWidth, original.x + dx);
          next.width = original.x + original.width - next.x;
        }
        if (direction.includes("s")) next.height = Math.max(44, original.height + dy);
        if (direction.includes("n")) {
          next.y = Math.min(original.y + original.height - 44, original.y + dy);
          next.height = original.y + original.height - next.y;
        }
      }
      latest = { ...initial, [id]: next };
      if (!withinLimits || withinLimits(latest)) setDraft(latest);
    };
    const tick = () => {
      if (needsUpdate) {
        update();
        needsUpdate = false;
      }
      if (scroller && panBy && moved) {
        const viewport = scroller.getBoundingClientRect();
        const edge = 48;
        const speed = (position: number, low: number, high: number) =>
          position < low + edge ? -Math.min(18, (low + edge - position) / 3)
            : position > high - edge ? Math.min(18, (position - high + edge) / 3) : 0;
        const vertical = speed(pointerY, viewport.top, viewport.bottom);
        const horizontal = speed(pointerX, viewport.left, viewport.right);
        if (horizontal || vertical) {
          panBy(-horizontal, -vertical);
          needsUpdate = true;
        }
      }
      frame = requestAnimationFrame(tick);
    };
    const move = (pointer: globalThis.PointerEvent) => {
      if (pointer.pointerId !== event.pointerId) return;
      pointerX = pointer.clientX;
      pointerY = pointer.clientY;
      if (!moved && Math.abs(pointerX - startX) + Math.abs(pointerY - startY) < 3) return;
      moved = true;
      update();
    };
    frame = requestAnimationFrame(tick);
    const finish = (pointer: globalThis.PointerEvent) => {
      if (pointer.pointerId !== event.pointerId) return;
      cleanup();
      if (moved && pointer.type !== "pointercancel") {
        update();
        commit(latest);
      }
      setDraft(null);
    };
    function cleanup() {
      cancelAnimationFrame(frame);
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
    }
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
  }
  return { canvas, draft, start };
}

export const resizeDirections = ["n", "s", "e", "w", "ne", "nw", "se", "sw"] as const;
