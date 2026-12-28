import { useEffect, useRef, useState } from "react";
import { Trash2 } from "lucide-react";
import { useI18n } from "../i18n";
import { Notice } from "./Notice";
import { serverCall } from "./serverCall";
import { translator } from "../translations/translate.ts";

interface Account {
  id: string;
  preset: string;
  grant: string;
  status: "ready" | "needs_authorization" | "error";
}

interface DeviceAuthorization {
  userCode: string;
  verificationUri: string;
  expiresIn: number;
  interval: number;
}

const EMPTY = { id: "", preset: "ms365", grant: "device_code", service: "mail", tenant: "", clientId: "", clientSecret: "", scope: "", tokenUrl: "", deviceUrl: "", allowedHosts: "" };

/** The accounts a server's steps sign in with. A server has no browser to come back to. */
export function ServerAccounts({ serverId }: { serverId: string }) {
  const { locale } = useI18n();
  const L = translator(locale);
  const [accounts, setAccounts] = useState<Account[] | null>(null);
  const [draft, setDraft] = useState(EMPTY);
  const [code, setCode] = useState<DeviceAuthorization | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Raised when the panel goes away, to stop polling.
  const attempt = useRef(0);
  useEffect(() => () => { attempt.current += 1; }, []);

  const run = async (action?: () => Promise<unknown>) => {
    setError(null);
    try {
      await action?.();
      setAccounts(await serverCall<Account[]>(serverId, "list_connections"));
    } catch (err) {
      setError(String(err));
    }
  };

  const save = () =>
    run(async () => {
      const { allowedHosts, ...connection } = draft;
      await serverCall(serverId, "save_connection", {
        connection: { ...connection, allowedHosts: allowedHosts.split(",").map((h) => h.trim()).filter(Boolean) },
      });
      setDraft(EMPTY);
    });

  const authorize = (id: string) =>
    run(async () => {
      const current = ++attempt.current;
      const started = await serverCall<DeviceAuthorization>(serverId, "authorize_connection_start", { id });
      setCode(started);
      let wait = started.interval;
      const deadline = Date.now() + started.expiresIn * 1000;
      try {
        while (Date.now() < deadline) {
          await new Promise((resolve) => setTimeout(resolve, wait * 1000));
          if (attempt.current !== current) return;
          const poll = await serverCall<"authorized" | { pending: { interval: number } }>(serverId, "authorize_connection_poll", { id });
          if (poll === "authorized") return;
          wait = poll.pending.interval;
        }
        throw new Error(L("The code expired. Start again."));
      } finally {
        setCode(null);
      }
    });

  const set = (key: keyof typeof EMPTY, value: string) => setDraft((d) => ({ ...d, [key]: value }));
  const field = (key: keyof typeof EMPTY, label: string, placeholder = "") => (
    <label className="field">
      <span>{label}</span>
      <input type="text" placeholder={placeholder} value={draft[key]} onChange={(e) => set(key, e.target.value)} />
    </label>
  );
  const custom = draft.preset === "";

  return (
    <details className="server-secrets" onToggle={(e) => { if (e.currentTarget.open) void run(); }}>
      <summary>{L("Accounts")}</summary>
      {error && <Notice className="mcp-settings-error">{error}</Notice>}
      {code && (
        <p className="mcp-settings-note" role="status">
          {L("Open##step")} <code>{code.verificationUri}</code> {L("and type the code")} <strong>{code.userCode}</strong>
        </p>
      )}
      <ul>
        {accounts?.map((account) => (
          <li key={account.id}>
            <span>
              <code>{account.id}</code> · {account.status === "ready" ? L("ready") : L("sign in needed")}
            </span>
            <span>
              {account.grant === "device_code" && (
                <button type="button" className="btn-secondary" disabled={code !== null} onClick={() => void authorize(account.id)}>
                  {L("Authorize")}
                </button>
              )}
              <button type="button" className="icon-btn danger" aria-label={L("Delete")} title={L("Delete")} onClick={() => void run(() => serverCall(serverId, "delete_connection", { id: account.id }))}>
                <Trash2 size={14} />
              </button>
            </span>
          </li>
        ))}
      </ul>
      {accounts?.length === 0 && <p className="mcp-settings-note">{L("This server has no accounts yet.")}</p>}
      <form className="mcp-add-form" onSubmit={(e) => { e.preventDefault(); void save(); }}>
        <div className="mcp-form-grid">
          {field("id", L("Name (a-z, 0-9, -)"), "ms365-mail")}
          <label className="field">
            <span>{L("Provider")}</span>
            <select value={draft.preset} onChange={(e) => setDraft({ ...draft, preset: e.target.value, service: e.target.value ? draft.service : "" })}>
              <option value="ms365">Microsoft 365</option>
              <option value="">{L("Other (OAuth)")}</option>
            </select>
          </label>
        </div>
        <div className="mcp-form-grid">
          <label className="field">
            <span>{L("How to sign in")}</span>
            <select value={draft.grant} onChange={(e) => setDraft({ ...draft, grant: e.target.value, service: e.target.value === "device_code" ? draft.service : "" })}>
              <option value="device_code">{L("With a code")}</option>
              <option value="client_credentials">{L("As the application")}</option>
            </select>
          </label>
          {!custom && draft.grant === "device_code" && (
            <label className="field">
              <span>{L("Use it for")}</span>
              <select value={draft.service} onChange={(e) => set("service", e.target.value)}>
                <option value="mail">{L("Mail (read and send)")}</option>
                <option value="">{L("Files and data (web APIs)")}</option>
              </select>
            </label>
          )}
        </div>
        {field("clientId", L("Application (client) ID"))}
        {draft.grant === "client_credentials" && field("clientSecret", L("Client secret (save it under Secrets first)"), "${secret:client-secret}")}
        {!custom && field("tenant", "Tenant", "contoso.onmicrosoft.com")}
        {custom && field("tokenUrl", "Token URL", "https://…")}
        {custom && draft.grant === "device_code" && field("deviceUrl", L("Device code URL"), "https://…")}
        {custom && field("allowedHosts", L("Hosts the token may go to"), "api.example.com")}
        {custom && field("scope", L("Permissions (scope)"))}
        <div className="mcp-form-footer">
          <button type="submit" className="btn-secondary" disabled={!draft.id.trim() || !draft.clientId.trim()}>{L("Add account")}</button>
        </div>
      </form>
    </details>
  );
}
