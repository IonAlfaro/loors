import { useCallback, useEffect, useRef, useState } from "react";
import { Copy, KeyRound, LockKeyhole, Plus, Trash2 } from "lucide-react";
import { invoke } from "../lib/bridge";
import { useI18n } from "../i18n";
import { translator } from "../translations/translate.ts";
import { Notice } from "./Notice";
import { serverCall } from "./serverCall";

/** Named secrets. Values go to the credential store and are never read back. */
export function SecretsManager({ serverId, showTitle = true }: { serverId?: string; showTitle?: boolean }) {
  const { locale } = useI18n();
  const L = translator(locale);
  const [names, setNames] = useState<string[]>([]);
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [editing, setEditing] = useState<string | null>(null);
  const [editValue, setEditValue] = useState("");
  const [copied, setCopied] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [adding, setAdding] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const copiedTimer = useRef<number | null>(null);

  const call = useCallback(async (command: string, args: Record<string, unknown> = {}) => {
    if (serverId) await serverCall(serverId, command, args);
    else await invoke(command, args);
  }, [serverId]);

  const refresh = useCallback(async () => {
    const result = serverId
      ? await serverCall<string[]>(serverId, "list_secrets")
      : await invoke<string[]>("list_secrets");
    setNames(result);
    setLoaded(true);
  }, [serverId]);

  useEffect(() => {
    void refresh().catch((err) => setError(String(err)));
  }, [refresh]);

  useEffect(() => () => {
    if (copiedTimer.current !== null) window.clearTimeout(copiedTimer.current);
  }, []);

  const run = async (action: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
      await refresh();
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  const save = () => run(async () => {
    // Creating with an existing name is refused by the backend; replacement is a separate action.
    await call("set_secret", { name: name.trim(), value, overwrite: false });
    setName("");
    setValue("");
    setAdding(false);
  });

  const replace = (item: string) => run(async () => {
    await call("set_secret", { name: item, value: editValue, overwrite: true });
    setEditing(null);
    setEditValue("");
  });

  const copyReference = async (item: string) => {
    try {
      await navigator.clipboard.writeText(`\${secret:${item}}`);
      setCopied(item);
      if (copiedTimer.current !== null) window.clearTimeout(copiedTimer.current);
      copiedTimer.current = window.setTimeout(() => setCopied(null), 1400);
    } catch (err) {
      setError(String(err));
    }
  };

  return (
    <section className="secrets-manager" aria-label={L("Secrets")}>
      <header className="secrets-header">
        <span className="secrets-heading-icon" aria-hidden="true"><LockKeyhole size={19} /></span>
        <div className="secrets-heading">
          {showTitle ? <h3>{L("Secrets")}</h3> : <h4>{L("Secrets")}</h4>}
          <p>{L("Values stay hidden after saving.")}</p>
        </div>
        {!adding && <button
          type="button"
          className="btn-secondary secrets-add-button"
          aria-expanded={adding}
          disabled={busy}
          onClick={() => {
            setAdding(!adding);
            setName("");
            setValue("");
            setError(null);
          }}
        >
          <Plus size={15} /> {L("Add secret")}
        </button>}
      </header>
      {error && <Notice className="mcp-settings-error">{error}</Notice>}
      {names.length > 0 && (
        <ul className="mcp-server-list secrets-list">
          {names.map((item) => {
            const reference = `\${secret:${item}}`;
            return (
              <li key={item}>
                <div className="mcp-server-row">
                  <span className="mcp-server-icon"><KeyRound size={16} /></span>
                  <div className="mcp-server-meta">
                    <strong className="truncate-text">{item}</strong>
                    <code className="truncate-text">{reference}</code>
                  </div>
                  <div className="mcp-server-actions">
                    <button
                      type="button"
                      className="btn-secondary"
                      aria-label={L("Copy reference")}
                      title={L("Copy reference")}
                      disabled={busy}
                      onClick={() => void copyReference(item)}
                    >
                      <Copy size={14} /> {copied === item ? L("Copied") : L("Copy reference")}
                    </button>
                    <button
                      type="button"
                      className="btn-secondary"
                      aria-expanded={editing === item}
                      disabled={busy}
                      onClick={() => {
                        setEditing(editing === item ? null : item);
                        setEditValue("");
                        setError(null);
                      }}
                    >
                      {L("Change value")}
                    </button>
                    <button
                      type="button"
                      className="icon-btn danger"
                      aria-label={L("Delete")}
                      title={L("Delete")}
                      disabled={busy}
                      onClick={() => void run(async () => {
                        await call("delete_secret", { name: item });
                        if (editing === item) setEditing(null);
                      })}
                    >
                      <Trash2 size={14} />
                    </button>
                  </div>
                </div>
                {editing === item && (
                  <form
                    className="mcp-add-form secret-change-form"
                    onSubmit={(event) => {
                      event.preventDefault();
                      void replace(item);
                    }}
                  >
                    <p className="mcp-settings-note">
                      {L("This replaces the current value of {name}.", { name: item })}
                    </p>
                    <label className="field">
                      <span>{L("Value")}</span>
                      <input
                        type="password"
                        autoComplete="new-password"
                        value={editValue}
                        onChange={(event) => setEditValue(event.target.value)}
                      />
                    </label>
                    <div className="mcp-form-footer">
                      <button type="button" className="btn-secondary" disabled={busy} onClick={() => { setEditing(null); setEditValue(""); }}>
                        {L("Cancel")}
                      </button>
                      <button type="submit" className="btn-primary" disabled={busy || !editValue}>
                        {L("Replace value")}
                      </button>
                    </div>
                  </form>
                )}
              </li>
            );
          })}
        </ul>
      )}
      {loaded && names.length === 0 && !adding && (
        <div className="secrets-empty">
          <KeyRound size={17} aria-hidden="true" />
          <span>{L("No secrets saved yet.")}</span>
        </div>
      )}
      {adding && (
      <form
        className="mcp-add-form secrets-create-form"
        onSubmit={(event) => {
          event.preventDefault();
          void save();
        }}
      >
        <div className="secrets-form-title">{L("New secret")}</div>
        <div className="secrets-form-fields">
          <label className="field">
            <span>{L("Secret name")}</span>
            <input type="text" placeholder="smtp-password" autoComplete="off" value={name} onChange={(event) => setName(event.target.value)} />
          </label>
          <label className="field">
            <span>{L("Secret value")}</span>
            <input type="password" placeholder="••••••••••••" autoComplete="new-password" value={value} onChange={(event) => setValue(event.target.value)} />
          </label>
        </div>
        <div className="secrets-form-help">
          {L("Use this name in workflow fields as")} <code>{`\${secret:${name.trim() || "name"}}`}</code>
        </div>
        <div className="mcp-form-footer">
          <button type="button" className="btn-secondary" disabled={busy} onClick={() => { setAdding(false); setName(""); setValue(""); }}>
            {L("Cancel")}
          </button>
          <button type="submit" className="btn-primary" disabled={busy || !name.trim() || !value}>
            {L("Save secret")}
          </button>
        </div>
      </form>
      )}
    </section>
  );
}
