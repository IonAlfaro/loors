/** Shared canvas surface for the workflow and interface editors. */
import { useId, type ComponentPropsWithRef } from "react";

export function StudioCanvasSurface({ className = "", ...props }: ComponentPropsWithRef<"main">) {
  return <main {...props} className={`studio-canvas-surface ${className}`} />;
}


export const studioCanvasDots = { gap: 22, size: 1, color: "var(--line)" };

export function StudioCanvasPattern({ x, y, zoom }: { x: number; y: number; zoom: number }) {
  const id = useId();
  const gap = studioCanvasDots.gap * zoom;
  const radius = studioCanvasDots.size * zoom / 2;
  return (
    <svg className="studio-canvas-pattern" aria-hidden="true">
      <defs>
        <pattern id={id} x={x % gap} y={y % gap} width={gap} height={gap} patternUnits="userSpaceOnUse">
          <circle cx={gap / 2 + radius} cy={gap / 2 + radius} r={radius} fill={studioCanvasDots.color} />
        </pattern>
      </defs>
      <rect width="100%" height="100%" fill={`url(#${id})`} />
    </svg>
  );
}
