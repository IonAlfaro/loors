import { useEffect, useMemo, useRef } from "react";
import { Shield } from "lucide-react";
import hljs from "highlight.js/lib/common";
import { canAlwaysAllow } from "./agentHelpers";
import type { PermissionRequest } from "./useAgentEventStream";

/** What is about to happen, said plainly. The tool's own name stays beside it. */
function title(tool: string, args: Record<string, unknown>, es: boolean): string {
  switch (tool) {
    case "run_cmd":
    case "run_bg_cmd":
    case "docker_exec":
    case "run_isolated_cmd":
      return es ? "El agente quiere ejecutar un comando" : "The agent wants to run a command";
    case "write_file":
      return es ? "El agente quiere escribir un archivo" : "The agent wants to write a file";
    case "edit_file":
      return es ? "El agente quiere editar un archivo" : "The agent wants to edit a file";
    case "delete_file":
      return es ? "El agente quiere eliminar un archivo" : "The agent wants to delete a file";
    case "fetch_url": {
      let host = "";
      try { host = new URL(String(args.url)).host; } catch { /* shown below as it came */ }
      return es ? `El agente quiere abrir ${host || "una página"}` : `The agent wants to open ${host || "a page"}`;
    }
    case "browser_action":
      return es ? "El agente quiere usar el navegador" : "The agent wants to use the browser";
    default:
      return es ? `El agente quiere usar ${tool}` : `The agent wants to use ${tool}`;
  }
}

function Code({ text, language }: { text: string; language?: string }) {
  const html = useMemo(() => {
    if (!language || text.length > 20_000) return null;
    try { return hljs.highlight(text, { language, ignoreIllegals: true }).value; } catch { return null; }
  }, [text, language]);
  return html === null
    ? <pre className="permission-preview" tabIndex={0}>{text}</pre>
    : <pre className="permission-preview hljs" tabIndex={0} dangerouslySetInnerHTML={{ __html: html }} />;
}

/** Everything the call would do. Known fields get their own shape; any other is still listed. */
function Details({ tool, args, raw, es }: { tool: string; args: Record<string, unknown> | null; raw: string; es: boolean }) {
  if (!args) return <Code text={raw} />;
  const rest = { ...args };
  const take = (key: string) => {
    if (typeof rest[key] !== "string") return null;
    const value = rest[key];
    delete rest[key];
    return value;
  };
  const parts = [];
  const path = ["write_file", "edit_file", "delete_file"].includes(tool) ? take("path") : null;
  if (path !== null) parts.push(<div key="path" className="permission-path">{path}</div>);
  const command = take("command");
  if (command !== null) parts.push(<Code key="command" text={command} language="bash" />);
  if (tool === "edit_file") {
    const before = take("old_text");
    const after = take("new_text");
    if (before !== null) parts.push(<div key="before" className="permission-change is-before"><span>{es ? "Antes" : "Before"}</span><Code text={before} /></div>);
    if (after !== null) parts.push(<div key="after" className="permission-change is-after"><span>{es ? "Después" : "After"}</span><Code text={after} /></div>);
  }
  if (tool === "write_file") {
    const content = take("content");
    if (content !== null) parts.push(<Code key="content" text={content} />);
  }
  if (Object.keys(rest).length) parts.push(<Code key="rest" text={JSON.stringify(rest, null, 2)} language="json" />);
  return <>{parts}</>;
}

export function PermissionCard({ request, argsJson, locale, onDecide }: {
  request: PermissionRequest;
  /** The call's complete arguments; the request itself only carries their beginning. */
  argsJson?: string;
  locale: string;
  onDecide: (approved: boolean, always: boolean) => void;
}) {
  const es = locale === "es";
  const raw = argsJson ?? request.preview;
  const args = useMemo(() => {
    try {
      const value = JSON.parse(raw) as unknown;
      return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null;
    } catch { return null; }
  }, [raw]);
  const card = useRef<HTMLDivElement>(null);
  const decide = useRef(onDecide);
  decide.current = onDecide;
  useEffect(() => {
    const shownAt = performance.now();
    const onKey = (event: KeyboardEvent) => {
      if (!event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || event.repeat) return;
      if (event.code !== "KeyY" && event.code !== "KeyN") return;
      // Not while another view is open, nor for a key already on its way when the card appeared.
      if (!card.current?.getClientRects().length || performance.now() - shownAt < 500) return;
      event.preventDefault();
      decide.current(event.code === "KeyY", false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [request.requestId]);
  const review = request.summary.startsWith("AI Safety Review") ? request.summary : "";
  return (
    <div className="permission-card" ref={card} role="group" aria-label={title(request.toolName, args ?? {}, es)}>
      <div className="permission-head">
        <Shield size={16} className="u-warning" aria-hidden="true" />
        <strong>{title(request.toolName, args ?? {}, es)}</strong>
        <code className="permission-tool">{request.toolName}</code>
      </div>
      <Details tool={request.toolName} args={args} raw={raw} es={es} />
      {review && <p className="permission-review">{review}</p>}
      <div className="permission-actions">
        <button type="button" className="btn-primary" aria-keyshortcuts="Alt+Y" onClick={() => onDecide(true, false)}>
          {es ? "Aprobar" : "Approve once"} <kbd>Alt Y</kbd>
        </button>
        {canAlwaysAllow(request.toolName) && (
          <button type="button" className="btn-secondary" onClick={() => onDecide(true, true)}>
            {es ? `Permitir siempre ${request.toolName} en esta sesión` : `Always allow ${request.toolName} in this session`}
          </button>
        )}
        <button type="button" className="permission-reject" aria-keyshortcuts="Alt+N" onClick={() => onDecide(false, false)}>
          {es ? "Rechazar" : "Reject"} <kbd>Alt N</kbd>
        </button>
      </div>
    </div>
  );
}
