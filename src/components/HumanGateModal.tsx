/** The question of a human gate: approve, reject or fill in its form. */

import { ModalBackdrop } from "./ModalBackdrop";
import { useState } from "react";
import { Check, MessageSquareWarning, ShieldAlert } from "lucide-react";
import { invoke } from "../lib/bridge";
import { useGraphStore } from "../store/useGraphStore";
import { useI18n } from "../i18n";
import { AgentDiff } from "./AgentDiff";
import { translator } from "../translations/translate.ts";

type FormProperty = { type?: string; title?: string; description?: string; enum?: unknown[]; maxLength?: number; format?: string };

/** Renders the flat fields of a JSON Schema object; the server validates the result. */
/** Field names in the order the author wrote them (the server sends it as `x-order`). */
function fieldOrder(schema: Record<string, unknown>, properties: Record<string, unknown>): string[] {
  const keys = Object.keys(properties);
  const order = Array.isArray(schema["x-order"]) ? (schema["x-order"] as string[]) : [];
  return [...order.filter((k) => k in properties), ...keys.filter((k) => !order.includes(k))];
}

export function GateForm({
  schema,
  data,
  onChange,
}: {
  schema: Record<string, unknown>;
  data: Record<string, unknown>;
  onChange: (next: Record<string, unknown>) => void;
}) {
  const properties = (schema.properties ?? {}) as Record<string, FormProperty>;
  const required = new Set(Array.isArray(schema.required) ? (schema.required as string[]) : []);
  const set = (key: string, value: unknown) => onChange({ ...data, [key]: value });
  return (
    <div className="gate-form">
      {fieldOrder(schema, properties).map((key) => {
        const prop = properties[key];
        const label = `${prop.title ?? key}${required.has(key) ? " *" : ""}`;
        const value = data[key];
        if (Array.isArray(prop.enum)) {
          return (
            <label className="field" key={key}>
              <span>{label}</span>
              <select value={String(value ?? "")} onChange={(e) => set(key, prop.enum!.find((o) => String(o) === e.target.value) ?? e.target.value)}>
                <option value="" />
                {prop.enum.map((o) => (
                  <option key={String(o)} value={String(o)}>{String(o)}</option>
                ))}
              </select>
            </label>
          );
        }
        if (prop.type === "boolean") {
          return (
            <label className="field field-check" key={key} style={{ flexDirection: "row", justifyContent: "flex-start", alignItems: "center", gap: 8 }}>
              <input type="checkbox" style={{ width: "auto", margin: 0 }} checked={value === true} onChange={(e) => set(key, e.target.checked)} />
              <span>{label}</span>
            </label>
          );
        }
        if (prop.type === "number" || prop.type === "integer") {
          return (
            <label className="field" key={key}>
              <span>{label}</span>
              <input
                type="number"
                step={prop.type === "integer" ? 1 : "any"}
                value={value === undefined || value === null ? "" : String(value)}
                onChange={(e) => set(key, e.target.value === "" ? undefined : Number(e.target.value))}
              />
            </label>
          );
        }
        const long = (prop.maxLength ?? 0) > 200 || prop.format === "textarea";
        return (
          <label className="field" key={key}>
            <span>{label}</span>
            {long ? (
              <textarea rows={3} value={String(value ?? "")} onChange={(e) => set(key, e.target.value)} />
            ) : (
              <input type="text" value={String(value ?? "")} onChange={(e) => set(key, e.target.value)} />
            )}
          </label>
        );
      })}
    </div>
  );
}

export function HumanGateModal() {
  const pendingGates = useGraphStore((s) => s.pendingGates);
  const activeHarnessTabId = useGraphStore((s) => s.activeHarnessTabId);
  const clearPendingGate = useGraphStore((s) => s.clearPendingGate);
  const { locale } = useI18n();
  const L = translator(locale);
  const [feedback, setFeedback] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [formData, setFormData] = useState<Record<string, unknown>>({});
  const [formFor, setFormFor] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  // One at a time, in the order they were asked.
  const pendingGate = pendingGates[0];
  if (!pendingGate) return null;
  // Start each gate with no feedback and its form with the values the workflow pre-filled.
  if (formFor !== pendingGate.requestId) {
    setFormFor(pendingGate.requestId);
    setFormData({ ...(pendingGate.formInitial ?? {}) });
    setFeedback("");
    setError(null);
  }
  const hasForm = !!pendingGate.formSchema;

  const submit = async (approved: boolean) => {
    setSubmitting(true);
    setError(null);
    try {
      await invoke("resolve_human_gate", {
        tabId: activeHarnessTabId,
        decision: {
          request_id: pendingGate.requestId,
          approved,
          feedback: approved ? null : feedback.trim() || null,
          data: approved && hasForm ? formData : null,
        },
      });
      clearPendingGate(pendingGate.requestId);
    } catch (err) {
      // The server checks the form and the four-eyes rule; show why it refused.
      setError(err instanceof Error ? err.message : String(err));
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
              {pendingGate.nodeTitle} · {L("Iteration")} #{pendingGate.iteration}
            </span>
          </div>
        </div>

        <div className="modal-body">
          {pendingGates.length > 1 && (
            <div className="hw-note">
              {L("Approvals waiting: {count}. The next one opens when you answer this one.", {
                count: pendingGates.length,
              })}
            </div>
          )}
          <div className="hw-note">{pendingGate.message}</div>

          <div className="field">
            <span>{L("Content / workspace state to review")}</span>
            {/^diff --git /m.test(pendingGate.gitDiff) ? (
              <div className="diff-viewer diff-viewer--rich">
                <AgentDiff diff={pendingGate.gitDiff} locale={locale} />
              </div>
            ) : (
              <pre className="diff-viewer">
                {pendingGate.gitDiff.trim() || L("(No content or Git changes to preview)")}
              </pre>
            )}
          </div>

          {hasForm && (
            <GateForm schema={pendingGate.formSchema!} data={formData} onChange={setFormData} />
          )}
          {pendingGate.slaStage && (
            <div className="hw-error">
              {pendingGate.slaStage === "escalated"
                ? L("This gate has been escalated: it has waited past its service level.")
                : L("Reminder: this gate is waiting for a decision.")}
            </div>
          )}
          {pendingGate.fourEyes && (
            <div className="hw-note">
              {L("Four eyes: the person who started this run cannot decide it.")}
            </div>
          )}
          {error && <div className="hw-error">{error}</div>}

          <label className="field">
            <span>{L("Feedback for the agent (if you reject or ask for another iteration)")}</span>
            <textarea
              rows={3}
              placeholder={L("e.g. Cover the edge case where the array is empty")}
              value={feedback}
              onChange={(e) => setFeedback(e.target.value)}
            />
          </label>

          <div className="modal-footer">
            <button type="button" className="btn-secondary" disabled={submitting} onClick={stop}>
              {L("Stop workflow")}
            </button>
            <button
              type="button"
              className="btn-secondary"
              disabled={submitting}
              onClick={() => submit(false)}
            >
              <MessageSquareWarning size={14} />
              <span>{L("Reject and retry with feedback")}</span>
            </button>
            <button
              type="button"
              className="btn-primary"
              disabled={submitting}
              onClick={() => submit(true)}
            >
              <Check size={14} />
              <span>{L("Approve and continue")}</span>
            </button>
          </div>
        </div>
      </div>
    </ModalBackdrop>
  );
}
