/** Conversation bubbles and the composer shared by the published chat and the designer preview. */

import { useEffect, useRef, useState, type FormEvent } from "react";
import { Bot, LoaderCircle, MessageCircle, Send } from "lucide-react";
import type { Translate } from "../../translations/translate";
import { valueText, type PublishedValue } from "./model";

export function MiniAppChat({ label, records, send, busy, sample, L }: {
  label: string;
  records: PublishedValue[];
  send?: (payload: string) => Promise<boolean>;
  busy: boolean;
  sample: boolean;
  L: Translate;
}) {
  const [message, setMessage] = useState("");
  const [submitted, setSubmitted] = useState<{ text: string; afterSeq: number }[]>([]);
  const log = useRef<HTMLDivElement>(null);
  const followLatest = useRef(true);
  useEffect(() => {
    if (log.current && followLatest.current) log.current.scrollTop = log.current.scrollHeight;
  }, [records, submitted]);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const text = message.trim();
    if (!text || busy || (!sample && !send)) return;
    if (sample || await send!(text)) {
      followLatest.current = true;
      setSubmitted((previous) => [...previous, { text, afterSeq: records[records.length - 1]?.seq ?? 0 }]);
      setMessage("");
    }
  };

  const sampleMessages = [
    { text: L("Can you give me an update?"), outgoing: true },
    { text: L("I’ve reviewed the results. Everything is ready for the next step."), outgoing: false },
  ];
  const messages = sample ? [
    ...sampleMessages,
    ...submitted.map((entry) => ({ text: entry.text, outgoing: true })),
  ] : [
    ...records.map((record) => ({ order: record.seq, text: valueText(record.value), outgoing: false })),
    ...submitted.map((entry) => ({ order: entry.afterSeq + 0.5, text: entry.text, outgoing: true })),
  ].sort((a, b) => a.order - b.order);

  return (
    <div className="miniapp-chat">
      <div className="miniapp-chat-header">
        <span className="miniapp-chat-avatar"><MessageCircle size={17} aria-hidden="true" /></span>
        <h3>{label}</h3>
      </div>
      <div className="miniapp-chat-messages" role="log" aria-label={L("Messages")} ref={log}
        onScroll={({ currentTarget }) => {
          followLatest.current = currentTarget.scrollHeight - currentTarget.scrollTop - currentTarget.clientHeight < 24;
        }}>
        {messages.length ? messages.map((entry, index) => (
          <div key={index} className={`miniapp-chat-turn${entry.outgoing ? " is-outgoing" : ""}`}>
            {!entry.outgoing && <span className="miniapp-chat-turn-icon"><Bot size={15} aria-hidden="true" /></span>}
            <p className="miniapp-chat-bubble">
              <span className="sr-only">{entry.outgoing ? L("You") : label}: </span><span>{entry.text}</span>
            </p>
          </div>
        )) : !busy && <div className="miniapp-chat-empty">
          <span className="miniapp-chat-empty-icon"><MessageCircle size={25} aria-hidden="true" /></span>
          <span>{L(send ? "Write a message to start." : "No messages yet.")}</span>
        </div>}
        {busy && <div className="miniapp-chat-progress"><LoaderCircle size={15} aria-hidden="true" />{L("Running")}</div>}
      </div>
      {(send || sample) && <form className="miniapp-chat-composer" onSubmit={(event) => void submit(event)}>
        <input value={message} onChange={(event) => setMessage(event.target.value)}
          aria-label={L("Message")} placeholder={L("Write a message")} maxLength={16000} disabled={busy && !sample} />
        <button type="submit" className="btn-primary" aria-label={L("Send message")} disabled={!sample && (busy || !message.trim())}>
          <Send size={16} />
        </button>
      </form>}
    </div>
  );
}
