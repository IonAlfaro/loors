import { useEffect, useRef, useState } from "react";
import { FolderOpen, Plus, FilePlus2 } from "lucide-react";
import { tr, type Locale } from "../translations/translate.ts";

/** The "+" at the end of the workflow tabs: a new workflow, or open one from the library. */
export function TabAddMenu({ locale, onNew, onOpenLibrary }: { locale: Locale; onNew: () => void; onOpenLibrary: () => void }) {
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState<{ top: number; left: number }>({ top: 0, left: 0 });
  const rootRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);
  const label = tr(locale, "New or open");
  return (
    <div className="tab-add-menu" ref={rootRef}>
      <button
        type="button"
        className="harness-tab-add"
        aria-label={label}
        aria-haspopup="menu"
        aria-expanded={open}
        title={label}
        onClick={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          setPos({ top: r.bottom + 6, left: r.left });
          setOpen((v) => !v);
        }}
      >
        <Plus size={14} />
      </button>
      {open && (
        <div className="effort-popover tab-add-pop" role="menu" style={{ top: pos.top, left: pos.left }}>
          <button type="button" role="menuitem" className="effort-pop-item" onClick={() => { setOpen(false); onNew(); }}>
            <FilePlus2 size={14} />
            <span className="effort-pop-item-label">{tr(locale, "New workflow…")}</span>
          </button>
          <button type="button" role="menuitem" className="effort-pop-item" onClick={() => { setOpen(false); onOpenLibrary(); }}>
            <FolderOpen size={14} />
            <span className="effort-pop-item-label">{tr(locale, "Open from library…")}</span>
          </button>
        </div>
      )}
    </div>
  );
}
