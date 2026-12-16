import { useState } from "react";
import { Trash2 } from "lucide-react";
import { useI18n } from "../i18n";
import { serverCall } from "./serverCall";

/** The secrets a server's workflows name with `${secret:…}`. Values go in and never come back. */
export function ServerSecrets({ serverId }: { serverId: string }) {
  const { locale } = useI18n();
  const L = (en: string, es: string) => (locale === "es" ? es : en);
  const [names, setNames] = useState<string[] | null>(null);
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const run = async (command?: string, args?: object) => {
    setBusy(true);
    setError(null);
    try {
      if (command) await serverCall(serverId, command, args);
      setNames(await serverCall<string[]>(serverId, "list_secrets"));
      if (command === "set_secret") { setName(""); setValue(""); }
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <details className="server-secrets" onToggle={(e) => { if (e.currentTarget.open) void run(); }}>
      <summary>{L("Secrets", "Secretos")}</summary>
      {error && <p className="mcp-settings-error">{error}</p>}
      <ul>
        {names?.map((item) => (
          <li key={item}>
            <code>{`\${secret:${item}}`}</code>
            <button type="button" className="icon-btn danger" disabled={busy} aria-label={L("Delete", "Eliminar")} title={L("Delete", "Eliminar")} onClick={() => void run("delete_secret", { name: item })}>
              <Trash2 size={14} />
            </button>
          </li>
        ))}
      </ul>
      {names?.length === 0 && <p className="mcp-settings-note">{L("This server has no secrets yet.", "Este servidor todavía no tiene secretos.")}</p>}
      <form className="server-secret-form" onSubmit={(e) => { e.preventDefault(); void run("set_secret", { name: name.trim(), value }); }}>
        <input aria-label={L("Name", "Nombre")} placeholder={L("Name, e.g. erp-token", "Nombre, p. ej. erp-token")} autoComplete="off" value={name} onChange={(e) => setName(e.target.value)} />
        <input aria-label={L("Value", "Valor")} placeholder={L("Value", "Valor")} type="password" autoComplete="new-password" value={value} onChange={(e) => setValue(e.target.value)} />
        <button type="submit" className="btn-secondary" disabled={busy || !name.trim() || !value}>{L("Save", "Guardar")}</button>
      </form>
    </details>
  );
}
