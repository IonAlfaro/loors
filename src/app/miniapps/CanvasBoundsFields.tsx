/** Precise alternatives to dragging and resizing a component on the canvas. */
import { MAX_CANVAS_EXTENT } from "./canvasBounds";
import type { Translate } from "../../translations/translate";
import type { MiniAppWidget } from "./model";

type Bounds = NonNullable<MiniAppWidget["bounds"]>;

export function CanvasBoundsFields({ bounds, update, L }: {
  bounds: Bounds;
  update: (bounds: Bounds) => boolean;
  L: Translate;
}) {
  const fields = [["x", "X position"], ["y", "Y position"], ["width", "Width"], ["height", "Height"]] as const;
  return <section className="miniapp-editor-section">
    <h3>{L("Position and size")}</h3>
    <div className="miniapp-position-fields">
      {fields.map(([key, label]) => {
        const pixels = bounds.unit === "px" || key === "y" || key === "height";
        const minimum = key === "width" ? pixels ? 48 : 0.1 : key === "height" ? 44
          : key === "x" && !pixels ? 0 : undefined;
        const displayValue = pixels ? Math.round(bounds[key]) : Number(bounds[key].toFixed(2));
        return <label className="field" key={key}>
          <span>{L(label)} ({pixels ? "px" : "%"})</span>
          <input key={displayValue} type="number" min={minimum} step="any" defaultValue={displayValue}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                event.preventDefault();
                event.currentTarget.blur();
              }
            }}
            onBlur={(event) => {
              const input = event.currentTarget;
              const value = input.valueAsNumber;
              if (!Number.isFinite(value)) {
                input.value = String(displayValue);
                return;
              }
              if (value === displayValue) return;
              const next = { ...bounds, [key]: minimum === undefined ? value : Math.max(minimum, value) };
              if (!next.unit) {
                next.x = Math.min(99, next.x);
                next.width = Math.min(100 - next.x, next.width);
              }
              input.value = update(next) ? String(next[key]) : String(displayValue);
            }} />
        </label>;
      })}
    </div>
    <p className="interface-help">{L("The layout must fit within {limit} × {limit} px.", { limit: MAX_CANVAS_EXTENT })}</p>
    <p className="interface-help">{L("Preview keeps the distance between components. Scroll to reach components outside the window.")}</p>
  </section>;
}
