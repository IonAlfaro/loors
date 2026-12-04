import { ModalBackdrop } from "./ModalBackdrop";
import { useState } from "react";
import { Check, MessageSquareWarning, ShieldAlert } from "lucide-react";
import { invoke } from "../lib/bridge";
import { useGraphStore } from "../store/useGraphStore";
import { useI18n } from "../i18n";
import { AgentDiff } from "./AgentDiff";

export function HumanGateModal() {
  const pendingGate = useGraphStore((s) => s.pendingGate);
  const activeHarnessTabId = useGraphStore((s) => s.activeHarnessTabId);
  const clearPendingGate = useGraphStore((s) => s.clearPendingGate);
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const [feedback, setFeedback] = useState("");
  const [submitting, setSubmitting] = useState(false);

  if (!pendingGate) return null;

  const submit = async (approved: boolean) => {
    setSubmitting(true);
    try {
      await invoke("resolve_human_gate", {
        tabId: activeHarnessTabId,
        decision: {
          request_id: pendingGate.requestId,
          approved,
          feedback: approved ? null : feedback.trim() || null,
        },
      });
      setFeedback("");
      clearPendingGate();
    } finally {
      setSubmitting(false);
    }
  };

  const stop = async () => {
    setSubmitting(true);
    try {
      await invoke("stop_workflow", { tabId: activeHarnessTabId });
      setFeedback("");
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <ModalBackdrop label={pendingGate.nodeTitle}>
      <div className="modal-card modal-wide">
        <div className="modal-header">
          <div className="modal-title">
            <ShieldAlert size={18} style={{ color: "var(--warning)" }} />
            <span>
              {pendingGate.nodeTitle} · {L("Iteration", "Iteración")} #{pendingGate.iteration}
            </span>
          </div>
        </div>

        <div className="modal-body">
          <div className="hw-note">{pendingGate.message}</div>

          <div className="field">
            <span>{L("Content / workspace state to review", "Contenido / estado a revisar")}</span>
            {/^diff --git /m.test(pendingGate.gitDiff) ? (
              <div className="diff-viewer diff-viewer--rich">
                <AgentDiff diff={pendingGate.gitDiff} locale={locale} />
              </div>
            ) : (
              <pre className="diff-viewer">
                {pendingGate.gitDiff.trim() || L("(No content or Git changes to preview)", "(Sin contenido ni cambios en Git para previsualizar)")}
              </pre>
            )}
          </div>

          <label className="field">
            <span>{L("Feedback for the agent (if you reject or ask for another iteration)", "Comentarios para el agente (si rechazas o pides otra iteración)")}</span>
            <textarea
              rows={3}
              placeholder={L("e.g. Cover the edge case where the array is empty", "Ej.: falta cubrir el caso en que el array está vacío")}
              value={feedback}
              onChange={(e) => setFeedback(e.target.value)}
            />
          </label>

          <div className="modal-footer">
            <button type="button" className="btn-secondary" disabled={submitting} onClick={stop}>
              {L("Stop harness", "Detener arnés")}
            </button>
            <button
              type="button"
              className="btn-secondary"
              disabled={submitting}
              onClick={() => submit(false)}
            >
              <MessageSquareWarning size={14} />
              <span>{L("Reject and retry with feedback", "Rechazar y reintentar con comentarios")}</span>
            </button>
            <button
              type="button"
              className="btn-primary"
              disabled={submitting}
              onClick={() => submit(true)}
            >
              <Check size={14} />
              <span>{L("Approve and continue", "Aprobar y continuar")}</span>
            </button>
          </div>
        </div>
      </div>
    </ModalBackdrop>
  );
}
