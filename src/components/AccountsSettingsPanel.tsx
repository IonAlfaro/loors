/** Settings: connected accounts and their sign-in. */

import { useCallback, useEffect, useRef, useState } from "react";
import { KeyRound, Plus, Trash2 } from "lucide-react";
import { invoke } from "../lib/bridge";
import { useI18n } from "../i18n";
import { Notice } from "./Notice";
import { translator } from "../translations/translate.ts";

interface Account {
  id: string;
  preset: string;
  grant: string;
  service: string;
  account: string;
  tenant: string;
  clientId: string;
  scope: string;
  status: "ready" | "needs_authorization" | "error";
}

interface DeviceAuthorization {
  userCode: string;
  verificationUri: string;
  expiresIn: number;
  interval: number;
}

const EMPTY = { id: "", preset: "ms365", grant: "authorization_code", service: "mail", tenant: "", clientId: "", clientSecret: "", scope: "" };

export function AccountsSettingsPanel({ onNotice }: { onNotice?: (msg: string) => void }) {
  const { locale } = useI18n();
  const L = translator(locale);
  const [accounts, setAccounts] = useState<Account[]>([]);
  const [draft, setDraft] = useState<typeof EMPTY | null>(null);
  const [code, setCode] = useState<({ id: string } & DeviceAuthorization) | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Raised when the panel closes or another authorization starts, to stop the older polling.
  const attempt = useRef(0);

  const load = useCallback(
    () => invoke<Account[]>("list_connections").then(setAccounts).catch((err) => setError(String(err))),
    [],
  );
  useEffect(() => {
    void load();
    return () => { attempt.current += 1; };
  }, [load]);

  const run = async (action: () => Promise<unknown>) => {
    setError(null);
    try {
      await action();
    } catch (err) {
      setError(String(err));
    }
  };

  const save = () =>
    run(async () => {
      await invoke("save_connection", { connection: draft });
      setDraft(null);
      await load();
    });

  const [busy, setBusy] = useState<string | null>(null);
  const [tested, setTested] = useState<Record<string, string>>({});
  const signIn = (id: string) =>
    run(async () => {
      setBusy(id);
      try {
        const address = await invoke<string>("sign_in_connection", { id });
        onNotice?.(address ? L("Signed in as {address}", { address }) : L("Signed in"));
      } finally {
        setBusy(null);
        await load();
      }
    });
  const test = (id: string) =>
    run(async () => {
      setTested(({ [id]: _, ...rest }) => rest);
      try {
        await invoke("test_connection", { id });
        setTested((all) => ({ ...all, [id]: L("Works") }));
      } catch (err) {
        setTested((all) => ({ ...all, [id]: `Error: ${String(err)}` }));
      }
    });

  const authorize = (id: string) =>
    run(async () => {
      const current = ++attempt.current;
      const started = await invoke<DeviceAuthorization>("authorize_connection_start", { id });
      setCode({ id, ...started });
      let wait = started.interval;
      const deadline = Date.now() + started.expiresIn * 1000;
      try {
        while (Date.now() < deadline) {
          await new Promise((resolve) => setTimeout(resolve, wait * 1000));
          if (attempt.current !== current) return;
          // The engine answers "authorized" or { pending: { interval } }.
          const poll = await invoke<"authorized" | { pending: { interval: number } }>("authorize_connection_poll", { id });
          if (poll === "authorized") {
            onNotice?.(L("Account authorized"));
            await load();
            return;
          }
          wait = poll.pending.interval;
        }
        throw new Error(L("The code expired. Start again."));
      } finally {
        if (attempt.current === current) setCode(null);
      }
    });

  const field = (key: keyof typeof EMPTY, label: string, placeholder = "") => (
    <label className="field">
      <span>{label}</span>
      <input type="text" placeholder={placeholder} value={draft?.[key] ?? ""} onChange={(e) => draft && setDraft({ ...draft, [key]: e.target.value })} />
    </label>
  );

  return (
    <div className="mcp-settings">
      <div className="mcp-list-head">
        <p className="mcp-settings-note">{L("Accounts that workflow steps sign in with. A step names the account; it never sees its token.")}</p>
        {!draft && (
          <button type="button" className="btn-primary" onClick={() => setDraft(EMPTY)}>
            <Plus size={14} /> {L("Add account")}
          </button>
        )}
      </div>
      {error && <Notice className="mcp-settings-error">{error}</Notice>}
      {code && (
        <p className="mcp-settings-note" role="status">
          {L("Open##step")} <code>{code.verificationUri}</code> {L("and type the code")} <strong>{code.userCode}</strong>
        </p>
      )}
      <ul className="mcp-server-list">
        {accounts.map((account) => (
          <li key={account.id}>
            <div className="mcp-server-row">
              <span className="mcp-server-icon"><KeyRound size={16} /></span>
              <div className="mcp-server-meta">
                <strong className="truncate-text">{account.id}</strong>
                <code className="truncate-text">
                  {account.preset || "OAuth"}
                  {account.service === "mail" ? ` · ${L("mail")}` : ""}
                  {account.account ? ` · ${account.account}` : ""} · {account.status === "ready" ? L("ready") : L("sign in needed")}
                </code>
              </div>
              <div className="mcp-server-actions">
                {account.grant === "authorization_code" && (
                  busy === account.id ? (
                    <button type="button" className="btn-secondary" onClick={() => void invoke("cancel_sign_in")}>
                      {L("Cancel sign-in")}
                    </button>
                  ) : (
                    <button type="button" className="btn-primary" disabled={busy !== null} onClick={() => void signIn(account.id)}>
                      {account.preset === "google" ? L("Sign in with Google") : account.preset === "ms365" ? L("Sign in with Microsoft") : L("Sign in")}
                    </button>
                  )
                )}
                {account.status === "ready" && (
                  <button type="button" className="btn-secondary" onClick={() => void test(account.id)}>
                    {L("Test")}
                  </button>
                )}
                {account.grant === "device_code" && (
                  <button type="button" className="btn-secondary" disabled={code !== null} onClick={() => void authorize(account.id)}>
                    {account.status === "ready" ? L("Authorize again") : L("Authorize")}
                  </button>
                )}
                <button type="button" className="icon-btn danger" aria-label={L("Delete")} onClick={() => void run(async () => { await invoke("delete_connection", { id: account.id }); await load(); })}>
                  <Trash2 size={14} />
                </button>
              </div>
            </div>
            {tested[account.id] && (
              <p className="mcp-test-result" data-error={tested[account.id].startsWith("Error:")} role="status">{tested[account.id]}</p>
            )}
          </li>
        ))}
      </ul>
      {draft && (
        <form className="mcp-add-form" onSubmit={(event) => { event.preventDefault(); void save(); }}>
          <div className="mcp-form-grid">
            {field("id", L("Name (a-z, 0-9, -)"), "ms365-mail")}
            <label className="field">
              <span>{L("Provider")}</span>
              <select value={draft.preset} onChange={(e) => setDraft({ ...draft, preset: e.target.value })}>
                <option value="ms365">Microsoft 365</option>
                <option value="google">Google</option>
              </select>
            </label>
          </div>
          <div className="mcp-form-grid">
            <label className="field">
              <span>{L("Use it for")}</span>
              <select value={draft.service} onChange={(e) => setDraft({ ...draft, service: e.target.value })}>
                <option value="mail">{L("Mail (read and send)")}</option>
                <option value="api">{L("Files and data (web APIs)")}</option>
              </select>
            </label>
            <label className="field">
              <span>{L("How to sign in")}</span>
              <select value={draft.grant} onChange={(e) => setDraft({ ...draft, grant: e.target.value })}>
                <option value="authorization_code">{L("In the browser (recommended)")}</option>
                <option value="device_code">{L("With a code, on another device")}</option>
              </select>
            </label>
          </div>
          {field("clientId", L("Application (client) ID"))}
          {draft.preset === "ms365" && field("tenant", L("Tenant (optional)"), "organizations")}
          {field("scope", L("Permissions (scope)"), L("Empty = what the choice above needs"))}
          {field("clientSecret", L("Client secret (Google asks for one; save it below first)"), "${secret:google-client}")}
          <p className="mcp-settings-note">{draft.preset === "ms365"
            ? L("In Azure, register the app as \"Mobile and desktop\" with the redirect address http://localhost.")
            : L("In Google Cloud, create an OAuth client of type \"Desktop app\".")}</p>
          <div className="mcp-form-footer">
            <button type="button" className="btn-secondary" onClick={() => setDraft(null)}>{L("Cancel")}</button>
            <button type="submit" className="btn-primary" disabled={!draft.id.trim() || !draft.clientId.trim()}>{L("Save")}</button>
          </div>
        </form>
      )}
      <SecretsList />
    </div>
  );
}

