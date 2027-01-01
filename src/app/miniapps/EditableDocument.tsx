/** Edits the document section of a workflow response and submits it for saving. */
import { useEffect, useRef, useState } from "react";
import type { Translate } from "../../translations/translate";

function documentText(value: string) {
  return value.match(/<cv>\s*([\s\S]*?)\s*<\/cv>/)?.[1] ?? value;
}

export function EditableDocument({ value, busy, save, L }: {
  value: string;
  busy: boolean;
  save: (value: string) => Promise<boolean>;
  L: Translate;
}) {
  const [draft, setDraft] = useState(() => documentText(value));
  const [baseline, setBaseline] = useState(draft);
  const [editing, setEditing] = useState(false);
  const [pdfUrl, setPdfUrl] = useState("");
  const [showPdf, setShowPdf] = useState(false);
  useEffect(() => () => { if (pdfUrl) URL.revokeObjectURL(pdfUrl); }, [pdfUrl]);
  const editingRef = useRef(false);
  useEffect(() => {
    const next = documentText(value);
    setBaseline(next);
    if (!editingRef.current) setDraft(next);
  }, [value]);
  return <div className="miniapp-document">
    <div className="miniapp-document-actions">
      <label className="btn-secondary miniapp-pdf-upload">{L("Open PDF")}
        <input type="file" accept="application/pdf,.pdf" onChange={(event) => {
          const file = event.target.files?.[0];
          if (file) { setPdfUrl(URL.createObjectURL(file)); setShowPdf(true); }
          event.target.value = "";
        }} />
      </label>
      {pdfUrl && <button type="button" className="btn-secondary" onClick={() => setShowPdf(!showPdf)}>
        {showPdf ? L("Text") : L("PDF")}
      </button>}
    </div>
    {showPdf && pdfUrl ? <iframe className="miniapp-pdf-viewer" title={L("PDF")} src={pdfUrl} /> :
    <textarea aria-label={L("Text")} value={draft} disabled={busy}
      placeholder={L("Waiting for workflow output.")}
      onChange={(event) => { editingRef.current = true; setEditing(true); setDraft(event.target.value); }} />}
    <div className="miniapp-document-actions">
      <button type="button" className="btn-secondary" disabled={!editing || busy}
        onClick={() => { editingRef.current = false; setDraft(baseline); setEditing(false); }}>{L("Cancel")}</button>
      <button type="button" className="btn-primary" disabled={!editing || busy}
        onClick={async () => {
          if (await save(draft)) { editingRef.current = false; setBaseline(draft); setEditing(false); }
        }}>{L("Save")}</button>
    </div>
  </div>;
}
