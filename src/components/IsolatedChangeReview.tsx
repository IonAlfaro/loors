/** Windows: reviewing the file changes an isolated command proposes. */

import { useEffect, useRef, useState } from "react";
import { invoke, isTauriDesktop } from "../lib/bridge";
import { tr, type Locale } from "../translations/translate.ts";

type Item = { id: string; relative: string };
type Review = {
  relative: string;
  before: string | null;
  after: string | null;
  before_bytes: number;
  after_bytes: number;
  before_sha256: string;
  after_sha256: string;
  operation: "create" | "replace" | "delete";
  before_absent: boolean;
  after_absent: boolean;
  reviewable: boolean;
};

const ticket = /^[0-9a-f]{32}$/;
const hash = /^[0-9a-f]{64}$/;
function parseList(raw: unknown): Item[] {
  if (!Array.isArray(raw) || raw.length > 512) throw Error("Invalid review list");
  const ids = new Set<string>();
  return raw.map((entry: unknown) => {
    if (!entry || typeof entry !== "object") throw Error("Invalid review item");
    const { id, relative } = entry as Record<string, unknown>;
    if (typeof id !== "string" || !ticket.test(id) || ids.has(id) ||
        typeof relative !== "string" || !relative || relative.length > 240) throw Error("Invalid review item");
    ids.add(id);
    return { id, relative };
  });
}
function parseReview(raw: unknown, item: Item): Review {
  if (!raw || typeof raw !== "object") throw Error("Invalid review");
  const v = raw as Record<string, unknown>;
  if (v.relative !== item.relative || typeof v.reviewable !== "boolean" ||
      typeof v.before_absent !== "boolean" || typeof v.after_absent !== "boolean") throw Error("Invalid review");
  if (!((v.operation === "create" && v.before_absent && !v.after_absent) ||
        (v.operation === "delete" && !v.before_absent && v.after_absent) ||
        (v.operation === "replace" && !v.before_absent && !v.after_absent))) throw Error("Invalid operation");
  for (const [absent, content, size, digest] of [
    [v.before_absent, v.before, v.before_bytes, v.before_sha256],
    [v.after_absent, v.after, v.after_bytes, v.after_sha256],
  ]) {
    if (absent ? (content !== null || size !== 0 || digest !== "") :
        (typeof digest !== "string" || !hash.test(digest))) throw Error("Invalid file state");
  }
  for (const n of [v.before_bytes, v.after_bytes]) {
    if (typeof n !== "number" || !Number.isSafeInteger(n) || n < 0 || n > 8 * 1024 * 1024) throw Error("Invalid size");
  }
  for (const t of [v.before, v.after]) {
    if (t !== null && (typeof t !== "string" || t.length > 65536)) throw Error("Invalid review text");
  }
  if (v.reviewable !== ((v.before_absent || typeof v.before === "string") &&
      (v.after_absent || typeof v.after === "string"))) throw Error("Invalid review state");
  const encoder = new TextEncoder();
  if ((typeof v.before === "string" && encoder.encode(v.before).length !== v.before_bytes) ||
      (typeof v.after === "string" && encoder.encode(v.after).length !== v.after_bytes)) throw Error("Invalid text size");
  return v as Review;
}

function FileTextView({ value, label }: { value: string; label: string }) {
  // Display CR and TAB explicitly. React renders the original content as
  // text, never as HTML or Markdown. Include line numbers and EOF marker.
  const lines = value.split("\n");
  return <section className="isolated-review-text">
    <strong>{label}</strong>
    <pre tabIndex={0} dir="ltr">{lines.map((line, i) =>
      (i + 1).toString().padStart(6) + " | " + line.replace(/\\/g, "\\\\").replace(/\r/g, "\\r").replace(/\t/g, "\\t") +
      (i < lines.length - 1 ? "\\n" : " [EOF]")
    ).join("\n")}</pre>
  </section>;
}

function AbsentFileView({ label, locale }: { label: string; locale: Locale }) {
  return <section className="isolated-review-text">
    <strong>{label}</strong>
    <p>{tr(locale, "File does not exist.")}</p>
  </section>;
}

