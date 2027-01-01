/** Configure the visible size and alignment of a component within its grid cell. */
import { defaultWidgetSizing, type MiniAppWidget } from "./model";
import type { Translate } from "../../translations/translate";

export function WidgetSizingFields({ widget, patch, L }: {
  widget: MiniAppWidget;
  patch: (change: Partial<MiniAppWidget>) => void;
  L: Translate;
}) {
  const sizing = widget.sizing ?? defaultWidgetSizing(widget.kind);
  const update = (change: Partial<typeof sizing>) => patch({ sizing: { ...sizing, ...change } });
  return <section className="miniapp-sizing-fields">
    <h3>{L("Component size")}</h3>
    {(["width", "height"] as const).map((axis) => <div className="field" key={axis}>
      <label className="field"><span>{L(axis === "width" ? "Width" : "Height")}</span>
        <select value={sizing[axis]} onChange={(event) => update({ [axis]: event.target.value as typeof sizing.width })}>
          <option value="content">{L("Fit content")}</option>
          <option value="fixed">{L("Fixed size")}</option>
          <option value="fill">{L("Fill space")}</option>
        </select>
      </label>
      {sizing[axis] === "fixed" && <label className="field"><span>px</span>
        <input type="number" min={24} max={2000} value={axis === "width" ? sizing.widthPx ?? 240 : sizing.heightPx ?? 120}
          onChange={(event) => {
            const value = event.currentTarget.valueAsNumber;
            if (Number.isFinite(value)) update({ [axis === "width" ? "widthPx" : "heightPx"]: Math.max(24, Math.min(2000, value)) });
          }} />
      </label>}
    </div>)}
    {(["horizontal", "vertical"] as const).map((axis) => <label className="field" key={axis}>
      <span>{L(axis === "horizontal" ? "Horizontal alignment" : "Vertical alignment")}</span>
      <select value={sizing[axis]} onChange={(event) => update({ [axis]: event.target.value as typeof sizing.horizontal })}>
        <option value="start">{L(axis === "horizontal" ? "Left" : "Top")}</option>
        <option value="center">{L("Center")}</option>
        <option value="end">{L(axis === "horizontal" ? "Right" : "Bottom")}</option>
      </select>
    </label>)}
  </section>;
}
