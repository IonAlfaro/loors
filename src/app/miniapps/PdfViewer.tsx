/** Visual PDF editor. Changes are exported as a separate copy of the source. */
import { useEffect, useRef, useState } from "react";
import type { PDFDocumentProxy } from "pdfjs-dist";
import workerUrl from "pdfjs-dist/build/pdf.worker.min.mjs?url";
import { ChevronLeft, ChevronRight, Download, FileText, Save, Undo2 } from "lucide-react";
import { invoke } from "../../lib/bridge";
import type { Translate } from "../../translations/translate";
import { PdfPageEditor } from "./PdfPageEditor";
import { downloadPdf, exportPdf, type PdfEdit } from "./pdfEdits";

const decode = (encoded: string) => Uint8Array.from(atob(encoded), (character) => character.charCodeAt(0));
function encode(bytes: Uint8Array) {
  let binary = "";
  for (let index = 0; index < bytes.length; index += 8192) binary += String.fromCharCode(...bytes.subarray(index, index + 8192));
  return btoa(binary);
}

export function PdfViewer({ source, workspace, L }: { source: string; workspace?: string; L: Translate }) {
  const [local, setLocal] = useState<File | null>(null);
  const [document, setDocument] = useState<PDFDocumentProxy | null>(null);
  const [bytes, setBytes] = useState<Uint8Array | null>(null);
  const [page, setPage] = useState(1);
  const [edits, setEdits] = useState<PdfEdit[]>([]);
  const [selected, setSelected] = useState<number | null>(null);
  const [text, setText] = useState("");
  const [fontSize, setFontSize] = useState(12);
  const [cover, setCover] = useState(true);
  const [error, setError] = useState("");
  const [status, setStatus] = useState("");
  const [saving, setSaving] = useState(false);
  const nextId = useRef(0);

  useEffect(() => {
    let cancelled = false;
    let destroy: (() => void) | undefined;
    setDocument(null); setBytes(null); setPage(1); setEdits([]); setSelected(null); setError(""); setStatus("");
    const load = async () => {
      try {
        let data: Uint8Array;
        if (local) data = new Uint8Array(await local.arrayBuffer());
        else if (source.startsWith("data:application/pdf;base64,")) data = decode(source.split(",")[1]);
        else if (source && workspace) data = decode(await invoke<string>("read_workspace_pdf", { workspace, path: source.trim() }));
        else return;
        const pdfjs = await import("pdfjs-dist");
        if (cancelled) return;
        pdfjs.GlobalWorkerOptions.workerSrc = workerUrl;
        const task = pdfjs.getDocument({ data: data.slice() });
        destroy = () => { void task.destroy(); };
        const loaded = await task.promise;
        if (cancelled) return;
        setBytes(data); setDocument(loaded);
      } catch (problem) { if (!cancelled) setError(String(problem)); }
    };
    void load();
    return () => { cancelled = true; destroy?.(); };
  }, [source, workspace, local]);

  const choose = (file?: File) => { if (file) setLocal(file); };
  const select = (id: number) => {
    const edit = edits.find((item) => item.id === id);
    if (edit) { setSelected(id); setText(edit.text); setFontSize(edit.fontSize); setCover(edit.cover); }
  };
  const update = (patch: Partial<PdfEdit>) => {
    if (selected !== null) setEdits((previous) => previous.map((edit) => edit.id === selected ? { ...edit, ...patch } : edit));
    setStatus("");
  };
  const save = async (toWorkspace: boolean) => {
    if (!bytes || !document) return;
    setSaving(true); setError(""); setStatus("");
    try {
      const result = await exportPdf(bytes, document, edits);
      if (toWorkspace && workspace) {
        const path = await invoke<string>("save_edited_pdf", { workspace, base64Data: encode(result), name: local?.name ?? source.split("/").pop() ?? "document.pdf" });
        setStatus(path);
      } else downloadPdf(result, (local?.name ?? source.split("/").pop() ?? "document.pdf").replace(/\.pdf$/i, "") + ".edited.pdf");
    } catch (problem) { setError(String(problem)); }
    finally { setSaving(false); }
  };
  return <div className="miniapp-pdf">
    <div className="miniapp-pdf-toolbar">
      <label className="btn-secondary miniapp-pdf-upload">{L("Open PDF")}
        <input type="file" accept="application/pdf,.pdf" onChange={(event) => { choose(event.target.files?.[0]); event.target.value = ""; }} />
      </label>
      {local && source && <button type="button" className="btn-secondary" onClick={() => setLocal(null)}>{L("Workflow PDF")}</button>}
      {document && <>
        <button type="button" className="btn-secondary" aria-label={L("Previous page")} disabled={page <= 1} onClick={() => { setPage(page - 1); setSelected(null); }}><ChevronLeft size={15} /></button>
        <span className="miniapp-pdf-count">{page} / {document.numPages}</span>
        <button type="button" className="btn-secondary" aria-label={L("Next page")} disabled={page >= document.numPages} onClick={() => { setPage(page + 1); setSelected(null); }}><ChevronRight size={15} /></button>
        <button type="button" className="btn-secondary" aria-label={L("Undo")} disabled={!edits.length} onClick={() => { setEdits(edits.slice(0, -1)); setSelected(null); }}><Undo2 size={15} /></button>
        <button type="button" className="btn-secondary" disabled={saving} onClick={() => void save(false)}><Download size={15} />{L("Download")}</button>
        {workspace && <button type="button" className="btn-primary" disabled={saving} onClick={() => void save(true)}><Save size={15} />{L("Save a copy")}</button>}
      </>}
    </div>
    {document && <>
      <p className="miniapp-pdf-help">{L("Drag a rectangle on the page to add or replace text. Select an edit to change it.")}</p>
      <div className="miniapp-pdf-tools">
        <label className="miniapp-pdf-text-field">
          <span>{L("Text to add")}</span>
          <textarea rows={2} value={text} placeholder={L("Type the text to place on the page")}
            onChange={(event) => {
              setText(event.target.value);
              update({ text: event.target.value });
            }} />
        </label>
        <div className="miniapp-pdf-format">
          <label className="miniapp-pdf-size-field">
            <span>{L("Font size")}</span>
            <span className="miniapp-pdf-size-control">
              <input type="number" min={6} max={72} value={fontSize} onChange={(event) => {
                const size = Math.max(6, Math.min(72, Number(event.target.value) || 12));
                setFontSize(size);
                update({ fontSize: size });
              }} />
              <span aria-hidden="true">pt</span>
            </span>
          </label>
          <label className="miniapp-pdf-check">
            <input type="checkbox" checked={cover} onChange={(event) => {
              setCover(event.target.checked);
              update({ cover: event.target.checked });
            }} />
            {L("Cover area")}
          </label>
        </div>
        {cover && <p className="miniapp-pdf-help miniapp-pdf-cover-note">{L("Covered text can remain in the PDF.")}</p>}
        {selected !== null && <div className="miniapp-pdf-edit-actions">
          <button type="button" className="btn-secondary" onClick={() => {
            setEdits(edits.filter((edit) => edit.id !== selected));
            setSelected(null);
          }}>{L("Remove edit")}</button>
          <button type="button" className="btn-secondary" onClick={() => setSelected(null)}>{L("Add another edit")}</button>
        </div>}
      </div>
      <PdfPageEditor document={document} pageNumber={page} edits={edits} selected={selected} onSelect={select} L={L}
        onArea={(area) => {
          const id = ++nextId.current;
          setEdits((previous) => [...previous, { ...area, id, page, text, fontSize, cover }]);
          setSelected(id); setStatus("");
        }} />
    </>}
    {!document && !error && <p className="miniapp-empty miniapp-output-empty"><FileText size={24} aria-hidden="true" />{L("Open a PDF to start editing.")}</p>}
    {error && <p role="alert">{error}</p>}
    {status && <p role="status">{status}</p>}
  </div>;
}
