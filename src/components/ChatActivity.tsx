import { lazy, memo, Suspense, useEffect, useRef, useState } from "react";
import { useI18n } from "../i18n";
import { Clock, CornerDownRight, Paperclip, RefreshCw, X } from "lucide-react";
import { QueuedMessageItem } from "./chatActivity/toolPresentation";

export function MessageQueueTray({
  items,
  onRemove,
  onRunNext,
  isBusy,
}: {
  items: QueuedMessageItem[];
  onRemove: (id: string) => void;
  onRunNext?: () => void;
  isBusy: boolean;
}) {
  const { locale } = useI18n();
  if (items.length === 0) return null;
  const allSteering = items.every((item) => item.steering);
  return (
    <div className="composer-queue-tray">
      <div className="composer-queue-head">
        <span className="composer-queue-title">
          {allSteering ? <CornerDownRight size={12} /> : <Clock size={12} />}
          <span>
            {allSteering
              ? (locale === "es" ? "El agente lo leerá en su siguiente paso" : "The agent reads it at its next step")
              : locale === "es"
                ? `En cola (${items.length})`
                : `Queued (${items.length})`}
          </span>
        </span>
        {!isBusy && onRunNext && (
          <button
            type="button"
            className="composer-queue-resume"
            onClick={onRunNext}
          >
            <span>{locale === "es" ? "Enviar ahora" : "Send now"}</span>
          </button>
        )}
      </div>
      <div className="composer-queue-list">
        {items.map((item, idx) => (
          <div key={item.id} className={`composer-queue-item${idx === 0 ? ' is-first' : ''}${item.steering ? ' is-steering' : ''}`}
            title={item.steering ? (locale === "es" ? "Para el agente, en su siguiente paso" : "For the agent, at its next step") : undefined}>
            <span className="composer-queue-idx">{item.steering ? <CornerDownRight size={11} /> : idx + 1}</span>
            {item.attachments && item.attachments.length > 0 && (
              <span className="composer-queue-clip" title={locale === "es" ? `${item.attachments.length} archivo(s) adjunto(s)` : `${item.attachments.length} attached file(s)}`}>
                <Paperclip size={12} />
              </span>
            )}
            <span className="composer-queue-text truncate-text" title={item.text}>
              {item.text ||
                (locale === "es"
                  ? `${item.attachments?.length ?? 0} archivo(s) adjunto(s)`
                  : `${item.attachments?.length ?? 0} attached file(s)`)}
            </span>
            <button
              type="button"
              className="composer-queue-del"
              title={locale === "es" ? "Quitar de la cola" : "Remove from queue"}
              onClick={() => onRemove(item.id)}
            >
              <X size={12} />
            </button>
          </div>
        ))}
      </div>
    </div>
  );
}


const ParsedMarkdown = lazy(() => import("./ChatMarkdown"));

export const MarkdownContent = memo(function MarkdownContent({ text, streaming = false }: { text: string; streaming?: boolean }) {
  const [snapshot, setSnapshot] = useState(text);
  const latest = useRef(text);
  latest.current = text;
  useEffect(() => {
    if (!streaming) return;
    const timer = setInterval(() => setSnapshot(latest.current), 120);
    return () => clearInterval(timer);
  }, [streaming]);
  useEffect(() => {
    if (!streaming) setSnapshot(text);
  }, [streaming, text]);
  return (
    <div className="md-root">
      <Suspense fallback={<pre className="md-code-pre">{streaming ? snapshot : text}</pre>}>
        <ParsedMarkdown text={streaming ? snapshot : text} />
      </Suspense>
    </div>
  );
});

export function ModelLoadInlineBar({
  progress,
}: {
  progress: {
    stage: string;
    model_name: string;
    percent: number | null;
    message: string;
  };
}) {
  const pct = Math.max(0, Math.min(100, progress.percent ?? 12));
  const isUnloading = progress.stage === "unloading";
  return (
    <div className={`model-load-inline ${isUnloading ? "is-unloading" : ""}`}>
      <div className="model-load-inline-head">
        <RefreshCw size={12} className="spin" />
        <span className="model-load-inline-msg truncate-text">
          {progress.message}
        </span>
        {progress.percent != null && (
          <span className="model-load-inline-pct tabular-nums">{pct}%</span>
        )}
      </div>
      <div className="model-load-bar-track">
        <div
          className="model-load-bar-fill"
          style={{ width: `${pct}%` }}
        />
      </div>
    </div>
  );
}

export { summarizeToolArgs, type ActivityToolItem, type QueuedMessageItem } from "./chatActivity/toolPresentation";
export { ToolCallGroup, ThinkingDisclosure, ToolActivityRow } from "./chatActivity/ToolActivity";
export { ReasoningEffortSelect } from "./chatActivity/ReasoningEffortSelect";
export { WorkspaceFileTree } from "./chatActivity/WorkspaceFileTree";
