/** The search box of the model list, with the switch for hidden models. */

import { Eye, EyeOff, Search, X } from "lucide-react";
import { useRef } from "react";
import { tr, type Locale } from "../translations/translate.ts";

export function AgentModelSearch({ query, onQuery, hiddenCount, showHidden, onToggleHidden, onClose, label, locale }: {
  query: string;
  onQuery: (query: string) => void;
  hiddenCount: number;
  showHidden: boolean;
  onToggleHidden: () => void;
  onClose: () => void;
  label: string;
  locale: Locale;
}) {
  const input = useRef<HTMLInputElement>(null);
  const clear = tr(locale, "Clear search");
  const toggle = showHidden ? (tr(locale, "Hide hidden models")) : (tr(locale, "Show {hiddenCount} hidden", { hiddenCount }));
  return <div className="model-pop-search">
    <Search size={14} aria-hidden="true" />
    <input ref={input} type="text" autoFocus aria-label={label} placeholder={label} value={query} onChange={e => onQuery(e.target.value)} onKeyDown={e => {
      if (e.key === "Escape" && !e.nativeEvent.isComposing) {
        e.stopPropagation();
        onClose();
      }
    }} />
    {query && <button type="button" className="icon-btn" title={clear} aria-label={clear} onClick={() => { onQuery(""); input.current?.focus(); }}><X size={12} /></button>}
    {hiddenCount > 0 && <button type="button" className={`model-pop-hidden-toggle ${showHidden ? "active" : ""}`} title={toggle} aria-label={toggle} aria-pressed={showHidden} onClick={onToggleHidden}>
      {showHidden ? <Eye size={12} /> : <EyeOff size={12} />}
      <span>{hiddenCount}</span>
    </button>}
  </div>;
}
