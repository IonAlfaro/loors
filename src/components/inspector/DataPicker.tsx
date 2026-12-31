import { useState } from "react";
import { fieldsOf, upstreamOf } from "../../lib/dataFields";
import { lastOutputs, type LastOutput } from "../../lib/lastOutputs";
import { getNodeTitle, useI18n } from "../../i18n";
import { useGraphStore } from "../../store/useGraphStore";
import { isResourceKind } from "../../types/graph";
import { translator } from "../../translations/translate.ts";

/** What each earlier step produced in the latest run; picking a value names it for this step. */
export function DataPicker({ onPick }: { onPick: (name: string) => void }) {
  const { locale } = useI18n();
  const L = translator(locale);
  const nodes = useGraphStore((s) => s.nodes);
  const edges = useGraphStore((s) => s.edges);
  const selected = useGraphStore((s) => s.selectedNodeId);
  const workflowName = useGraphStore((s) => s.workflowName);
  const [outputs, setOutputs] = useState<Map<string, LastOutput> | null>(null);
  const [note, setNote] = useState("");

  const upstream = upstreamOf(selected ?? "", edges);
  const steps = nodes.filter((n) => upstream.has(n.id) && !isResourceKind(n.data.kind));

  const load = async () => {
    try {
      const found = await lastOutputs(workflowName);
      setOutputs(found);
      setNote(
        found.size
          ? L("Values from the latest runs.")
          : L("Run the workflow once to see its data here."),
      );
    } catch (err) {
      setNote(String(err));
      setOutputs(new Map());
    }
  };

  if (steps.length === 0) return null;
  return (
    <details className="var-details data-picker" onToggle={(e) => { if (e.currentTarget.open) void load(); }}>
      <summary>{L("Data from earlier steps")}</summary>
      {note && <small>{note}</small>}
      {steps.map((node) => {
        const found = outputs?.get(node.id);
        const output = found?.output ?? "";
        return (
          <div key={node.id} className="data-picker-step">
            <button type="button" className="var-chip var-chip-node" onClick={() => onPick(`node:${node.id}`)}>
              {getNodeTitle(node.data, locale)}
            </button>
            {fieldsOf(output).map((field) => (
              <button type="button" key={field.path} className="data-picker-field" onClick={() => onPick(`node:${node.id}.${field.path}`)}>
                <span>{field.path}</span>
                <small>{field.sample}</small>
              </button>
            ))}
            {output && fieldsOf(output).length === 0 && <small className="data-picker-text">{output.slice(0, 80)}</small>}
            {found?.truncated && (
              <small className="data-picker-text">
                {L("Only the start of this output is kept, so not every field may be listed.")}
              </small>
            )}
          </div>
        );
      })}
    </details>
  );
}
