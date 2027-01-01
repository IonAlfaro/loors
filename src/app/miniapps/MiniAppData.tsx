/** Structured output views for rows, coordinates and scalar values. */

import { ChevronRight } from "lucide-react";
import type { Translate } from "../../translations/translate";
import { getField, valueText, type MiniAppColumn, type MiniAppWidget } from "./model";

interface DataProps {
  widget: MiniAppWidget;
  rows: unknown[];
  select?: (entry: unknown) => void;
  busy: boolean;
  L: Translate;
}

export function MiniAppList({ widget, rows, select, busy }: DataProps) {
  return <ul className="miniapp-value-list">{rows.map((entry, index) => {
    const label = valueText(getField(entry, widget.field));
    return <li key={index}>{select ? (
      <button type="button" className="miniapp-list-action" disabled={busy} onClick={() => select(entry)}>
        <span>{label}</span><ChevronRight size={14} aria-hidden="true" />
      </button>
    ) : <span>{label}</span>}</li>;
  })}</ul>;
}

function inferColumns(rows: unknown[], L: Translate): MiniAppColumn[] {
  const keys = new Set(rows.slice(0, 20).flatMap((row) => (
    row && typeof row === "object" && !Array.isArray(row) ? Object.keys(row) : []
  )));
  return keys.size > 0
    ? [...keys].slice(0, 8).map((key) => ({ id: key, label: key, path: key }))
    : [{ id: "value", label: L("Value"), path: "" }];
}

export function MiniAppTable({ widget, rows, select, busy, L }: DataProps) {
  const columns = widget.columns?.length ? widget.columns : inferColumns(rows, L);
  return <div className="miniapp-table-scroll">
    <table className="miniapp-table" aria-label={widget.label}>
      <thead><tr>
        {columns.map((column) => <th scope="col" key={column.id}>{column.label}</th>)}
        {select && <th scope="col"><span className="sr-only">{L("Select row")}</span></th>}
      </tr></thead>
      <tbody>{rows.map((row, index) => <tr key={index}>
        {columns.map((column) => <td key={column.id}>{valueText(getField(row, column.path)) || "—"}</td>)}
        {select && <td><button type="button" className="icon-btn" disabled={busy}
          aria-label={L("Select row {row}", { row: index + 1 })} onClick={() => select(row)}>
          <ChevronRight size={14} />
        </button></td>}
      </tr>)}</tbody>
    </table>
  </div>;
}

export function MiniAppMap({ widget, rows, select, busy, L }: DataProps) {
  const points = rows.flatMap((entry, index) => {
    const lat = getField(entry, widget.latitude || "latitude");
    const lon = getField(entry, widget.longitude || "longitude");
    if (typeof lat !== "number" || typeof lon !== "number" || Math.abs(lat) > 90 || Math.abs(lon) > 180) return [];
    return [{ entry, index, lat, lon, name: valueText(getField(entry, widget.field || "name")) || `${lat}, ${lon}` }];
  });
  if (!points.length) return <p className="miniapp-empty">{L("No coordinates to display.")}</p>;
  return <div className="miniapp-map" role="group" aria-label={L("Coordinate grid")}>
    {points.map(({ entry, index, lat, lon, name }) => (
      <button key={index} type="button" className="miniapp-marker" title={name} aria-label={name}
        style={{ left: `${(lon + 180) / 3.6}%`, top: `${(90 - lat) / 1.8}%` }}
        aria-disabled={!select || busy}
        onClick={() => { if (select && !busy) select(entry); }} />
    ))}
  </div>;
}

export function MiniAppMetric({ value, unit }: { value: unknown; unit?: string }) {
  const display = typeof value === "number" ? value.toLocaleString() : typeof value === "string" ? value : "—";
  return <div className="miniapp-metric">
    <strong>{display}</strong>{unit && <span>{unit}</span>}
  </div>;
}
