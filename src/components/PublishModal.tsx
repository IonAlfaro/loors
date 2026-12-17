import { useEffect, useState } from "react";
import { CloudUpload, X } from "lucide-react";
import { invoke } from "../lib/bridge";
import { useI18n } from "../i18n";
import { useGraphStore } from "../store/useGraphStore";
import { ModalBackdrop } from "./ModalBackdrop";
import { Notice } from "./Notice";
import { PublishedWorkflow, ServerWorkflows } from "./ServerWorkflows";
import { explainServerError, serverCall } from "./serverCall";

interface SavedServer {
  id: string;
  name: string;
  environment: "test" | "production";
}

export function PublishModal({ onClose }: { onClose: () => void }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const exportWorkflow = useGraphStore((s) => s.exportWorkflow);
  const [servers, setServers] = useState<SavedServer[] | null>(null);
  const [serverId, setServerId] = useState("");
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [published, setPublished] = useState(0);
  const server = servers?.find((s) => s.id === serverId);

  useEffect(() => {
    invoke<SavedServer[]>("list_servers")
      .then((all) => { setServers(all); setServerId(all[0]?.id ?? ""); })
      .catch((err) => { setServers([]); setError(String(err)); });
  }, []);

  const publish = async () => {
    if (!server) return;
    if (server.environment === "production" && !confirming) {
      setConfirming(true);
      return;
    }
    setBusy(true);
    setConfirming(false);
    setError(null);
    setDone(null);
    try {
      const result = await serverCall<PublishedWorkflow>(server.id, "publish_deployment", { graph: exportWorkflow(), note });
      setDone(L(`Version ${result.activeVersion} is running on ${server.name}.`, `La versión ${result.activeVersion} está activa en ${server.name}.`));
      setNote("");
      setPublished((n) => n + 1);
    } catch (err) {
      setError(explainServerError(String(err), locale === "es"));
    } finally {
      setBusy(false);
    }
  };

  const title = L("Publish to a server", "Publicar en servidor");
  return (
    <ModalBackdrop label={title} onClose={onClose}>
      <div className="modal-card" style={{ maxWidth: 620 }} onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <div className="modal-title">
            <CloudUpload size={16} className="u-info" />
            <span>{title}</span>
          </div>
          <button type="button" className="icon-btn" aria-label={L("Close", "Cerrar")} onClick={onClose}><X size={16} /></button>
        </div>
        <div className="modal-body">
          {servers?.length === 0 ? (
            <p className="mcp-settings-note">{L("Add a server first in Settings → Servers.", "Añade primero un servidor en Ajustes → Servidores.")}</p>
          ) : (
            <form className="publish-form" onSubmit={(e) => { e.preventDefault(); void publish(); }}>
              <div className="mcp-form-grid">
                <label className="field">
                  <span>{L("Server", "Servidor")}</span>
                  <select value={serverId} onChange={(e) => { setServerId(e.target.value); setConfirming(false); setDone(null); setError(null); }}>
                    {servers?.map((s) => (
                      <option key={s.id} value={s.id}>{s.name} · {s.environment === "production" ? L("production", "producción") : L("test", "pruebas")}</option>
                    ))}
                  </select>
                </label>
                <label className="field">
                  <span>{L("What changed (optional)", "Qué ha cambiado (opcional)")}</span>
                  <input value={note} onChange={(e) => setNote(e.target.value)} />
                </label>
              </div>
              {confirming && <Notice>{L("This server is production. Publish again to confirm.", "Este servidor es de producción. Pulsa otra vez para confirmar.")}</Notice>}
              {error && <Notice className="mcp-settings-error">{error}</Notice>}
              {done && <p className="mcp-test-result" data-error={false} role="status">{done}</p>}
              <div className="mcp-form-footer">
                <button type="submit" className="btn-primary" disabled={busy || !server}>
                  {busy ? L("Publishing…", "Publicando…") : confirming ? L("Publish to production", "Publicar en producción") : L("Publish", "Publicar")}
                </button>
              </div>
            </form>
          )}
          {server && <ServerWorkflows serverId={server.id} refresh={published} />}
        </div>
      </div>
    </ModalBackdrop>
  );
}
