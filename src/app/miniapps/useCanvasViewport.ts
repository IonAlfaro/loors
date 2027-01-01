/** Controls the camera of the free canvas without reflowing its contents. */
import { useCallback, useEffect, useRef, useState, type RefObject } from "react";

const MIN_ZOOM = 0.2;
const MAX_ZOOM = 2;
const FIT_MARGIN = 20;
const TOOLBAR_SPACE = 60;

export function useCanvasViewport(stageRef: RefObject<HTMLElement | null>, enabled: boolean) {
  const [view, setView] = useState({ x: 0, y: 0, zoom: 1 });
  const camera = useRef(view);
  const [panning, setPanning] = useState(false);
  const apply = useCallback((next: typeof view) => {
    camera.current = next;
    setView(next);
  }, []);
  const panBy = useCallback((x: number, y: number) => {
    if (!x && !y) return;
    const current = camera.current;
    apply({ ...current, x: current.x + x, y: current.y + y });
  }, [apply]);

  const zoomAt = useCallback((factor: number, x: number, y: number) => {
    const current = camera.current;
    const zoom = Math.min(MAX_ZOOM, Math.max(Math.min(MIN_ZOOM, current.zoom), current.zoom * factor));
    if (zoom === current.zoom) return;
    const ratio = zoom / current.zoom;
    apply({ zoom, x: x - (x - current.x) * ratio, y: y - (y - current.y) * ratio });
  }, [apply]);

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage || !enabled) return;
    let drag: { id: number; x: number; y: number } | undefined;

    const wheel = (event: WheelEvent) => {
      if (!stage.querySelector(".miniapp-layout") || !event.deltaY || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
      event.preventDefault();
      const rect = stage.getBoundingClientRect();
      const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? stage.clientHeight : 1;
      zoomAt(Math.exp(-event.deltaY * unit * 0.002), event.clientX - rect.left, event.clientY - rect.top);
    };
    const down = (event: PointerEvent) => {
      if (event.button !== 0 && event.button !== 1) return;
      const target = event.target;
      if (event.button === 0 && target instanceof Element &&
        target.closest("button, input, textarea, select, a, [contenteditable]")) return;
      event.preventDefault();
      drag = { id: event.pointerId, x: event.clientX, y: event.clientY };
      stage.setPointerCapture(event.pointerId);
      setPanning(true);
    };
    const move = (event: PointerEvent) => {
      if (drag?.id !== event.pointerId) return;
      panBy(event.clientX - drag.x, event.clientY - drag.y);
      drag = { id: event.pointerId, x: event.clientX, y: event.clientY };
    };
    const end = (event: PointerEvent) => {
      if (drag?.id !== event.pointerId) return;
      drag = undefined;
      setPanning(false);
      if (stage.hasPointerCapture(event.pointerId)) stage.releasePointerCapture(event.pointerId);
    };

    stage.addEventListener("wheel", wheel, { passive: false });
    stage.addEventListener("pointerdown", down);
    stage.addEventListener("pointermove", move);
    stage.addEventListener("pointerup", end);
    stage.addEventListener("pointercancel", end);
    stage.addEventListener("lostpointercapture", end);
    return () => {
      stage.removeEventListener("wheel", wheel);
      stage.removeEventListener("pointerdown", down);
      stage.removeEventListener("pointermove", move);
      stage.removeEventListener("pointerup", end);
      stage.removeEventListener("pointercancel", end);
      stage.removeEventListener("lostpointercapture", end);
      setPanning(false);
    };
  }, [enabled, stageRef, panBy, zoomAt]);

  function zoomBy(factor: number) {
    const stage = stageRef.current;
    if (stage) zoomAt(factor, stage.clientWidth / 2, stage.clientHeight / 2);
  }

  function fit() {
    const stage = stageRef.current;
    const widgets = stage?.querySelectorAll<HTMLElement>("[data-widget-id]");
    if (!stage || !widgets?.length) return;
    const boxes = Array.from(widgets, (widget) => widget.getBoundingClientRect());
    const left = Math.min(...boxes.map((box) => box.left));
    const top = Math.min(...boxes.map((box) => box.top));
    const right = Math.max(...boxes.map((box) => box.right));
    const bottom = Math.max(...boxes.map((box) => box.bottom));
    const current = camera.current;
    const rect = stage.getBoundingClientRect();
    const width = (right - left) / current.zoom;
    const height = (bottom - top) / current.zoom;
    const availableHeight = stage.clientHeight - TOOLBAR_SPACE;
    const availableWidth = stage.clientWidth - FIT_MARGIN * 2;
    const fitHeight = availableHeight - FIT_MARGIN * 2;
    if (availableWidth <= 0 || fitHeight <= 0 || width <= 0 || height <= 0) return;
    const zoom = Math.min(1, availableWidth / width, fitHeight / height);
    const centerX = ((left + right) / 2 - rect.left - current.x) / current.zoom;
    const centerY = ((top + bottom) / 2 - rect.top - current.y) / current.zoom;
    apply({ zoom, x: stage.clientWidth / 2 - centerX * zoom, y: availableHeight / 2 - centerY * zoom });
  }

  return { view, panning, panBy, zoomBy, fit };
}
