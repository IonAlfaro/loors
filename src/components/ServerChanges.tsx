import { useEffect, useState } from "react";
import { useI18n } from "../i18n";
import { Notice } from "./Notice";
import type { PublishedWorkflow } from "./ServerWorkflows";
import { serverCall } from "./serverCall";
import { translator } from "../translations/translate.ts";

interface Diff {
  added: string[];
  removed: string[];
  changed: { step: string; field: string; before: string | null; after: string | null }[];
  connected: string[];
  disconnected: string[];
}

/** What differs between two published versions of a workflow. */
export function ServerChanges({ serverId, workflow }: { serverId: string; workflow: PublishedWorkflow }) {
  const { locale } = useI18n();
  const L = translator(locale);
  const numbers = workflow.versions.map((v) => v.version);
  const [to, setTo] = useState(workflow.activeVersion);
  const [from, setFrom] = useState(numbers.find((n) => n < workflow.activeVersion) ?? numbers[numbers.length - 1]);
  const [diff, setDiff] = useState<Diff | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let current = true;
    setDiff(null);
    setError(null);
    serverCall<Diff>(serverId, "compare_deployment", { id: workflow.id, from, to })
      .then((result) => { if (current) setDiff(result); })
      .catch((err) => { if (current) setError(String(err)); });
    return () => { current = false; };
  }, [serverId, workflow.id, from, to]);

  const pick = (label: string, value: number, set: (n: number) => void) => (
    <label>
      {label}{" "}
      <select value={value} onChange={(e) => set(Number(e.target.value))}>
        {numbers.map((n) => <option key={n} value={n}>v{n}</option>)}
      </select>
    </label>
  );
  const group = (title: string, items: string[]) => items.length > 0 && (
    <div>
      <strong>{title}</strong>
      <ul>{items.map((item, i) => <li key={i}>{item}</li>)}</ul>
    </div>
  );
  const value = (text: string | null) => (text === null || text === "" ? <em>{L("empty")}</em> : <code>{text}</code>);
  const same = diff && !diff.added.length && !diff.removed.length && !diff.changed.length && !diff.connected.length && !diff.disconnected.length;

  return (
    <div className="server-changes">
      <div className="server-changes-pick">
        {pick(L("From##change"), from, setFrom)}
        {pick(L("To##change"), to, setTo)}
      </div>
      {error && <Notice className="mcp-settings-error">{error}</Notice>}
      {!diff && !error && <p className="mcp-settings-note" role="status">{L("Loading…")}</p>}
      {same && <p className="mcp-settings-note">{L("No differences.")}</p>}
      {diff && (
        <>
          {group(L("Steps added"), diff.added)}
          {group(L("Steps removed"), diff.removed)}
          {diff.changed.length > 0 && (
            <div>
              <strong>{L("Settings changed")}</strong>
              <ul>
                {diff.changed.map((c, i) => (
                  <li key={i}>{c.step} · {c.field}: {value(c.before)} → {value(c.after)}</li>
                ))}
              </ul>
            </div>
          )}
          {group(L("Connections added"), diff.connected)}
          {group(L("Connections removed"), diff.disconnected)}
        </>
      )}
    </div>
  );
}
