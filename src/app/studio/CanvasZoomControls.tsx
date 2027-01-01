/** The same zoom and fit controls for both Studio canvases. */
import { Maximize, Minus, Plus } from "lucide-react";
import { tr, type Locale } from "../../translations/translate";

export function CanvasZoomControls({ locale, percent, zoomIn, zoomOut, fit }: {
  locale: Locale; percent: number; zoomIn: () => void; zoomOut: () => void; fit: () => void;
}) {
  return <div className="canvas-toolbar-group">
    <button type="button" className="canvas-tool-btn" title={tr(locale, "Zoom out")} aria-label={tr(locale, "Zoom out")} onClick={zoomOut}>
      <Minus size={16} />
    </button>
    <output className="canvas-zoom tabular-nums" aria-label={tr(locale, "Canvas zoom")}>{percent}%</output>
    <button type="button" className="canvas-tool-btn" title={tr(locale, "Zoom in")} aria-label={tr(locale, "Zoom in")} onClick={zoomIn}>
      <Plus size={16} />
    </button>
    <button type="button" className="canvas-tool-btn" title={tr(locale, "Fit to view")} aria-label={tr(locale, "Fit to view")} onClick={fit}>
      <Maximize size={16} />
    </button>
  </div>;
}