// Mount with a session-specific key. Results from a prior conversation
// must never populate the current conversation's review card.
export function IsolatedChangeReview({ sessionId, running, awaitingReview, locale, onApplied, onContinue }: {
  sessionId: string; running: boolean; awaitingReview: boolean; locale: Locale;
  onApplied: () => void; onContinue: () => void;
}) {
  const [items, setItems] = useState<Item[]>([]);
  const [selected, setSelected] = useState<Item | null>(null);
  const [review, setReview] = useState<Review | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [refresh, setRefresh] = useState(0);
  const [verifiedList, setVerifiedList] = useState(false);
  const mounted = useRef(false);
  const inFlight = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  useEffect(() => {
    if (!isTauriDesktop() || running) {
      setItems([]); setSelected(null); setReview(null); setVerifiedList(false);
      return;
    }
    let live = true;
    const load = async () => {
      if (inFlight.current) return;
      try {
        const next = parseList(await invoke<unknown>("list_isolated_change_reviews", { sessionId }));
        if (live && !inFlight.current) {
          setItems(next);
          setVerifiedList(true);
          if (selected && !next.some(item => item.id === selected.id)) {
            setSelected(null); setReview(null);
          }
        }
      } catch {
        if (live) { setVerifiedList(false); setSelected(null); setReview(null); }
      }
    };
    void load();
    const timer = setInterval(() => void load(), 5000);
    return () => { live = false; clearInterval(timer); };
  }, [sessionId, running, refresh, selected]);

  async function inspect(item: Item) {
    if (running || inFlight.current) return;
    inFlight.current = true; setBusy(true); setError(""); setSelected(item); setReview(null);
    try {
      const data = parseReview(await invoke<unknown>("read_isolated_change_review", { sessionId, id: item.id }), item);
      if (mounted.current) setReview(data);
    } catch {
      if (mounted.current) setError(tr(locale, "Unable to load proposal."));
    } finally { inFlight.current = false; if (mounted.current) setBusy(false); }
  }
  async function decide(apply: boolean) {
    if (running || inFlight.current || !selected || (apply && !review?.reviewable)) return;
    inFlight.current = true; setBusy(true); setError(""); setVerifiedList(false);
    try {
      await invoke(apply ? "apply_isolated_change_review" : "reject_isolated_change_review", { sessionId, id: selected.id });
      if (mounted.current && apply) onApplied();
    } catch {
      if (mounted.current) setError(tr(locale, "Operation not completed. Check the file and recovery backups before retrying."));
    } finally {
      inFlight.current = false;
      if (mounted.current) {
        setBusy(false); setSelected(null); setReview(null); setRefresh(n => n + 1);
      }
    }
  }

  if (!isTauriDesktop() || running || (!items.length && !error && !awaitingReview)) return null;
  return <div className="permission-card isolated-change-review">
    <div className="permission-head"><strong>{tr(locale, "Pending isolated changes")}</strong></div>
    <p>{tr(locale, "Review each file. Proposals expire and are never applied automatically.")}</p>
    <div className="isolated-review-list">
      {items.map(item => <button key={item.id} type="button" className="btn-secondary"
        disabled={busy} aria-pressed={selected?.id === item.id} onClick={() => void inspect(item)}>{item.relative}</button>)}
    </div>
    {error && <p role="alert">{error}</p>}
    {awaitingReview && !items.length && verifiedList && !busy && <>
      <p>{tr(locale, "No pending proposals remain. Some may have expired or failed to apply. The agent must verify the files before continuing.")}</p>
      <button type="button" className="btn-primary" onClick={onContinue}>{tr(locale, "Continue with agent")}</button>
    </>}
    {awaitingReview && !verifiedList && !busy && <p role="status">{tr(locale, "Checking pending proposals…")}</p>}
    {selected && <div>
      <strong>{selected.relative}</strong>
      {review && <>
        <p><strong>{review.operation === "create" ? (tr(locale, "Create file"))
          : review.operation === "delete" ? (tr(locale, "Delete file"))
          : (tr(locale, "Modify file"))}</strong></p>
        <div className="isolated-review-hashes">
          <div>Original: {review.before_absent ? (tr(locale, "Absent")) :
            <>{review.before_bytes} B <code>{review.before_sha256}</code></>}</div>
          <div>{tr(locale, "Result")}: {review.after_absent ? (tr(locale, "Absent")) :
            <>{review.after_bytes} B <code>{review.after_sha256}</code></>}</div>
        </div>
        {review.reviewable
          ? <div className="isolated-review-columns">
              {review.before_absent ? <AbsentFileView label={tr(locale, "Before")} locale={locale} /> :
                <FileTextView value={review.before ?? ""} label={tr(locale, "Before")} />}
              {review.after_absent ? <AbsentFileView label={tr(locale, "After")} locale={locale} /> :
                <FileTextView value={review.after ?? ""} label={tr(locale, "After")} />}
            </div>
          : <p>{tr(locale, "Full safe text review is unavailable. Only rejection is allowed.")}</p>}
      </>}
      <div className="permission-actions">
        <button type="button" className="btn-primary" disabled={busy || !review?.reviewable}
          onClick={() => void decide(true)}>{review?.operation === "delete"
            ? (tr(locale, "Delete with confirmation"))
            : review?.operation === "create" ? (tr(locale, "Create with confirmation"))
            : (tr(locale, "Apply with confirmation"))}</button>
        <button type="button" className="btn-secondary" disabled={busy} onClick={() => void decide(false)}>
          {tr(locale, "Reject")}</button>
      </div>
    </div>}
  </div>;
}
