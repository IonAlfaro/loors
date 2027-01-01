/** The shared component grid, with optional selection and reordering on the design canvas. */

import { type CSSProperties } from "react";
import { GripVertical, Inbox } from "lucide-react";
import { canvasExtent, canvasPositions, canvasWithinLimits, MAX_CANVAS_EXTENT } from "./canvasBounds";
import { MiniAppViewGroup } from "./MiniAppViewGroup";
import type { Translate } from "../../translations/translate";
import { MiniAppChat } from "./MiniAppChat";
import { MiniAppForm } from "./MiniAppForm";
import { MiniAppList, MiniAppMap, MiniAppMetric, MiniAppTable } from "./MiniAppData";
import { defaultWidgetSizing, getField, valueText, type MiniApp, type MiniAppWidget, type PublishedValue } from "./model";
import { widgetPairSide } from "./widgetPlacement";
import { resizeDirections, useFreeCanvas } from "./useFreeCanvas";
import { EditableDocument } from "./EditableDocument";
import { DirectorySelector } from "./DirectorySelector";
import { PdfViewer } from "./PdfViewer";

export type SendInput = (id: string, payload: string) => Promise<boolean>;

interface LayoutEditing {
  selected: string | null;
  select: (id: string) => void;
  panBy: (x: number, y: number) => void;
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
  const clear = <p className="miniapp-empty miniapp-output-empty"><Inbox size={20} aria-hidden="true" />{L("Waiting for workflow output.")}</p>;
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
      if (widget.input && widget.output) return <EditableDocument value={valueText(text)} contentTag={widget.contentTag?.trim()}
        busy={busy} save={(content) => send(widget.input, widget.editPrefix ? `${widget.editPrefix}\n${content}` : content)} L={L} />;
      if (!widget.output && text !== undefined) return <p className="miniapp-static-text">{valueText(text)}</p>;
      return text === undefined ? clear : <pre className="miniapp-output-text">{valueText(text)}</pre>;
    }
  }
}

