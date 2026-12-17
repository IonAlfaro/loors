

import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function NotifySection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
          const channel = String(cfg.channel ?? "telegram");
          return (
            <>
              <label className="field">
                <span>{L("Send when the workflow fails", "Enviar cuando el flujo falle")}</span>
                <input
                  type="checkbox"
                  checked={cfg.onFailure === true}
                  onChange={(e) => updateNodeConfig(node.id, { onFailure: e.target.checked })}
                />
                <small>{L("Leave this node unconnected. The message can use {{workflow_name}}, {{failed_step}}, {{error}} and {{run_id}}.", "Deja este nodo sin conectar. El mensaje admite {{workflow_name}}, {{failed_step}}, {{error}} y {{run_id}}.")}</small>
              </label>
              <label className="field">
                <span>{L("Delivery channel", "Canal de envío")}</span>
                <select
                  value={channel}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { channel: e.target.value })
                  }
                >
                  <option value="email">{L("Email (SMTP)", "Correo (SMTP)")}</option>
                  <option value="telegram">Telegram Bot</option>
                  <option value="teams">Microsoft Teams</option>
                  <option value="slack">Slack</option>
                  <option value="discord">Discord Webhook</option>
                  <option value="webhook">Webhook HTTP (JSON POST)</option>
                </select>
              </label>

              {channel === "email" ? (
                <>
                  {([
                    ["to", L("To", "Para"), "responsable@empresa.com", "text"],
                    ["subject", L("Subject", "Asunto"), L("Empty = Loors: workflow name", "Vacío = Loors: nombre del flujo"), "text"],
                    ["smtpHost", L("SMTP server", "Servidor SMTP"), "smtp.empresa.com", "text"],
                    ["smtpPort", L("Port", "Puerto"), "587", "number"],
                    ["smtpUser", L("User", "Usuario"), "avisos@empresa.com", "text"],
                    ["smtpPassword", L("Password", "Contraseña"), "${SMTP_PASSWORD}", "password"],
                    ["from", L("From", "Remitente"), L("Empty = the user", "Vacío = el usuario"), "text"],
                    ["connection", L("OAuth connection (replaces the password)", "Conexión OAuth (sustituye a la contraseña)"), "ms365-mail", "text"],
                  ] as const).map(([key, label, placeholder, type]) => (
                    <label className="field" key={key}>
                      <span>{label}</span>
                      <input
                        type={type}
                        list={key === "connection" ? "loors-accounts" : undefined}
                        placeholder={placeholder}
                        value={String(cfg[key] ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { [key]: type === "number" && e.target.value ? Number(e.target.value) : e.target.value })}
                      />
                    </label>
                  ))}
                </>
              ) : channel === "slack" ? (
                <>
                  <label className="field">
                    <span>{L("Bot token (xoxb-…)", "Token del bot (xoxb-…)")}</span>
                    <input
                      type="password"
                      placeholder={L("Empty = inherit from the Slack Trigger or ${SLACK_BOT_TOKEN}", "Vacío = heredar del Trigger de Slack o ${SLACK_BOT_TOKEN}")}
                      value={String(cfg.botToken ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { botToken: e.target.value })}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Channel ID", "ID del canal")}</span>
                    <input
                      type="text"
                      placeholder={L("Empty = reply in the Trigger's channel and thread", "Vacío = responder en el canal e hilo del Trigger")}
                      value={String(cfg.chatId ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { chatId: e.target.value })}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Or incoming webhook URL", "O URL de webhook entrante")}</span>
                    <input
                      type="text"
                      placeholder="https://hooks.slack.com/services/..."
                      value={String(cfg.webhookUrl ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { webhookUrl: e.target.value })}
                    />
                  </label>
                </>
              ) : channel === "telegram" ? (
                <>
                  <label className="field">
                    <span>Bot Token</span>
                    <input
                      type="password"
                      placeholder={L("Empty = inherit from the Telegram Trigger or ${TELEGRAM_BOT_TOKEN}", "Vacío = heredar del Trigger de Telegram o ${TELEGRAM_BOT_TOKEN}")}
                      value={String(cfg.botToken ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { botToken: e.target.value })
                      }
                    />
                  </label>
                  <label className="field">
                    <span>Chat ID destino</span>
                    <input
                      type="text"
                      placeholder={L("Empty = reply in the Trigger's chat", "Vacío = responder al mismo chat del Trigger")}
                      value={String(cfg.chatId ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { chatId: e.target.value })
                      }
                    />
                  </label>
                </>
              ) : channel === "teams" ? (
                <label className="field">
                  <span>{L("Workflow webhook URL", "URL del webhook del flujo de Teams")}</span>
                  <input
                    type="password"
                    placeholder="${TEAMS_WEBHOOK_URL}"
                    value={String(cfg.webhookUrl ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { webhookUrl: e.target.value })}
                  />
                  <small>{L("In Teams: the channel's menu → Workflows → \"Post to a channel when a webhook request is received\". The address is a key: better save it as ${secret:teams}.", "En Teams: menú del canal → Flujos de trabajo → «Publicar en un canal cuando se reciba una solicitud de webhook». La dirección funciona como una clave: mejor guárdala como ${secret:teams}.")}</small>
                </label>
              ) : (
                <label className="field">
                  <span>Webhook URL</span>
                  <input
                    type="text"
                    placeholder={
                      channel === "discord"
                        ? "https://discord.com/api/webhooks/..."
                        : "https://ejemplo.com/webhook"
                    }
                    value={String(cfg.webhookUrl ?? "")}
                    onChange={(e) =>
                      updateNodeConfig(node.id, { webhookUrl: e.target.value })
                    }
                  />
                </label>
              )}

              <label className="field">
                <span>{L("Message template", "Plantilla del mensaje")}</span>
                <textarea
                  rows={4}
                  value={String(cfg.messageTemplate ?? "{{agent_output}}")}
                  onChange={(e) =>
                    updateNodeConfig(node.id, {
                      messageTemplate: e.target.value,
                    })
                  }
                />
              </label>
              <VarInserter
                onInsert={(v) =>
                  updateNodeConfig(node.id, {
                    messageTemplate: `${String(cfg.messageTemplate ?? "")}${v}`,
                  })
                }
              />
            </>
          );
}
