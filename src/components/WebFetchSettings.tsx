import { useEffect, useState } from "react";
import { invoke } from "../lib/bridge";
import { useI18n } from "../i18n";

type Settings = { userAgent: string; headers: string };

const BUILT_IN_AGENT = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

export function WebFetchSettings({ onNotice }: { onNotice: (message: string) => void }) {
  const { locale } = useI18n();
  const es = locale === "es";
  const [saved, setSaved] = useState<Settings | null>(null);
  const [draft, setDraft] = useState<Settings>({ userAgent: "", headers: "" });
  const [busy, setBusy] = useState(false);

  const [loadFailed, setLoadFailed] = useState(false);

  useEffect(() => {
    invoke<Settings>("get_web_fetch_settings")
      .then((value) => { setSaved(value); setDraft(value); })
      .catch(() => setLoadFailed(true));
  }, []);

  if (loadFailed) return <p role="alert">{es ? "No se pudieron cargar los ajustes de lectura web." : "Could not load web fetch settings."}</p>;
  if (saved === null) return null;
  const dirty = draft.userAgent !== saved.userAgent || draft.headers !== saved.headers;

  const save = async (next: Settings) => {
    setBusy(true);
    try {
      await invoke("set_web_fetch_settings", { settings: next });
      setSaved(next);
      setDraft(next);
      onNotice(es ? "Ajustes de lectura web guardados." : "Web fetch settings saved.");
    } catch (err) {
      onNotice(String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="settings-group settings-preference-row web-fetch-settings">
      <div className="settings-group-title">{es ? "Lectura de páginas web del agente" : "Agent web page requests"}</div>
      <small className="context-hint">
        {es
          ? "Identidad que usa la herramienta de lectura de URLs. Algunos sitios devuelven 403 a clientes automáticos. Se aplica a la siguiente petición."
          : "Identity used by the URL-reading tool. Some sites return 403 to automated clients. Applies to the next request."}
      </small>
      <label>
        <span>User-Agent</span>
        <input
          type="text"
          value={draft.userAgent}
          placeholder={BUILT_IN_AGENT}
          maxLength={512}
          spellCheck={false}
          disabled={busy}
          onChange={(event) => setDraft({ ...draft, userAgent: event.currentTarget.value })}
        />
      </label>
      <label>
        <span>{es ? "Cabeceras para todos los sitios (Accept y Accept-Language, una por línea)" : "Headers for all sites (Accept and Accept-Language, one per line)"}</span>
        <textarea
          rows={3}
          value={draft.headers}
          placeholder={"Accept-Language: es"}
          maxLength={8192}
          spellCheck={false}
          disabled={busy}
          onChange={(event) => setDraft({ ...draft, headers: event.currentTarget.value })}
        />
      </label>
      <div className="web-fetch-actions">
        <button type="button" className="btn-secondary btn-xs" disabled={busy || (!saved.userAgent && !saved.headers && !dirty)}
          onClick={() => void save({ userAgent: "", headers: "" })}>
          {es ? "Restaurar valores" : "Reset to defaults"}
        </button>
        <button type="button" className="btn-secondary btn-xs" disabled={busy || !dirty} onClick={() => void save(draft)}>
          {es ? "Guardar" : "Save"}
        </button>
      </div>
    </div>
  );
}
