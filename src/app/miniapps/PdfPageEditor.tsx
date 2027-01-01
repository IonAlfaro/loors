/** PDF page editing controls for mini apps. */
import { useEffect, useRef, useState } from "react";
import type { PDFDocumentProxy } from "pdfjs-dist";
import type { Translate } from "../../translations/translate";
import type { PdfEdit } from "./pdfEdits";

type Area = Pick<PdfEdit, "x" | "y" | "width" | "height">;

export function PdfPageEditor({ document, pageNumber, edits, onArea, selected, onSelect, L }: {
  document: PDFDocumentProxy;
  pageNumber: number;
  edits: PdfEdit[];
  onArea: (area: Area) => void;
  selected: number | null;
  onSelect: (id: number) => void;
  L: Translate;
}) {
  const host = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const start = useRef<{ x: number; y: number } | null>(null);
  const [area, setArea] = useState<Area | null>(null);
  const [size, setSize] = useState({ width: 1, height: 1, scale: 1 });
  const [width, setWidth] = useState(400);
  const [error, setError] = useState("");
  useEffect(() => {
    const element = host.current;
    if (!element) return;
    const observer = new ResizeObserver(() => setWidth(Math.max(100, element.clientWidth - 24)));
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  useEffect(() => {
    let cancelled = false;
    let render: ReturnType<Awaited<ReturnType<PDFDocumentProxy["getPage"]>>["render"]> | undefined;
    const draw = async () => {
      try {
        const page = await document.getPage(pageNumber);
        if (cancelled || !canvas.current) return;
        const base = page.getViewport({ scale: 1 });
        const scale = width / base.width;
        const viewport = page.getViewport({ scale });
        const ratio = window.devicePixelRatio || 1;
        const element = canvas.current;
        element.width = Math.ceil(viewport.width * ratio);
        element.height = Math.ceil(viewport.height * ratio);
        setSize({ width: viewport.width, height: viewport.height, scale });
        render = page.render({ canvas: element, viewport, transform: ratio === 1 ? undefined : [ratio, 0, 0, ratio, 0, 0] });
        await render.promise;
        if (!cancelled) setError("");
      } catch (problem) {
        if (!cancelled) setError(String(problem));
      }
    };
    void draw();
    return () => { cancelled = true; render?.cancel(); };
  }, [document, pageNumber, width]);
  const point = (event: React.PointerEvent<HTMLDivElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    return { x: Math.max(0, Math.min(size.width, event.clientX - rect.left)) / size.scale,
      y: Math.max(0, Math.min(size.height, event.clientY - rect.top)) / size.scale };
  };
  const rectangle = (a: { x: number; y: number }, b: { x: number; y: number }): Area => ({
    x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), width: Math.abs(a.x - b.x), height: Math.abs(a.y - b.y),
  });
  const styleFor = (box: Area) => ({ left: box.x * size.scale, top: box.y * size.scale,
    width: box.width * size.scale, height: box.height * size.scale });
  return <div className="miniapp-pdf-pages" ref={host}>
    {error && <p role="alert">{error}</p>}
    <div className="miniapp-pdf-page" style={{ width: size.width, height: size.height }}
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        start.current = point(event);
        event.currentTarget.setPointerCapture(event.pointerId);
      }}
      onPointerMove={(event) => { if (start.current) setArea(rectangle(start.current, point(event))); }}
      onPointerUp={(event) => {
        if (!start.current) return;
        const box = rectangle(start.current, point(event));
        start.current = null; setArea(null);
        if (box.width >= 8 && box.height >= 8) onArea(box);
      }}
      onPointerCancel={() => { start.current = null; setArea(null); }}>
      <canvas ref={canvas} style={{ width: size.width, height: size.height }} aria-label={L("PDF")} />
      {edits.filter((edit) => edit.page === pageNumber).map((edit) =>
        <button type="button" key={edit.id} className={`miniapp-pdf-edit${selected === edit.id ? " selected" : ""}`}
          style={{ ...styleFor(edit), background: edit.cover ? "white" : "transparent", fontSize: edit.fontSize * size.scale }}
          onPointerDown={(event) => { event.stopPropagation(); onSelect(edit.id); }} aria-label={edit.text || L("Cover area")}>
          {edit.text}
        </button>)}
      {area && <div className="miniapp-pdf-area" style={styleFor(area)} />}
    </div>
  </div>;
}
