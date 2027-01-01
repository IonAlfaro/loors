/** The shared component grid, with optional selection and reordering on the design canvas. */

import { type CSSProperties } from "react";
import { GripVertical } from "lucide-react";
import type { Translate } from "../../translations/translate";
import { MiniAppChat } from "./MiniAppChat";
import { MiniAppForm } from "./MiniAppForm";
import { MiniAppList, MiniAppMap, MiniAppMetric, MiniAppTable } from "./MiniAppData";
import { defaultWidgetSizing, getField, valueText, type MiniApp, type MiniAppWidget, type PublishedValue } from "./model";
import { widgetPairSide, type DropSide } from "./widgetPlacement";
import { resizeDirections, useFreeCanvas } from "./useFreeCanvas";
import { EditableDocument } from "./EditableDocument";
import { DirectorySelector } from "./DirectorySelector";
import { PdfViewer } from "./PdfViewer";

export type SendInput = (id: string, payload: string) => Promise<boolean>;

interface LayoutEditing {
  selected: string | null;
  select: (id: string) => void;
  place: (id: string, targetId: string, side: DropSide) => void;
  setBounds: (bounds: Record<string, NonNullable<MiniAppWidget["bounds"]>>) => void;
}

function Widget({ widget, records, send, busy, sample, L, directories, chooseDirectory, workspace, revision }: {
  widget: MiniAppWidget;
  records: PublishedValue[];
  send: SendInput;
  busy: boolean;
  sample: boolean;
  L: Translate;
  directories?: Record<string, string>;
  chooseDirectory?: (input: string) => void;
  workspace?: string;
  revision: number;
}) {
  const latest = records[records.length - 1]?.value;
  const projected = getField(latest, widget.valuePath ?? "");
  const rows = Array.isArray(projected) ? projected : [];
  const select = widget.input ? (entry: unknown) => void send(widget.input, valueText(entry)) : undefined;
  const rowProps = { widget, rows, select, busy, L };
  const clear = <p className="miniapp-empty">{L("Waiting for workflow output.")}</p>;
  switch (widget.kind) {
    case "pdf":
      return <PdfViewer key={revision} source={typeof latest === "string" && widget.output ? latest : widget.content ?? ""} workspace={workspace} L={L} />;
    case "directory":
      return <DirectorySelector path={directories?.[widget.input] ?? ""} required={widget.directoryRequired !== false}
        choose={() => chooseDirectory?.(widget.input)} L={L} />;
    case "chat":
      return <MiniAppChat label={widget.label} records={records} busy={busy} sample={sample}
        L={L} send={widget.input ? (text) => send(widget.input, text) : undefined} />;
    case "button":
      return <button type="button" className="btn-primary" disabled={busy}
        onClick={() => void send(widget.input, widget.payload ?? "")}>{widget.label}</button>;
    case "form":
      return <MiniAppForm fields={widget.fields ?? []} submitLabel={widget.submitLabel} busy={busy}
        send={(value) => send(widget.input, value)} L={L} />;
    case "list":
      return rows.length ? <MiniAppList {...rowProps} /> : clear;
    case "table":
      return rows.length ? <MiniAppTable {...rowProps} /> : clear;
    case "map":
      return rows.length ? <MiniAppMap {...rowProps} /> : clear;
    case "metric":
      return <MiniAppMetric value={getField(latest, widget.field)} unit={widget.unit} />;
    case "text": {
      const text = widget.output ? getField(latest, widget.field) : widget.content;
      if (widget.input && widget.output) return <EditableDocument value={valueText(text)}
        busy={busy} save={(content) => send(widget.input, `Documento editado por el candidato:\n${content}`)} L={L} />;
      return text === undefined ? clear : <pre className="miniapp-output-text">{valueText(text)}</pre>;
    }
  }
}

