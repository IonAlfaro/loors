/** Shared canvas surface for the workflow and interface editors. */
import type { ComponentPropsWithRef } from "react";

export function StudioCanvasSurface({ className = "", ...props }: ComponentPropsWithRef<"main">) {
  return <main {...props} className={`studio-canvas-surface ${className}`} />;
}