/** Named secrets. Values go to the system credential store and are never read back. */
function SecretsList() {
  const { locale } = useI18n();
  const L = translator(locale);
  const [names, setNames] = useState<string[]>([]);
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);

  const change = async (action?: () => Promise<unknown>) => {
    setError(null);
    try {
      await action?.();
      setNames(await invoke<string[]>("list_secrets"));
    } catch (err) {
      setError(String(err));
    }
  };
  useEffect(() => { void change(); }, []);

  return (
    <>
      <p className="mcp-settings-note">{L("Passwords and keys. In a node's setting, write ${secret:name} instead of the value.")}</p>
      {error && <Notice className="mcp-settings-error">{error}</Notice>}
      <ul className="mcp-server-list">
        {names.map((item) => (
          <li key={item}>
            <div className="mcp-server-row">
              <span className="mcp-server-icon"><KeyRound size={16} /></span>
              <div className="mcp-server-meta">
                <strong className="truncate-text">{item}</strong>
                <code className="truncate-text">{"${secret:"}{item}{"}"}</code>
              </div>
              <div className="mcp-server-actions">
                <button type="button" className="icon-btn danger" aria-label={L("Delete")} onClick={() => void change(() => invoke("delete_secret", { name: item }))}>
                  <Trash2 size={14} />
                </button>
              </div>
            </div>
          </li>
        ))}
      </ul>
      <form
        className="mcp-add-form"
        onSubmit={(event) => {
          event.preventDefault();
          void change(async () => {
            await invoke("set_secret", { name: name.trim(), value });
            setName("");
            setValue("");
          });
        }}
      >
        <div className="mcp-form-grid">
          <label className="field">
            <span>{L("Name")}</span>
            <input type="text" placeholder="smtp-password" value={name} onChange={(e) => setName(e.target.value)} />
          </label>
          <label className="field">
            <span>{L("Value (replaces the current one)")}</span>
            <input type="password" autoComplete="new-password" value={value} onChange={(e) => setValue(e.target.value)} />
          </label>
        </div>
        <div className="mcp-form-footer">
          <button type="submit" className="btn-primary" disabled={!name.trim() || !value}>{L("Save secret")}</button>
        </div>
      </form>
    </>
  );
}
