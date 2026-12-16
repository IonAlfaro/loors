import { useCallback, useEffect, useState } from "react";
import { Plus, Server as ServerIcon, Trash2 } from "lucide-react";
import { invoke } from "../lib/bridge";
import { useI18n } from "../i18n";
import { Notice } from "./Notice";
import { ServerWorkflows } from "./ServerWorkflows";

interface SavedServer {
  id: string;
  name: string;
  url: string;
  environment: "test" | "production";
}

interface ServerCheck {
  version: string;
  sameVersion: boolean;
  role: string;
  principal: string;
}

const EMPTY = { name: "", url: "", environment: "test" as SavedServer["environment"], token: "" };

export function ServersSettingsPanel({ onNotice }: { onNotice?: (msg: string) => void }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const [servers, setServers] = useState<SavedServer[]>([]);
  const [draft, setDraft] = useState<typeof EMPTY | null>(null);
  const [status, setStatus] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(
    () => invoke<SavedServer[]>("list_servers").then(setServers).catch((err) => setError(String(err))),
    [],
  );
  useEffect(() => { void load(); }, [load]);

  const describe = (check: ServerCheck) =>
    `${L("Connected", "Conectado")} · Loors ${check.version} · ${L("role", "rol")} ${check.role}` +
    (check.sameVersion ? "" : ` · ${L("different version from this app", "versión distinta a la de esta aplicación")}`);

  const test = async (id: string) => {
    setStatus((all) => ({ ...all, [id]: L("Checking…", "Comprobando…") }));
    try {
      const check = await invoke<ServerCheck>("test_server", { id });
      setStatus((all) => ({ ...all, [id]: describe(check) }));
    } catch (err) {
      setStatus((all) => ({ ...all, [id]: `Error: ${String(err)}` }));
    }
  };

  const save = async () => {
    if (!draft) return;
    setBusy(true);
    setError(null);
    const id = draft.name.trim().toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 60);
    try {
      const { token, ...server } = draft;
      const check = await invoke<ServerCheck>("add_server", { server: { id, ...server }, token });
      setStatus((all) => ({ ...all, [id]: describe(check) }));
      setDraft(null);
      onNotice?.(L("Server added", "Servidor añadido"));
      await load();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  const field = (key: "name" | "url" | "token", label: string, placeholder: string, type = "text") => (
    <label className="field">
      <span>{label}</span>
      <input type={type} autoComplete="off" placeholder={placeholder} value={draft?.[key] ?? ""} onChange={(e) => draft && setDraft({ ...draft, [key]: e.target.value })} />
    </label>
  );

  return (
    <div className="mcp-settings">
      <div className="mcp-list-head">
        <p className="mcp-settings-note">{L("Loors servers, where workflows can run with this computer off.", "Servidores de Loors, donde los flujos pueden ejecutarse con este equipo apagado.")}</p>
        {!draft && (
          <button type="button" className="btn-primary" onClick={() => setDraft(EMPTY)}>
            <Plus size={14} /> {L("Add server", "Añadir servidor")}
          </button>
        )}
      </div>
      {error && <Notice className="mcp-settings-error">{error}</Notice>}
      <ul className="mcp-server-list">
        {servers.map((server) => (
          <li key={server.id}>
            <div className="mcp-server-row">
              <span className="mcp-server-icon"><ServerIcon size={16} /></span>
              <div className="mcp-server-meta">
                <strong className="truncate-text">{server.name} · {server.environment === "production" ? L("production", "producción") : L("test", "pruebas")}</strong>
                <code className="truncate-text">{server.url}</code>
              </div>
              <div className="mcp-server-actions">
                <button type="button" className="btn-secondary" aria-expanded={open === server.id} onClick={() => setOpen(open === server.id ? null : server.id)}>{L("Workflows", "Flujos")}</button>
                <button type="button" className="btn-secondary" onClick={() => void test(server.id)}>{L("Test", "Probar")}</button>
                <button type="button" className="icon-btn danger" aria-label={L("Delete", "Eliminar")} onClick={() => void invoke("delete_server", { id: server.id }).then(load).catch((err) => setError(String(err)))}>
                  <Trash2 size={14} />
                </button>
              </div>
            </div>
            {status[server.id] && (
              <p className="mcp-test-result" data-error={status[server.id].startsWith("Error:")} role="status">{status[server.id]}</p>
            )}
            {open === server.id && <ServerWorkflows serverId={server.id} />}
          </li>
        ))}
      </ul>
      {draft && (
        <form className="mcp-add-form" onSubmit={(event) => { event.preventDefault(); void save(); }}>
          <div className="mcp-form-grid">
            {field("name", L("Name", "Nombre"), L("Office server", "Servidor de la oficina"))}
            <label className="field">
              <span>{L("Environment", "Entorno")}</span>
              <select value={draft.environment} onChange={(e) => setDraft({ ...draft, environment: e.target.value as SavedServer["environment"] })}>
                <option value="test">{L("Test", "Pruebas")}</option>
                <option value="production">{L("Production", "Producción")}</option>
              </select>
            </label>
          </div>
          {field("url", L("Address", "Dirección"), "https://loors.empresa.com")}
          {field("token", L("Pairing code (or an access token)", "Código de emparejamiento (o un token)"), "", "password")}
          <p className="mcp-settings-note">{L('On the server, run: loors server enroll --role deploy --name "Your name" (without --role deploy you cannot publish)', 'En el servidor, ejecuta: loors server enroll --role deploy --name "Tu nombre" (sin --role deploy no podrás publicar)')}</p>
          <div className="mcp-form-footer">
            <button type="button" className="btn-secondary" onClick={() => setDraft(null)}>{L("Cancel", "Cancelar")}</button>
            <button type="submit" className="btn-primary" disabled={busy || !draft.name.trim() || !draft.url.trim() || !draft.token.trim()}>
              {busy ? L("Checking…", "Comprobando…") : L("Connect", "Conectar")}
            </button>
          </div>
        </form>
      )}
    </div>
  );
}
