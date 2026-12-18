import { useState } from "react";
import { FlaskConical, X } from "lucide-react";
import { ModalBackdrop } from "./ModalBackdrop";
import { invoke } from "../lib/bridge";
import { useI18n } from "../i18n";
import { useGraphStore } from "../store/useGraphStore";

interface SimulatedCall {
  nodeId: string;
  title: string;
  kind: string;
  summary: Record<string, unknown>;
  port: string;
}

interface Simulation {
  calls: SimulatedCall[];
  outcome: string;
  summary: string;
  visited: string[];
}

/** Rehearses the whole workflow: nothing is sent, written or run, and what would have been is listed. */
export function SimulateButton({ disabled }: { disabled?: boolean }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const exportWorkflow = useGraphStore((s) => s.exportWorkflow);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<Simulation | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(false);

  const start = async () => {
    setBusy(true);
    setError(null);
    setResult(null);
    setOpen(true);
    try {
      setResult(await invoke<Simulation>("simulate_workflow", { graph: exportWorkflow() }));
    } catch (err) {
      setError(typeof err === "string" ? err : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <button
        type="button"
        className="btn-secondary"
        disabled={disabled || busy}
        title={L("Walk the workflow without sending or writing anything", "Recorre el flujo sin enviar ni escribir nada")}
        onClick={() => void start()}
      >
        <FlaskConical size={14} />
        <span>{L("Simulate", "Simular")}</span>
      </button>
      {open && (
        <ModalBackdrop label={L("Simulation", "Simulación")} onClose={() => setOpen(false)}>
          <div className="modal-card modal-wide" onClick={(e) => e.stopPropagation()}>
            <div className="modal-header">
              <div className="modal-title">
                <FlaskConical size={18} />
                <span>{L("Simulation", "Simulación")}</span>
              </div>
              <button type="button" className="icon-btn" onClick={() => setOpen(false)}>
                <X size={16} />
              </button>
            </div>
            <div className="modal-body">
              {busy && <p>{L("Walking the workflow…", "Recorriendo el flujo…")}</p>}
              {error && <p className="mcp-settings-note" role="alert">{error}</p>}
              {result && (
                <>
                  <p className="mcp-settings-note">
                    {L(
                      "Nothing was sent, written or run. Steps that call a model answer empty, so the path may differ from a real run.",
                      "No se envió, escribió ni ejecutó nada. Los pasos con modelo responden vacío, así que el camino puede diferir del real."
                    )}
                  </p>
                  <p>
                    <strong>{L("Ended", "Terminó")}:</strong> {result.outcome}
                    {result.summary ? ` · ${result.summary}` : ""}
                  </p>
                  {result.calls.length === 0 ? (
                    <p>{L("No step would have reached outside the workflow.", "Ningún paso habría salido del flujo.")}</p>
                  ) : (
                    <ol>
                      {result.calls.map((call, index) => (
                        <li key={`${call.nodeId}-${index}`}>
                          <strong>{call.title}</strong> <code>{call.kind}</code> → {call.port}
                          {Object.keys(call.summary).length > 0 && (
                            <pre>{JSON.stringify(call.summary, null, 2)}</pre>
                          )}
                        </li>
                      ))}
                    </ol>
                  )}
                </>
              )}
            </div>
          </div>
        </ModalBackdrop>
      )}
    </>
  );
}
