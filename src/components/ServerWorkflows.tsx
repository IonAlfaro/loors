import { useCallback, useEffect, useState } from "react";
import { Pause, Play, Trash2 } from "lucide-react";
import { useI18n } from "../i18n";
import { Notice } from "./Notice";
import { GateCard, type PendingGate } from "./OperatorInbox";
import { ServerAccounts } from "./ServerAccounts";
import { ServerChanges } from "./ServerChanges";
import { ServerRuns } from "./ServerRuns";
import { ServerSecrets } from "./ServerSecrets";
import { serverCall } from "./serverCall";

export interface PublishedWorkflow {
  id: string;
  name: string;
  state: "active" | "paused";
  workflowName: string;
  titles: Record<string, string>;
  activeVersion: number;
  versions: { version: number; note: string; publishedBy: string; publishedAt: number }[];
}

/** What a server keeps running, with pause, resume, go back to a version and delete. */
export function ServerWorkflows({ serverId, refresh = 0 }: { serverId: string; refresh?: number }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const [list, setList] = useState<PublishedWorkflow[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [gates, setGates] = useState<PendingGate[]>([]);
  const [showing, setShowing] = useState<string | null>(null);
  const [comparing, setComparing] = useState<string | null>(null);
  // Picking a version changes what the server runs, so it waits for a confirmation.
  const [switching, setSwitching] = useState<{ id: string; version: number } | null>(null);

  const loadGates = useCallback(
    () => serverCall<PendingGate[]>(serverId, "list_pending_gates").then(setGates).catch(() => setGates([])),
    [serverId],
  );
  // A run can be waiting for someone at any moment.
  useEffect(() => {
    setGates([]);
    void loadGates();
    const timer = window.setInterval(() => void loadGates(), 10_000);
    return () => window.clearInterval(timer);
  }, [loadGates]);

  const load = useCallback(
    () =>
      serverCall<PublishedWorkflow[]>(serverId, "list_deployments")
        .then((all) => { setList(all); setError(null); })
        .catch((err) => { setList([]); setError(String(err)); }),
    [serverId],
  );
  useEffect(() => { setList(null); void load(); }, [load, refresh]);

  const act = async (command: string, args: object) => {
    setBusy(true);
    setDeleting(null);
    setSwitching(null);
    try {
      await serverCall(serverId, command, args);
      await load();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  const when = (seconds: number) => new Date(seconds * 1000).toLocaleString(locale);

  return (
    <div className="server-workflows">
      {error && <Notice className="mcp-settings-error">{error}</Notice>}
      {gates.map((gate) => (
        <GateCard
          key={gate.request_id}
          gate={gate}
          onDone={() => void loadGates()}
          resolve={(decision) => serverCall(serverId, "resolve_human_gate", { decision })}
        />
      ))}
      {list === null && <p className="mcp-settings-note" role="status">{L("Loading…", "Cargando…")}</p>}
      {list?.length === 0 && !error && <p className="mcp-settings-note">{L("Nothing published on this server yet.", "Este servidor todavía no tiene flujos publicados.")}</p>}
      <ul className="mcp-server-list">
        {list?.map((item) => {
          const current = item.versions.find((v) => v.version === item.activeVersion);
          return (
            <li key={item.id}>
              <div className="mcp-server-row">
                <div className="mcp-server-meta">
                  <strong className="truncate-text">{item.name} · {item.state === "active" ? L("running", "activo") : L("paused", "en pausa")}</strong>
                  <code className="truncate-text">
                    v{item.activeVersion}{current && ` · ${when(current.publishedAt)} · ${current.publishedBy}`}{current?.note && ` · ${current.note}`}
                  </code>
                </div>
                <div className="mcp-server-actions">
                  <button type="button" className="btn-secondary" aria-expanded={showing === item.id} onClick={() => { setShowing(showing === item.id ? null : item.id); setComparing(null); }}>
                    {L("Runs", "Ejecuciones")}
                  </button>
                  {item.versions.length > 1 && (
                    <button type="button" className="btn-secondary" aria-expanded={comparing === item.id} onClick={() => { setComparing(comparing === item.id ? null : item.id); setShowing(null); }}>
                      {L("Changes", "Cambios")}
                    </button>
                  )}
                  {item.versions.length > 1 && (
                    <label className="server-active-version">
                    {L("Active", "Activa")}
                    <select
                      aria-label={L("Active version", "Versión activa")}
                      disabled={busy}
                      value={switching?.id === item.id ? switching.version : item.activeVersion}
                      onChange={(e) => {
                        const version = Number(e.target.value);
                        setSwitching(version === item.activeVersion ? null : { id: item.id, version });
                      }}
                    >
                      {item.versions.map((v) => (
                        <option key={v.version} value={v.version}>v{v.version}{v.note && ` · ${v.note}`}</option>
                      ))}
                    </select>
                    </label>
                  )}
                  <button
                    type="button"
                    className="icon-btn"
                    disabled={busy}
                    aria-label={item.state === "active" ? L("Pause", "Pausar") : L("Resume", "Reanudar")}
                    title={item.state === "active" ? L("Pause", "Pausar") : L("Resume", "Reanudar")}
                    onClick={() => void act(item.state === "active" ? "pause_deployment" : "activate_deployment", { id: item.id })}
                  >
                    {item.state === "active" ? <Pause size={14} /> : <Play size={14} />}
                  </button>
                  {deleting === item.id ? (
                    <button type="button" className="btn-danger" disabled={busy} onClick={() => void act("delete_deployment", { id: item.id })}>
                      {L("Delete from server", "Borrar del servidor")}
                    </button>
                  ) : (
                    <button type="button" className="icon-btn danger" disabled={busy} aria-label={L("Delete", "Eliminar")} title={L("Delete", "Eliminar")} onClick={() => setDeleting(item.id)}>
                      <Trash2 size={14} />
                    </button>
                  )}
                </div>
              </div>
              {switching?.id === item.id && (
                <div className="server-switch">
                  <span>{L(`The server will run v${switching.version} instead of v${item.activeVersion}.`, `El servidor pasará a ejecutar la v${switching.version} en lugar de la v${item.activeVersion}.`)}</span>
                  <button type="button" className="btn-secondary" onClick={() => setSwitching(null)}>{L("Cancel", "Cancelar")}</button>
                  <button type="button" className="btn-primary" disabled={busy} onClick={() => void act("activate_deployment", { id: item.id, version: switching.version })}>
                    {L(`Run v${switching.version}`, `Activar v${switching.version}`)}
                  </button>
                </div>
              )}
              {comparing === item.id && <ServerChanges serverId={serverId} workflow={item} />}
              {showing === item.id && <ServerRuns serverId={serverId} workflowName={item.workflowName} titles={item.titles} />}
            </li>
          );
        })}
      </ul>
      <ServerSecrets serverId={serverId} />
      <ServerAccounts serverId={serverId} />
    </div>
  );
}
