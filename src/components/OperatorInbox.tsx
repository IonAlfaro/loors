import { useCallback, useEffect, useState } from "react";
import { Inbox, Play, RefreshCw, ShieldAlert, X } from "lucide-react";
import { ModalBackdrop } from "./ModalBackdrop";
import { GateForm } from "./HumanGateModal";
import { getServerToken, invoke } from "../lib/bridge";
import { useI18n } from "../i18n";

export interface PendingGate {
  request_id: string;
  node_title: string;
  iteration: number;
  message: string;
  git_diff?: string;
  form_schema?: Record<string, unknown> | null;
  form_initial?: Record<string, unknown> | null;
  four_eyes?: boolean;
  sla_stage?: string | null;
  deadline_ms?: number | null;
}

interface Published {
  name: string;
  description: string;
  inputSchema: Record<string, unknown> | null;
}

interface RunRow {
  runId: string;
  workflowName: string;
  status: string;
  startedAtMs: number;
  summary: string;
}

const resolveHere = (decision: object) => invoke("resolve_human_gate", { decision });

export function GateCard({ gate, onDone, resolve = resolveHere }: { gate: PendingGate; onDone: () => void; resolve?: (decision: object) => Promise<unknown> }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const [data, setData] = useState<Record<string, unknown>>({ ...(gate.form_initial ?? {}) });
  const [feedback, setFeedback] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const hasForm = !!gate.form_schema;

  const decide = async (approved: boolean) => {
    setBusy(true);
    setError(null);
    try {
      await resolve({
        request_id: gate.request_id,
        approved,
        feedback: approved ? null : feedback.trim() || null,
        data: approved && hasForm ? data : null,
      });
      onDone();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="hw-note inbox-card">
      <strong>
        <ShieldAlert size={14} /> {gate.node_title} · #{gate.iteration}
        {gate.sla_stage === "escalated" ? ` · ${L("escalated", "escalado")}` : ""}
      </strong>
      <p style={{ whiteSpace: "pre-wrap" }}>{gate.message}</p>
      {gate.git_diff?.trim() && <pre className="diff-viewer">{gate.git_diff}</pre>}
      {hasForm && <GateForm schema={gate.form_schema!} data={data} onChange={setData} />}
      {gate.four_eyes && <small>{L("Four eyes: whoever started this run cannot decide it.", "Cuatro ojos: quien lanzó este run no puede decidirlo.")}</small>}
      <textarea
        rows={2}
        placeholder={L("Reason (optional, for rejecting)", "Motivo (opcional, al rechazar)")}
        value={feedback}
        onChange={(e) => setFeedback(e.target.value)}
      />
      {error && <div className="hw-error">{error}</div>}
      <div className="inbox-actions">
        <button type="button" className="btn-primary" disabled={busy} onClick={() => void decide(true)}>{L("Approve", "Aprobar")}</button>
        <button type="button" className="btn-secondary" disabled={busy} onClick={() => void decide(false)}>{L("Reject", "Rechazar")}</button>
      </div>
    </div>
  );
}

function LaunchCard({ item, onLaunched }: { item: Published; onLaunched: () => void }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const [data, setData] = useState<Record<string, unknown>>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [started, setStarted] = useState<string | null>(null);

  const launch = async () => {
    setBusy(true);
    setError(null);
    setStarted(null);
    try {
      const out = await invoke<{ runId: string }>("launch_published_workflow", { name: item.name, inputs: data });
      setStarted(out.runId);
      onLaunched();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="hw-note inbox-card">
      <strong>{item.name}</strong>
      {item.description && <p>{item.description}</p>}
      {item.inputSchema && <GateForm schema={item.inputSchema} data={data} onChange={setData} />}
      {error && <div className="hw-error">{error}</div>}
      {started && <small>{L("Started", "Lanzado")}: {started}</small>}
      <div className="inbox-actions">
        <button type="button" className="btn-primary" disabled={busy} onClick={() => void launch()}>
          <Play size={14} /> {L("Run", "Ejecutar")}
        </button>
      </div>
    </div>
  );
}

interface ArtifactFile {
  name: string;
  size: number;
}

/** Downloads through fetch so the access token travels in a header, never in the address. */
async function download(runId: string, name: string) {
  const headers: Record<string, string> = {};
  const token = getServerToken();
  if (token) headers.Authorization = `Bearer ${token}`;
  const resp = await fetch(`/api/runs/${encodeURIComponent(runId)}/artifacts/${encodeURIComponent(name)}`, { headers });
  if (!resp.ok) throw new Error(`Download failed (${resp.status})`);
  const url = URL.createObjectURL(await resp.blob());
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.click();
  URL.revokeObjectURL(url);
}

function RunFiles({ runId }: { runId: string }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const [files, setFiles] = useState<ArtifactFile[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  const toggle = async () => {
    if (files) return setFiles(null);
    try {
      setFiles(await invoke<ArtifactFile[]>("list_run_artifacts", { runId }));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div className="inbox-files">
      <button type="button" className="btn-secondary" onClick={() => void toggle()}>{L("Files", "Archivos")}</button>
      {error && <span className="hw-error">{error}</span>}
      {files && files.length === 0 && <small>{L("No files kept.", "Sin archivos.")}</small>}
      {files?.map((f) => (
        <button
          type="button"
          className="btn-secondary"
          key={f.name}
          onClick={() => void download(runId, f.name).catch((err) => setError(String(err.message ?? err)))}
        >
          {f.name} ({Math.max(1, Math.round(f.size / 1024))} KB)
        </button>
      ))}
    </div>
  );
}

export function OperatorInbox({ onClose, embedded = false, onSignOut }: { onClose: () => void; embedded?: boolean; onSignOut?: () => void }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const [gates, setGates] = useState<PendingGate[]>([]);
  const [published, setPublished] = useState<Published[]>([]);
  const [runs, setRuns] = useState<RunRow[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);

  const refresh = useCallback(async () => {
    // Each list is independent: a role without access to one still sees the others.
    const [g, p, r] = await Promise.allSettled([
      invoke<PendingGate[]>("list_pending_gates"),
      invoke<Published[]>("list_published_workflows"),
      invoke<RunRow[]>("list_runs", { limit: 15 }),
    ]);
    if (g.status === "fulfilled") setGates(g.value);
    if (p.status === "fulfilled") setPublished(p.value);
    if (r.status === "fulfilled") setRuns(r.value);
    const failed = [g, p, r].find((x) => x.status === "rejected") as PromiseRejectedResult | undefined;
    setError(failed ? String(failed.reason?.message ?? failed.reason) : null);
    setLoaded(true);
  }, []);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => void refresh(), 10000);
    return () => window.clearInterval(timer);
  }, [refresh]);

  const Shell = ({ children }: { children: React.ReactNode }) =>
    embedded ? <div className="inbox-page">{children}</div> : <ModalBackdrop label={L("Inbox", "Bandeja")} onClose={onClose}>{children}</ModalBackdrop>;
  return (
    <Shell>
      <div className="modal-card modal-wide inbox-modal">
        <div className="modal-header">
          <div className="modal-title">
            <Inbox size={18} /> <span>{L("Inbox", "Bandeja")}</span>
          </div>
          <button type="button" className="icon-btn" aria-label={L("Refresh", "Actualizar")} onClick={() => void refresh()}>
            <RefreshCw size={16} />
          </button>
          {embedded ? (
            onSignOut && <button type="button" className="btn-secondary" onClick={onSignOut}>{L("Sign out", "Salir")}</button>
          ) : (
            <button type="button" className="icon-btn" aria-label={L("Close", "Cerrar")} onClick={onClose}>
              <X size={16} />
            </button>
          )}
        </div>
        <div className="modal-body">
          {error && <div className="hw-error">{error}</div>}
          <h4>{L("Waiting for your decision", "Esperan tu decisión")} ({gates.length})</h4>
          {!loaded && <div className="hw-note">{L("Loading…", "Cargando…")}</div>}
          {loaded && gates.length === 0 && <div className="hw-note">{L("Nothing is waiting.", "No hay nada pendiente.")}</div>}
          {gates.map((gate) => (
            <GateCard key={gate.request_id} gate={gate} onDone={() => void refresh()} />
          ))}
          <h4>{L("Start something", "Lanzar")}</h4>
          {loaded && published.length === 0 && <div className="hw-note">{L("No workflows have been published for you.", "No hay flujos publicados para ti.")}</div>}
          {published.map((item) => (
            <LaunchCard key={item.name} item={item} onLaunched={() => void refresh()} />
          ))}
          <h4>{L("Recent runs", "Runs recientes")}</h4>
          {loaded && runs.length === 0 && <div className="hw-note">{L("No runs yet.", "Aún no hay runs.")}</div>}
          {runs.map((run) => (
            <div className="inbox-run" key={run.runId}>
              <span>{run.workflowName}</span>
              <span>{run.status}</span>
              <span>{new Date(run.startedAtMs).toLocaleString()}</span>
              {["completed", "failed", "exhausted", "cancelled"].includes(run.status) && <RunFiles runId={run.runId} />}
            </div>
          ))}
        </div>
      </div>
    </Shell>
  );
}
