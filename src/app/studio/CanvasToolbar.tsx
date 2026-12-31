/** The buttons over the canvas: zoom, arrange, resource lines and minimap. */

import { Panel, useStore } from "@xyflow/react";
import { Crosshair, Eye, EyeOff, LayoutGrid, Map as MapIcon, Maximize, Minus, Plus } from "lucide-react";
import { tr } from "../../translations/translate.ts";
import type { StudioCtx } from "../useStudioState";

/** Its own component so that zooming re-renders this number and nothing else. */
function CanvasZoom({ label }: { label: string }) {
  const percent = useStore((flow) => Math.round(flow.transform[2] * 100));
  return <output className="canvas-zoom tabular-nums" aria-label={label}>{percent}%</output>;
}

export function CanvasToolbar({
  ctx,
  showMinimap,
  toggleMinimap,
}: {
  ctx: StudioCtx;
  showMinimap: boolean;
  toggleMinimap: () => void;
}) {
  const {
    locale,
    zoomOut,
    zoomIn,
    fitView,
    t,
    autoLayout,
    dimResourceEdges,
    setDimResourceEdges,
    selectedNodeId,
    focusHarnessNode,
  } = ctx;
  return (
    <Panel position="bottom-left" className="canvas-toolbar">
      <div className="canvas-toolbar-group">
        <button type="button" className="canvas-tool-btn" title={tr(locale, "Zoom out")} aria-label={tr(locale, "Zoom out")} onClick={() => zoomOut({ duration: 160 })}>
          <Minus size={16} />
        </button>
        <CanvasZoom label={tr(locale, "Canvas zoom")} />
        <button type="button" className="canvas-tool-btn" title={tr(locale, "Zoom in")} aria-label={tr(locale, "Zoom in")} onClick={() => zoomIn({ duration: 160 })}>
          <Plus size={16} />
        </button>
        <button type="button" className="canvas-tool-btn" title={tr(locale, "Fit to view")} aria-label={tr(locale, "Fit to view")} onClick={() => fitView({ padding: 0.16, duration: 250 })}>
          <Maximize size={16} />
        </button>
      </div>
      <span className="canvas-toolbar-sep" aria-hidden="true" />
      <div className="canvas-toolbar-group">
        <button
          type="button"
          className="canvas-tool-btn has-label"
          title={t("canvas.arrange")}
          onClick={() => {
            autoLayout();
            setTimeout(() => fitView({ padding: 0.16, duration: 250 }), 30);
          }}
        >
          <LayoutGrid size={16} />
          <span>{t("canvas.arrange")}</span>
        </button>
        <button
          type="button"
          className={`canvas-tool-btn ${dimResourceEdges ? "active" : ""}`}
          aria-pressed={dimResourceEdges}
          aria-label={tr(locale, "Dim resource connections")}
          title={tr(locale, "Dim resource connections")}
          onClick={() => setDimResourceEdges(!dimResourceEdges)}
        >
          {dimResourceEdges ? <EyeOff size={16} /> : <Eye size={16} />}
        </button>
        <button
          type="button"
          className={`canvas-tool-btn ${showMinimap ? "active" : ""}`}
          aria-pressed={showMinimap}
          aria-label={tr(locale, "Minimap")}
          title={tr(locale, "Minimap")}
          onClick={toggleMinimap}
        >
          <MapIcon size={16} />
        </button>
        {selectedNodeId && (
          <button
            type="button"
            className="canvas-tool-btn"
            title={tr(locale, "Center selection")}
            aria-label={tr(locale, "Center selection")}
            onClick={() => focusHarnessNode(selectedNodeId)}
          >
            <Crosshair size={16} />
          </button>
        )}
      </div>
    </Panel>
  );
}
