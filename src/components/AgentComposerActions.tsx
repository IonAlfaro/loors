/** The send and stop buttons of the message box. */

import { ArrowUp, Square } from "lucide-react";
import { tr, type Locale } from "../translations/translate.ts";

export function AgentComposerActions({ running, hasContent, hasModel, locale, onStop, onSend }: {
  running: boolean;
  hasContent: boolean;
  hasModel: boolean;
  locale: Locale;
  onStop: () => void;
  onSend: () => void;
}) {
  const stop = tr(locale, "Stop response");
  const send = running ? (tr(locale, "Queue message")) : (tr(locale, "Send"));
  return <div className="composer-action-group">
    {running && <button type="button" className="composer-send-btn is-stop" title={stop} aria-label={stop} onClick={onStop}>
      <Square size={12} fill="currentColor" />
    </button>}
    {(!running || hasContent) && <button type="button" className="composer-send-btn" title={send} aria-label={send} disabled={!hasContent || !hasModel} onClick={onSend}>
      <ArrowUp size={16} strokeWidth={2.3} />
    </button>}
  </div>;
}