export function MiniAppLayout({ app, outputs, send, busy, L, editing, authoring = Boolean(editing), sample = false, directories, chooseDirectory, workspace }: {
  app: MiniApp;
  outputs: ReadonlyMap<string, PublishedValue[]>;
  send: SendInput;
  busy: boolean;
  L: Translate;
  editing?: LayoutEditing;
  authoring?: boolean;
  sample?: boolean;
  directories?: Record<string, string>;
  chooseDirectory?: (input: string) => void;
  workspace?: string;
}) {
  const authoredPositions = canvasPositions(app.design.widgets);
  const authoredExtent = canvasExtent(authoredPositions);
  const origin = {
    x: authoring && Math.abs(authoredExtent.left) <= MAX_CANVAS_EXTENT ? 0 : authoredExtent.left,
    y: authoring && Math.abs(authoredExtent.top) <= MAX_CANVAS_EXTENT ? 0 : authoredExtent.top,
  };
  const { canvas, draft, start } = useFreeCanvas(editing?.setBounds, editing?.panBy, origin,
    (candidate) => canvasWithinLimits(app.design.widgets.map((widget) => ({ ...widget, bounds: candidate[widget.id] ?? widget.bounds }))));
  const revision = Math.max(0, ...Array.from(outputs.values()).flatMap((records) => records.map((record) => record.seq)));
  const free = Boolean(draft || app.design.widgets.some((widget) => widget.bounds));
  const customLayout = app.design.widgets.some((widget) => widget.placement);
  const positions = app.design.widgets.map((widget, index) => draft?.[widget.id] ?? authoredPositions[index]);
  const groups = new Map<string, MiniAppWidget[]>();
  if (!authoring) {
    for (const widget of app.design.widgets) {
      const label = widget.viewGroup?.trim();
      if (label) groups.set(label, [...(groups.get(label) ?? []), widget]);
    }
  }
  const isAnchor = (widget: MiniAppWidget) => {
    const group = groups.get(widget.viewGroup?.trim() ?? "");
    return !group || group[0] === widget;
  };
  const renderedPositions = positions.filter((_, index) => isAnchor(app.design.widgets[index]));
  const pixelPositions = renderedPositions.filter((position) => position.unit === "px");
  const renderedExtent = canvasExtent(renderedPositions);
  const originX = authoring ? origin.x : renderedExtent.left;
  const originY = authoring ? origin.y : renderedExtent.top;
  const fixedWidth = free && pixelPositions.length === renderedPositions.length;
  const canvasHeight = Math.max(originY, ...renderedPositions.map((position) => position.y + position.height)) - originY + 12;
  const canvasWidth = Math.max(fixedWidth ? originX : 0, ...pixelPositions.map((position) => position.x + position.width)) - originX + 12;

  const renderWidget = (widget: MiniAppWidget, grouped = false) => {
    const index = app.design.widgets.indexOf(widget);
    const pairSide = widgetPairSide(app.design.widgets, index);
    const classes = [
      "miniapp-widget",
      `miniapp-widget-kind-${widget.kind}`,
      widget.wide && "miniapp-widget-wide",
      pairSide && `miniapp-widget-${pairSide}`,
      editing?.selected === widget.id && "miniapp-widget-selected",
    ].filter(Boolean).join(" ");
    const sizing = widget.sizing ?? defaultWidgetSizing(widget.kind);
    const sizeStyle = free || grouped ? { width: "100%", height: "100%" } as CSSProperties : {
      justifySelf: sizing.width === "fill" ? "stretch" : sizing.horizontal,
      alignSelf: sizing.height === "fill" ? "stretch" : sizing.vertical,
      width: sizing.width === "fixed" ? (sizing.widthPx ?? 240) : sizing.width === "fill" ? "100%" : "fit-content",
      height: sizing.height === "fixed" ? (sizing.heightPx ?? 120) : sizing.height === "fill" ? "100%" : "auto",
      maxWidth: "100%",
    } as CSSProperties;
    return (
      <section className={classes} style={sizeStyle} onClick={editing && (() => editing.select(widget.id))}>
        {editing ? (
          <button type="button" className="miniapp-widget-handle" aria-label={widget.label} aria-pressed={editing.selected === widget.id}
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
      </section>
    );
  };

  if (!authoring && !canvasWithinLimits(app.design.widgets)) {
    return <p role="alert" className="interface-error">{L("The layout must fit within {limit} × {limit} px.", { limit: MAX_CANVAS_EXTENT })}</p>;
  }

  const cells = app.design.widgets.map((widget, index) => {
    if (!isAnchor(widget)) return null;
    const label = widget.viewGroup?.trim() ?? "";
    const group = groups.get(label);
    const placement = widget.placement;
    const style = placement ? {
      "--widget-column": placement.column,
      "--widget-row": placement.row,
      "--widget-width": placement.width,
      "--widget-height": placement.height,
    } as CSSProperties : undefined;
    const position = positions[index];
    const cellStyle = free ? { position: "absolute", left: position.unit === "px" ? position.x - originX : `${position.x}%`, top: position.y - originY,
      width: position.unit === "px" ? position.width : `${position.width}%`, height: position.height } as CSSProperties : style;
    const pairSide = widgetPairSide(app.design.widgets, index);
    return (
      <div key={widget.id} data-widget-id={widget.id} data-widget-label={widget.label}
        className={["miniapp-cell", widget.wide && "miniapp-cell-wide", pairSide && `miniapp-cell-${pairSide}`].filter(Boolean).join(" ")}
        style={cellStyle} data-positioned={placement ? "" : undefined}>
        {group && group.length > 1
          ? <MiniAppViewGroup label={label} entries={group.map((member) => ({ widget: member, cell: renderWidget(member, true) }))} />
          : renderWidget(widget)}
      </div>
    );
  });

  return <div ref={canvas} data-editing={editing ? "" : undefined} style={free ? {
    minHeight: canvasHeight,
    minWidth: canvasWidth,
    width: fixedWidth ? canvasWidth : undefined,
  } : undefined} className={free ? "miniapp-layout miniapp-layout-free" : customLayout ? "miniapp-layout miniapp-layout-custom" : "miniapp-layout"}>{cells}</div>;
}
