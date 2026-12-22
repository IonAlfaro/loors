import { useState } from "react";
import { fieldsOf, upstreamOf } from "../../lib/dataFields";
import { lastOutputs, type LastOutput } from "../../lib/lastOutputs";
import { useI18n } from "../../i18n";
import { useGraphStore } from "../../store/useGraphStore";
import { isResourceKind } from "../../types/graph";

/** What each earlier step produced in the latest run; picking a value names it for this step. */
export function DataPicker({ onPick }: { onPick: (name: string) => void }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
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
          ? L("Values from the latest runs.", "Valores de las últimas ejecuciones.")
          : L("Run the workflow once to see its data here.", "Ejecuta el flujo una vez para ver aquí sus datos."),
      );
    } catch (err) {
      setNote(String(err));
      setOutputs(new Map());
    }
  };

  if (steps.length === 0) return null;
  return (
    <details className="var-details data-picker" onToggle={(e) => { if (e.currentTarget.open) void load(); }}>
      <summary>{L("Data from earlier steps", "Datos de pasos anteriores")}</summary>
      {note && <small>{note}</small>}
      {steps.map((node) => {
        const found = outputs?.get(node.id);
        const output = found?.output ?? "";
        return (
          <div key={node.id} className="data-picker-step">
            <button type="button" className="var-chip var-chip-node" onClick={() => onPick(`node:${node.id}`)}>
              {node.data.title}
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
                {L("Only the start of this output is kept, so not every field may be listed.", "Solo se guarda el principio de esta salida: puede que no aparezcan todos sus campos.")}
              </small>
            )}
          </div>
        );
      })}
    </details>
  );
}
