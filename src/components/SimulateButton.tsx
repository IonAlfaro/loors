import { useState } from "react";
import { CheckCircle2, AlertCircle, FlaskConical, X } from "lucide-react";
import { ModalBackdrop } from "./ModalBackdrop";
import { invoke, isTauriDesktop } from "../lib/bridge";
import { describeOutcome, describeStep, isModelStep, stepText, worthSimulating, type Simulation } from "../lib/simulation";
import { useI18n } from "../i18n";
import { useGraphStore } from "../store/useGraphStore";
import { tr, translator } from "../translations/translate.ts";

/** Walks the whole workflow with nothing sent, written or run, and says what each step would have done. */
function useSimulation() {
  const { locale } = useI18n();
  const L = translator(locale);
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

  const title = L("Simulation");
  const dialog = open && (
    <ModalBackdrop label={title} onClose={() => setOpen(false)}>
      <div className="modal-card modal-wide" onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <div className="modal-title">
            <FlaskConical size={18} />
            <span>{title}</span>
          </div>
          <button type="button" className="icon-btn" aria-label={L("Close")} onClick={() => setOpen(false)}>
            <X size={16} />
          </button>
        </div>
        <div className="modal-body simulation">
          {busy && <p>{L("Walking the workflow…")}</p>}
          {error && (
            <div role="alert">
              <p className="simulation-end is-bad">
                <AlertCircle size={16} />
                <span>{L("This workflow cannot be simulated.")}</span>
              </p>
              <p className="simulation-note">{error}</p>
            </div>
          )}
          {result && (
            <>
              <p className={`simulation-end ${result.outcome === "completed" ? "is-ok" : "is-bad"}`}>
                {result.outcome === "completed" ? <CheckCircle2 size={16} /> : <AlertCircle size={16} />}
                <span>{describeOutcome(result.outcome, locale)}</span>
              </p>
              {result.outcome !== "completed" && result.summary && <p className="simulation-note">{result.summary}</p>}
              <p className="simulation-note">
                {result.calls.length === 0
                  ? L("No step would send, write or run anything.")
                  : L("Nothing was sent, written or run. In a real run:")}
              </p>
              {result.calls.length > 0 && (
                <ol className="simulation-steps">
                  {result.calls.map((step, index) => {
                    const text = stepText(step);
                    return (
                      <li key={`${step.nodeId}-${index}`}>
                        <strong>{step.title}</strong>
                        <span>{describeStep(step, locale)}</span>
                        {text && (
                          <details>
                            <summary>{L("See the text")}</summary>
                            <pre>{text}</pre>
                          </details>
                        )}
                      </li>
                    );
                  })}
                </ol>
              )}
              {result.calls.some(isModelStep) && (
                <p className="simulation-note">
                  {L("Model steps answer empty here, so texts that depend on them have gaps and a real run may take another path.")}
                </p>
              )}
            </>
          )}
        </div>
      </div>
    </ModalBackdrop>
  );
  return { start, busy, dialog };
}

/** Only there when it has something to tell: the open workflow sends, writes or runs something. */
export function SimulateButton({ disabled }: { disabled?: boolean }) {
  const { locale } = useI18n();
  const useful = useGraphStore((s) => worthSimulating(s.nodes));
  const { start, busy, dialog } = useSimulation();
  if (!useful || !isTauriDesktop()) return dialog || null;
  return (
    <>
      <button
        type="button"
        className="btn-secondary"
        disabled={disabled || busy}
        title={tr(locale, "Tells you what each step would do, without sending, writing or running anything")}
        onClick={() => void start()}
      >
        <FlaskConical size={14} />
        <span>{tr(locale, "Simulate")}</span>
      </button>
      {dialog}
    </>
  );
}
