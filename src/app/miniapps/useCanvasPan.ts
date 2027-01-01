import { useEffect, useRef, useState, type RefObject } from "react";

/** Pans the editor surface without changing the coordinates of its widgets. */
export function useCanvasPan(stageRef: RefObject<HTMLElement | null>, enabled: boolean) {
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [panning, setPanning] = useState(false);
  const position = useRef(pan);

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage || !enabled) return;
    let drag: { id: number; x: number; y: number; originX: number; originY: number } | null = null;
    const down = (event: PointerEvent) => {
      if (event.button !== 0 && event.button !== 1) return;
      const target = event.target as Element;
      if (event.button === 0 && target.closest("button, input, textarea, select, a, .miniapp-widget-handle, .miniapp-resize")) return;
      event.preventDefault();
      drag = { id: event.pointerId, x: event.clientX, y: event.clientY, originX: position.current.x, originY: position.current.y };
      stage.setPointerCapture(event.pointerId);
      setPanning(true);
    };
    const move = (event: PointerEvent) => {
      if (!drag || event.pointerId !== drag.id) return;
      position.current = { x: drag.originX + event.clientX - drag.x, y: drag.originY + event.clientY - drag.y };
      setPan(position.current);
    };
    const end = (event: PointerEvent) => {
      if (!drag || event.pointerId !== drag.id) return;
      drag = null;
      setPanning(false);
      if (stage.hasPointerCapture(event.pointerId)) stage.releasePointerCapture(event.pointerId);
    };
    stage.addEventListener("pointerdown", down);
    stage.addEventListener("pointermove", move);
    stage.addEventListener("pointerup", end);
    stage.addEventListener("pointercancel", end);
    stage.addEventListener("lostpointercapture", end);
    return () => {
      stage.removeEventListener("pointerdown", down);
      stage.removeEventListener("pointermove", move);
      stage.removeEventListener("pointerup", end);
      stage.removeEventListener("pointercancel", end);
      stage.removeEventListener("lostpointercapture", end);
      setPanning(false);
    };
  }, [enabled, stageRef]);

  const reset = () => { position.current = { x: 0, y: 0 }; setPan(position.current); };
  return { pan, panning, reset };
}
