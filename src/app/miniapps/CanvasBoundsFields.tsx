/** Precise alternatives to dragging and resizing a component on the canvas. */
import type { Translate } from "../../translations/translate";
import type { MiniAppWidget } from "./model";

type Bounds = NonNullable<MiniAppWidget["bounds"]>;

export function CanvasBoundsFields({ bounds, update, L }: {
  bounds: Bounds;
  update: (bounds: Bounds) => void;
  L: Translate;
}) {
  const fields = [["x", "X position"], ["y", "Y position"], ["width", "Width"], ["height", "Height"]] as const;
  return <section className="miniapp-editor-section">
    <h3>{L("Position and size")}</h3>
    <div className="miniapp-position-fields">
      {fields.map(([key, label]) => <label className="field" key={key}>
        <span>{L(label)} ({bounds.unit === "px" || key === "y" || key === "height" ? "px" : "%"})</span>
        <input type="number" min={key === "width" ? bounds.unit === "px" ? 48 : 0.1 : key === "height" ? 44 : 0}
          value={Math.round(bounds[key])} onChange={(event) => {
            const value = event.currentTarget.valueAsNumber;
            if (!Number.isFinite(value)) return;
            const minimum = key === "width" ? bounds.unit === "px" ? 48 : 0.1 : key === "height" ? 44 : 0;
            const next = { ...bounds, [key]: Math.max(minimum, value) };
            if (!next.unit) {
              next.x = Math.min(99, next.x);
              next.width = Math.min(100 - next.x, next.width);
            }
            update(next);
          }} />
      </label>)}
    </div>
  </section>;
}
