import { CONNECTED_ACCOUNTS_ENABLED } from "../../../../lib/experimentalFeatures";
/** Trigger fields for incoming email: webhook, IMAP or a mailbox API. */

import { RichText } from "../../../RichText";
import type { InspectorCtx } from "../../nodeView";

export function EmailFields({ ctx }: { ctx: InspectorCtx }) {
  const { cfg, L, updateNodeConfig, node, fieldWarning } = ctx;
          const emailMode = String(cfg.emailMode ?? "webhook");
          const emailPort = Number(cfg.emailWebhookPort ?? 14291);
          const emailPollSecs = Number(cfg.emailPollSeconds ?? 60);
  return (
    <>
      <label className="field">
        <span>{L("Email ingestion mode")}</span>
        <select
          value={emailMode}
          onChange={(e) =>
            updateNodeConfig(node.id, { emailMode: e.target.value })
          }
        >
          <option value="webhook">{L("Inbound Webhook (POST /email)")}</option>
          <option value="poll_api">{L("Poll Mailbox HTTPS JSON API")}</option>
          <option value="imap">{L("IMAP Mailbox (native + attachments)")}</option>
        </select>
      </label>

      {emailMode === "imap" ? (
        <>
          <div style={{ display: "grid", gridTemplateColumns: "2fr 1fr", gap: 8 }}>
            <label className="field">
              <span>{L("IMAP Host")}</span>
              <input
                type="text"
                placeholder="imap.gmail.com"
                value={String(cfg.imapHost ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { imapHost: e.target.value })}
              />
              {fieldWarning("imapHost")}
            </label>
            <label className="field">
              <span>{L("Port")}</span>
              <input
                type="number"
                min={1}
                max={65535}
                value={Number(cfg.imapPort ?? 993)}
                onChange={(e) => updateNodeConfig(node.id, { imapPort: Number(e.target.value) })}
              />
            </label>
          </div>
          <label className="check-inline">
            <input
              type="checkbox"
              checked={cfg.imapTls !== false}
              onChange={(e) => updateNodeConfig(node.id, { imapTls: e.target.checked })}
            />
            <span>{L("Use TLS (recommended, port 993)")}</span>
          </label>
          <label className="field">
            <span>{L("IMAP Username / Email")}</span>
            <input
              type="text"
              placeholder={L("complaints@company.com")}
              value={String(cfg.imapUser ?? "")}
              onChange={(e) => updateNodeConfig(node.id, { imapUser: e.target.value })}
            />
            {fieldWarning("imapUser")}
          </label>
          <label className="field">
            <span>{L("IMAP Password / App Password")}</span>
            <input
              type="password"
              placeholder="${IMAP_PASSWORD}"
              value={String(cfg.imapPassword ?? "")}
              onChange={(e) => updateNodeConfig(node.id, { imapPassword: e.target.value })}
            />
            {fieldWarning("imapPassword")}
          </label>
          {(CONNECTED_ACCOUNTS_ENABLED || Boolean(cfg.connection)) && (
            <label className="field">
              <span>{L("OAuth connection (replaces the password)")}</span>
              <input
                type="text"
                placeholder="ms365-mail"
                list="loors-accounts"
                value={String(cfg.connection ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { connection: e.target.value })}
              />
            </label>
          )}
          <div className="u-grid-2">
            <label className="field">
              <span>{L("Mailbox")}</span>
              <input
                type="text"
                placeholder="INBOX"
                value={String(cfg.imapMailbox ?? "INBOX")}
                onChange={(e) => updateNodeConfig(node.id, { imapMailbox: e.target.value })}
              />
            </label>
            <label className="field">
              <span>{L("Poll (sec)")}</span>
              <input
                type="number"
                min={15}
                max={86400}
                value={emailPollSecs}
                onChange={(e) => updateNodeConfig(node.id, { emailPollSeconds: Math.max(15, Number(e.target.value)) })}
              />
            </label>
          </div>
          <label className="check-inline">
            <input
              type="checkbox"
              checked={cfg.imapMarkSeen === true}
              onChange={(e) => updateNodeConfig(node.id, { imapMarkSeen: e.target.checked })}
            />
            <span>{L("Mark fetched emails as read (Seen)")}</span>
          </label>
        </>
      ) : emailMode === "poll_api" ? (
        <>
          <label className="field">
            <span>{L("Mailbox JSON API URL (HTTPS)")}</span>
            <input
              type="text"
              placeholder="https://graph.microsoft.com/v1.0/me/mailFolders/inbox/messages?$filter=isRead eq false"
              value={String(cfg.emailPollUrl ?? "")}
              onChange={(e) =>
                updateNodeConfig(node.id, { emailPollUrl: e.target.value })
              }
            />
            {fieldWarning("emailPollUrl")}
          </label>
          <label className="field">
            <span>{L("Bearer Token (optional)")}</span>
            <input
              type="password"
              placeholder="${EMAIL_API_TOKEN}"
              value={String(cfg.emailPollToken ?? "")}
              onChange={(e) =>
                updateNodeConfig(node.id, { emailPollToken: e.target.value })
              }
            />
          </label>
          <label className="field">
            <span>{L("Poll interval (seconds)")}</span>
            <input
              type="number"
              min={15}
              max={86400}
              value={emailPollSecs}
              onChange={(e) =>
                updateNodeConfig(node.id, {
                  emailPollSeconds: Math.max(15, Number(e.target.value)),
                })
              }
            />
          </label>
        </>
      ) : (
        <>
          <label className="field">
            <span>{L("Local HTTP port (127.0.0.1)")}</span>
            <input
              type="number"
              min={1024}
              max={65535}
              value={emailPort}
              onChange={(e) =>
                updateNodeConfig(node.id, {
                  emailWebhookPort: Number(e.target.value),
                })
              }
            />
          </label>
          <label className="field">
            <span>{L("Bearer Auth Token (min 32 chars)")}</span>
            <input
              type="password"
              placeholder="${LOORS_EMAIL_TOKEN}"
              value={String(cfg.emailAuthToken ?? "")}
              onChange={(e) =>
                updateNodeConfig(node.id, { emailAuthToken: e.target.value })
              }
            />
            {fieldWarning("emailAuthToken")}
          </label>
        </>
      )}

      <label className="field">
        <span>{L("Allowed senders / domains (optional)")}</span>
        <input
          type="text"
          placeholder="@company.com, ops@partner.org"
          value={String(cfg.emailAllowedSenders ?? "")}
          onChange={(e) =>
            updateNodeConfig(node.id, { emailAllowedSenders: e.target.value })
          }
        />
      </label>
      <div className="hw-note">
        {emailMode === "imap" ? L("Checks the configured IMAP mailbox.") : emailMode === "poll_api" ? (
          <RichText text={L("Automatically deduplicates by <code>message_id</code>/<code>id</code> (compatible with Microsoft Graph, Gmail/IMAP-to-JSON bridges, and custom mailbox APIs).")} />
        ) : (
          <>
            Endpoint: <code>POST http://127.0.0.1:{emailPort}/email</code> (JSON <code>from</code>, <code>subject</code>, <code>text</code>/<code>body</code>)
          </>
        )}
      </div>
    </>
  );
}
