/** Edits the document section of a workflow response and submits it for saving. */
import { useEffect, useRef, useState } from "react";
import type { Translate } from "../../translations/translate";

function documentText(value: string, tag?: string) {
  if (!tag) return value;
  const opening = `<${tag}>`;
  const start = value.indexOf(opening);
  if (start < 0) return value;
  const end = value.indexOf(`</${tag}>`, start + opening.length);
  return end < 0 ? value : value.slice(start + opening.length, end).trim();
}

export function EditableDocument({ value, contentTag, busy, save, L }: {
  contentTag?: string;
  value: string;
  busy: boolean;
  save: (value: string) => Promise<boolean>;
  L: Translate;
}) {
  const [draft, setDraft] = useState(() => documentText(value, contentTag));
  const [baseline, setBaseline] = useState(draft);
  const [editing, setEditing] = useState(false);
  const editingRef = useRef(false);
  useEffect(() => {
    const next = documentText(value, contentTag);
    setBaseline(next);
    if (!editingRef.current) setDraft(next);
  }, [value, contentTag]);
  return <div className="miniapp-document">
    <p className="miniapp-document-help">{L("Saving sends this text back to the workflow.")}</p>
    <textarea aria-label={L("Text")} value={draft} disabled={busy}
      placeholder={L("Waiting for workflow output.")}
      onChange={(event) => { editingRef.current = true; setEditing(true); setDraft(event.target.value); }} />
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