export function MiniAppLayout({ app, outputs, send, busy, L, editing, sample = false, directories, chooseDirectory, workspace }: {
  app: MiniApp;
  outputs: ReadonlyMap<string, PublishedValue[]>;
  send: SendInput;
  busy: boolean;
  L: Translate;
  editing?: LayoutEditing;
  sample?: boolean;
  directories?: Record<string, string>;
  chooseDirectory?: (input: string) => void;
  workspace?: string;
}) {
  const { canvas, draft, start, extraHeight, extraWidth } = useFreeCanvas(editing?.setBounds);
  const revision = Math.max(0, ...Array.from(outputs.values()).flatMap((records) => records.map((record) => record.seq)));
  const free = Boolean(draft || app.design.widgets.some((widget) => widget.bounds));
  const customLayout = app.design.widgets.some((widget) => widget.placement);
  const positions = app.design.widgets.map((widget, index) => draft?.[widget.id] ?? widget.bounds ?? {
    x: 0, y: Math.max(0, ...app.design.widgets.map((item) => item.bounds ? item.bounds.y + item.bounds.height + 12 : 0)) + index * 160,
    width: widget.wide ? 100 : 48, height: 148,
  });
  const canvasHeight = Math.max(0, ...positions.map((position) => position.y + position.height)) + 12;
  const canvasWidth = Math.max(extraWidth, ...positions.filter((position) => position.unit === "px").map((position) => position.x + position.width + 12));
  const fixedWidth = free && positions.every((position) => position.unit === "px");
  return <div ref={canvas} data-editing={editing ? "" : undefined} style={free ? {
    minHeight: Math.max(canvasHeight, extraHeight),
    minWidth: canvasWidth,
    width: fixedWidth ? canvasWidth : undefined,
  } : undefined} className={free ? "miniapp-layout miniapp-layout-free" : customLayout ? "miniapp-layout miniapp-layout-custom" : "miniapp-layout"}>{app.design.widgets.map((widget, index) => {
    const pairSide = widgetPairSide(app.design.widgets, index);
    const classes = [
      "miniapp-widget",
      widget.wide && "miniapp-widget-wide",
      pairSide && `miniapp-widget-${pairSide}`,
      widget.kind === "chat" && "miniapp-chat-widget",
      editing?.selected === widget.id && "miniapp-widget-selected",

    ].filter(Boolean).join(" ");
    const sizing = widget.sizing ?? defaultWidgetSizing(widget.kind);
    const sizeStyle = free ? { width: "100%", height: "100%" } as CSSProperties : {
      justifySelf: sizing.width === "fill" ? "stretch" : sizing.horizontal,
      alignSelf: sizing.height === "fill" ? "stretch" : sizing.vertical,
      width: sizing.width === "fixed" ? (sizing.widthPx ?? 240) : sizing.width === "fill" ? "100%" : "fit-content",
      height: sizing.height === "fixed" ? (sizing.heightPx ?? 120) : sizing.height === "fill" ? "100%" : "auto",
      maxWidth: "100%",
    } as CSSProperties;
    const placement = widget.placement;
    const style = placement ? {
      "--widget-column": placement.column,
      "--widget-row": placement.row,
      "--widget-width": placement.width,
      "--widget-height": placement.height,
    } as CSSProperties : undefined;
    const position = positions[index];
    const cellStyle = free ? { position: "absolute", left: position.unit === "px" ? position.x : `${position.x}%`, top: position.y,
      width: position.unit === "px" ? position.width : `${position.width}%`, height: position.height } as CSSProperties : style;
    return <div key={widget.id} data-widget-id={widget.id} className={["miniapp-cell", widget.wide && "miniapp-cell-wide", pairSide && `miniapp-cell-${pairSide}`].filter(Boolean).join(" ")}
      style={cellStyle} data-positioned={placement ? "" : undefined}>
      <section className={classes} style={sizeStyle}
      onClick={editing && (() => editing.select(widget.id))}
      >
      {editing ? (
        <button type="button" className="miniapp-widget-handle" aria-pressed={editing.selected === widget.id}
          onPointerDown={(event) => { editing.select(widget.id); start(event, widget.id, "move"); }}>
          <GripVertical size={14} aria-hidden="true" />
          <span className="truncate-text">{widget.label}</span>
        </button>
      ) : widget.kind !== "button" && widget.kind !== "chat" && <h3>{widget.label}</h3>}
      <div className="miniapp-widget-content" inert={Boolean(editing)}>
        <Widget widget={widget} records={outputs.get(widget.output) ?? []} send={send} busy={busy && !sample} sample={sample} L={L}
          directories={directories} chooseDirectory={chooseDirectory} workspace={workspace} revision={revision} />
      </div>
      {editing?.selected === widget.id && resizeDirections.map((direction) =>
        <button key={direction} type="button" className={`miniapp-resize miniapp-resize-${direction}`}
          aria-label={`${L("Resize")} ${direction}`} onPointerDown={(event) => start(event, widget.id, direction)} />)}
    </section></div>;
  })}</div>;
}
