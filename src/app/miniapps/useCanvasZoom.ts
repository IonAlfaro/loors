/** Zooms the interface canvas around the pointer and preserves its scroll position when possible. */
import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";

const MIN_ZOOM = 0.2;
const MAX_ZOOM = 2;

export function useCanvasZoom(stageRef: RefObject<HTMLElement | null>, enabled: boolean) {
  const [zoom, setZoom] = useState(1);
  const anchor = useRef<{ x: number; y: number; clientX: number; clientY: number } | null>(null);

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage || !enabled) return;

    const onWheel = (event: WheelEvent) => {
      const layout = stage.querySelector(".miniapp-layout");
      if (!layout || !event.deltaY || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
      event.preventDefault();
      const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? stage.clientHeight : 1;
      const factor = Math.exp(-event.deltaY * unit * 0.002);
      const next = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, zoom * factor));
      if (next === zoom) return;
      const rect = layout.getBoundingClientRect();
      anchor.current = {
        x: (event.clientX - rect.left) / zoom,
        y: (event.clientY - rect.top) / zoom,
        clientX: event.clientX,
        clientY: event.clientY,
      };
      setZoom(next);
    };

    stage.addEventListener("wheel", onWheel, { passive: false });
    return () => stage.removeEventListener("wheel", onWheel);
  }, [enabled, stageRef, zoom]);

  useLayoutEffect(() => {
    const point = anchor.current;
    anchor.current = null;
    const stage = stageRef.current;
    const layout = stage?.querySelector(".miniapp-layout");
    if (!point || !stage || !layout || !enabled) return;
    const rect = layout.getBoundingClientRect();
    stage.scrollBy(rect.left + point.x * zoom - point.clientX, rect.top + point.y * zoom - point.clientY);
  }, [enabled, stageRef, zoom]);

  return { zoom, setZoom, MIN_ZOOM, MAX_ZOOM };
}
