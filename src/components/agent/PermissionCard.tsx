/** The question of the agent before it uses a tool that needs permission. */

import { ALWAYS_ASK_TOOLS } from "./agentHelpers";
import { useEffect, useMemo, useRef } from "react";
import { Shield } from "lucide-react";
import hljs from "highlight.js/lib/common";
import type { PermissionRequest } from "./useAgentEventStream";
import { tr, type Locale } from "../../translations/translate.ts";

/** What is about to happen, said plainly. The tool's own name stays beside it. */
function title(tool: string, args: Record<string, unknown>, locale: Locale): string {
  switch (tool) {
    case "run_cmd":
    case "run_bg_cmd":
    case "docker_exec":
    case "run_isolated_cmd":
      return tr(locale, "The agent wants to run a command");
    case "write_file":
      return tr(locale, "The agent wants to write a file");
    case "edit_file":
      return tr(locale, "The agent wants to edit a file");
    case "delete_file":
      return tr(locale, "The agent wants to delete a file");
    case "fetch_url": {
      let host = "";
      try { host = new URL(String(args.url)).host; } catch { /* shown below as it came */ }
      return host
        ? tr(locale, "The agent wants to open {host}", { host })
        : tr(locale, "The agent wants to open a page");
    }
    case "browser_action":
      return tr(locale, "The agent wants to use the browser");
    case "take_worker_changes":
      return tr(locale, "The agent wants to bring a worker's changes into the project");
    case "project_hooks":
      return tr(locale, "This project wants to run its own commands while the agent works");
    default:
      return tr(locale, "The agent wants to use {tool}", { tool });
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
function Details({ tool, args, raw, locale }: { tool: string; args: Record<string, unknown> | null; raw: string; locale: Locale }) {
  if (!args) return <Code text={raw} />;
  const rest = { ...args };
  const take = (key: string) => {
    if (typeof rest[key] !== "string") return null;
    const value = rest[key];
    delete rest[key];
    return value;
  };
  const parts = [];
  const path = ["write_file", "edit_file", "delete_file"].includes(tool) ? take("path")
    : tool === "project_hooks" ? take("file") : null;
  if (path !== null) parts.push(<div key="path" className="permission-path">{path}</div>);
  const command = take("command");
  if (command !== null) parts.push(<Code key="command" text={command} language="bash" />);
  if (tool === "edit_file") {
    const before = take("old_text");
    const after = take("new_text");
    if (before !== null) parts.push(<div key="before" className="permission-change is-before"><span>{tr(locale, "Before")}</span><Code text={before} /></div>);
    if (after !== null) parts.push(<div key="after" className="permission-change is-after"><span>{tr(locale, "After")}</span><Code text={after} /></div>);
  }
  if (tool === "write_file") {
    const content = take("content");
    if (content !== null) parts.push(<Code key="content" text={content} />);
  }
  if (tool === "take_worker_changes") {
    const diff = take("diff");
    if (Array.isArray(rest.files)) {
      parts.push(<div key="files" className="permission-path">{rest.files.map((file) => <div key={String(file)}>{String(file)}</div>)}</div>);
      delete rest.files;
      delete rest.worker;
    }
    if (diff !== null) parts.push(<Code key="diff" text={diff} language="diff" />);
  }
  if (Object.keys(rest).length) parts.push(<Code key="rest" text={JSON.stringify(rest, null, 2)} language="json" />);
  return <>{parts}</>;
}

export function PermissionCard({ request, argsJson, locale, onDecide }: {
  request: PermissionRequest;
  /** The call's complete arguments; the request itself only carries their beginning. */
  argsJson?: string;
  locale: Locale;
  onDecide: (approved: boolean, always: boolean) => void;
}) {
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
    <div className="permission-card" ref={card} role="group" aria-label={title(request.toolName, args ?? {}, locale)}>
      <div className="permission-head">
        <Shield size={16} className="u-warning" aria-hidden="true" />
        <strong>{title(request.toolName, args ?? {}, locale)}</strong>
        <code className="permission-tool">{request.toolName}</code>
      </div>
      {request.askedBy && <p className="permission-review">{tr(locale, "Asked by the worker {name}, in its own copy of the project.", { name: request.askedBy })}</p>}
      <Details tool={request.toolName} args={args} raw={raw} locale={locale} />
      {review && <p className="permission-review">{review}</p>}
      <div className="permission-actions">
        <button type="button" className="btn-primary" aria-keyshortcuts="Alt+Y" onClick={() => onDecide(true, false)}>
          {tr(locale, "Approve once")} <kbd>Alt Y</kbd>
        </button>
        {request.always.length > 0 && !ALWAYS_ASK_TOOLS.has(request.toolName) && (
          <button type="button" className="btn-secondary permission-always" title={request.always.join("\n")} onClick={() => onDecide(true, true)}>
            {tr(locale, "Always allow in this session:")} <code>{request.always.join(", ")}</code>
          </button>
        )}
        <button type="button" className="permission-reject" aria-keyshortcuts="Alt+N" onClick={() => onDecide(false, false)}>
          {tr(locale, "Reject")} <kbd>Alt N</kbd>
        </button>
      </div>
    </div>
  );
}
