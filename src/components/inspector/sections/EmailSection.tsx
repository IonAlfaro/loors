

import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function EmailSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, fieldWarning, node } = ctx;
          const action = String(cfg.action ?? "send");
          return (
            <>
              <label className="field">
                <span>{L("Email action", "Acción de correo")}</span>
                <select
                  value={action}
                  onChange={(e) => updateNodeConfig(node.id, { action: e.target.value })}
                >
                  <option value="fetch">{L("Fetch incoming emails + attachments (IMAP)", "Leer correos + adjuntos (IMAP)")}</option>
                  <option value="send">{L("Send email (SMTP)", "Enviar correo (SMTP)")}</option>
                  <option value="draft">{L("Save draft (IMAP Drafts / .eml)", "Guardar borrador (IMAP Drafts / .eml)")}</option>
                </select>
              </label>

              {(action === "fetch" || action === "draft") && (
                <>
                  <div style={{ display: "grid", gridTemplateColumns: "2fr 1fr", gap: 8 }}>
                    <label className="field">
                      <span>{action === "draft" ? L("IMAP Host (optional if .eml only)", "Servidor IMAP (opcional si solo .eml)") : L("IMAP Host", "Servidor IMAP")}</span>
                      <input
                        type="text"
                        placeholder="imap.gmail.com"
                        value={String(cfg.imapHost ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { imapHost: e.target.value })}
                      />
                      {fieldWarning("imapHost", "Enter IMAP host or .eml path.")}
                    </label>
                    <label className="field">
                      <span>{L("Port", "Puerto")}</span>
                      <input
                        type="number"
                        min={1}
                        max={65535}
                        value={Number(cfg.imapPort ?? 993)}
                        onChange={(e) => updateNodeConfig(node.id, { imapPort: Number(e.target.value) })}
                      />
                    </label>
                  </div>
                  <div className="u-grid-2">
                    <label className="field">
                      <span>{L("IMAP User", "Usuario IMAP")}</span>
                      <input
                        type="text"
                        placeholder="buzon@empresa.com"
                        value={String(cfg.imapUser ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { imapUser: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("IMAP Password", "Contraseña IMAP")}</span>
                      <input
                        type="password"
                        placeholder="${IMAP_PASSWORD}"
                        value={String(cfg.imapPassword ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { imapPassword: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("OAuth connection (replaces the password)", "Conexión OAuth (sustituye a la contraseña)")}</span>
                      <input
                        type="text"
                        placeholder="ms365-mail"
                        list="loors-accounts"
                        value={String(cfg.connection ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { connection: e.target.value })}
                      />
                    </label>
                  </div>
                  <label className="check-inline">
                    <input
                      type="checkbox"
                      checked={cfg.imapTls !== false}
                      onChange={(e) => updateNodeConfig(node.id, { imapTls: e.target.checked })}
                    />
                    <span>{L("Use IMAP TLS", "Usar TLS en IMAP")}</span>
                  </label>
                </>
              )}

              {action === "fetch" && (
                <>
                  <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr 1fr", gap: 8 }}>
                    <label className="field">
                      <span>{L("Mailbox", "Carpeta")}</span>
                      <input
                        type="text"
                        value={String(cfg.mailbox ?? "INBOX")}
                        onChange={(e) => updateNodeConfig(node.id, { mailbox: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("Search", "Filtro")}</span>
                      <input
                        type="text"
                        value={String(cfg.searchQuery ?? "UNSEEN")}
                        onChange={(e) => updateNodeConfig(node.id, { searchQuery: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("Max", "Máx.")}</span>
                      <input
                        type="number"
                        min={1}
                        max={50}
                        value={Number(cfg.maxMessages ?? 10)}
                        onChange={(e) => updateNodeConfig(node.id, { maxMessages: Math.max(1, Number(e.target.value)) })}
                      />
                    </label>
                  </div>
                  <label className="check-inline">
                    <input
                      type="checkbox"
                      checked={cfg.markSeen === true}
                      onChange={(e) => updateNodeConfig(node.id, { markSeen: e.target.checked })}
                    />
                    <span>{L("Mark fetched emails as read", "Marcar correos leídos como vistos")}</span>
                  </label>
                  <div className="hw-note">
                    {L(
                      "Saves attachments to .loors/email/ and exposes JSON messages in {{email_output}} plus {{email_from}}, {{email_subject}}, {{email_message_id}}, {{email_attachments}}.",
                      "Guarda adjuntos en .loors/email/ y expone los mensajes JSON en {{email_output}}, además de {{email_from}}, {{email_subject}}, {{email_message_id}} y {{email_attachments}}."
                    )}
                  </div>
                </>
              )}

              {action === "send" && (
                <>
                  <div style={{ display: "grid", gridTemplateColumns: "2fr 1fr", gap: 8 }}>
                    <label className="field">
                      <span>{L("SMTP Host", "Servidor SMTP")}</span>
                      <input
                        type="text"
                        placeholder="smtp.gmail.com"
                        value={String(cfg.smtpHost ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { smtpHost: e.target.value })}
                      />
                      {fieldWarning("smtpHost", "Enter the SMTP server host.")}
                    </label>
                    <label className="field">
                      <span>{L("Port", "Puerto")}</span>
                      <input
                        type="number"
                        min={1}
                        max={65535}
                        value={Number(cfg.smtpPort ?? 587)}
                        onChange={(e) => updateNodeConfig(node.id, { smtpPort: Number(e.target.value) })}
                      />
                    </label>
                  </div>
                  <label className="field">
                    <span>{L("SMTP TLS Mode", "Modo TLS SMTP")}</span>
                    <select
                      value={String(cfg.smtpTlsMode ?? "starttls")}
                      onChange={(e) => updateNodeConfig(node.id, { smtpTlsMode: e.target.value })}
                    >
                      <option value="starttls">STARTTLS (puerto 587)</option>
                      <option value="implicit">TLS implícito (puerto 465)</option>
                      <option value="none">{L("Plain (localhost only)", "Sin TLS (solo localhost)")}</option>
                    </select>
                  </label>
                  <div className="u-grid-2">
                    <label className="field">
                      <span>{L("SMTP User", "Usuario SMTP")}</span>
                      <input
                        type="text"
                        placeholder="rrhh@empresa.com"
                        value={String(cfg.smtpUser ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { smtpUser: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("SMTP Password", "Contraseña SMTP")}</span>
                      <input
                        type="password"
                        placeholder="${SMTP_PASSWORD}"
                        value={String(cfg.smtpPassword ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { smtpPassword: e.target.value })}
                      />
                    </label>
                  </div>
                </>
              )}

              {action === "draft" && (
                <div className="u-grid-2">
                  <label className="field">
                    <span>{L("IMAP Drafts Folder", "Carpeta Drafts IMAP")}</span>
                    <input
                      type="text"
                      placeholder="Drafts"
                      value={String(cfg.draftsMailbox ?? "Drafts")}
                      onChange={(e) => updateNodeConfig(node.id, { draftsMailbox: e.target.value })}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Local .eml backup path", "Ruta .eml local (opcional)")}</span>
                    <input
                      type="text"
                      placeholder=".loors/drafts/draft-{{run_id}}.eml"
                      value={String(cfg.emlPath ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { emlPath: e.target.value })}
                    />
                  </label>
                </div>
              )}

              {(action === "send" || action === "draft") && (
                <>
                  <div className="u-grid-2">
                    <label className="field">
                      <span>{L("From", "Remitente (From)")}</span>
                      <input
                        type="text"
                        placeholder="soporte@empresa.com"
                        value={String(cfg.from ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { from: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("To (comma-separated)", "Para (To, comas)")}</span>
                      <input
                        type="text"
                        placeholder="{{email_from}}"
                        value={String(cfg.to ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { to: e.target.value })}
                      />
                      {fieldWarning("emailTo", "Enter at least one recipient.")}
                    </label>
                  </div>
                  <div className="u-grid-2">
                    <label className="field">
                      <span>{L("Subject", "Asunto")}</span>
                      <input
                        type="text"
                        placeholder="Re: {{email_subject}}"
                        value={String(cfg.subject ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { subject: e.target.value })}
                      />
                    </label>
                    <label className="field">
                      <span>{L("In-Reply-To (optional)", "In-Reply-To (hilo, opcional)")}</span>
                      <input
                        type="text"
                        placeholder="{{email_message_id}}"
                        value={String(cfg.inReplyTo ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { inReplyTo: e.target.value })}
                      />
                    </label>
                  </div>
                  <label className="field">
                    <span>{L("Body template", "Cuerpo del mensaje")}</span>
                    <textarea
                      rows={4}
                      value={String(cfg.bodyTemplate ?? "{{agent_output}}")}
                      onChange={(e) => updateNodeConfig(node.id, { bodyTemplate: e.target.value })}
                    />
                    <VarInserter
                      onInsert={(v) =>
                        updateNodeConfig(node.id, {
                          bodyTemplate: `${String(cfg.bodyTemplate ?? "")}${v}`,
                        })
                      }
                    />
                  </label>
                  <label className="field">
                    <span>{L("Attachments (paths or JSON array, optional)", "Adjuntos (rutas o array JSON, opcional)")}</span>
                    <input
                      type="text"
                      placeholder="{{node:pdf}}"
                      value={String(cfg.attachmentsTemplate ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { attachmentsTemplate: e.target.value })}
                    />
                  </label>
                  <label className="check-inline">
                    <input
                      type="checkbox"
                      checked={cfg.html === true}
                      onChange={(e) => updateNodeConfig(node.id, { html: e.target.checked })}
                    />
                    <span>{L("Send as HTML", "Enviar como HTML")}</span>
                  </label>
                </>
              )}
            </>
          );
}
