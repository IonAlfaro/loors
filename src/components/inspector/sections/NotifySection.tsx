/** Inspector section of the notify node. */



import { CONNECTED_ACCOUNTS_ENABLED } from "../../../lib/experimentalFeatures";
import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function NotifySection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
          const channel = String(cfg.channel ?? "telegram");
          return (
            <>
              <label className="field">
                <span>{L("Send when the workflow fails")}</span>
                <input
                  type="checkbox"
                  checked={cfg.onFailure === true}
                  onChange={(e) => updateNodeConfig(node.id, { onFailure: e.target.checked })}
                />
                <small>{L("Leave this node unconnected. The message can use {{workflow_name}}, {{failed_step}}, {{error}} and {{run_id}}.")}</small>
              </label>
              <label className="field">
                <span>{L("Delivery channel")}</span>
                <select
                  value={channel}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { channel: e.target.value })
                  }
                >
                  <option value="email">{L("Email (SMTP)")}</option>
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
                    ["to", L("To"), L("manager@company.com"), "text"],
                    ["subject", L("Subject"), L("Empty = Loors: workflow name"), "text"],
                    ["smtpHost", L("SMTP server"), L("smtp.company.com"), "text"],
                    ["smtpPort", L("Port"), "587", "number"],
                    ["smtpUser", L("User"), L("alerts@company.com"), "text"],
                    ["smtpPassword", L("Password"), "${SMTP_PASSWORD}", "password"],
                    ["from", L("From"), L("Empty = the user"), "text"],
                    ["connection", L("OAuth connection (replaces the password)"), "ms365-mail", "text"],
                  ] as const).filter(([key]) => key !== "connection" || CONNECTED_ACCOUNTS_ENABLED || Boolean(cfg.connection)).map(([key, label, placeholder, type]) => (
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
                    <span>{L("Bot token (xoxb-…)")}</span>
                    <input
                      type="password"
                      placeholder={L("Empty = inherit from the Slack Trigger or ${SLACK_BOT_TOKEN}")}
                      value={String(cfg.botToken ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { botToken: e.target.value })}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Channel ID")}</span>
                    <input
                      type="text"
                      placeholder={L("Empty = reply in the Trigger's channel and thread")}
                      value={String(cfg.chatId ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { chatId: e.target.value })}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Or incoming webhook URL")}</span>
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
                      placeholder={L("Empty = inherit from the Telegram Trigger or ${TELEGRAM_BOT_TOKEN}")}
                      value={String(cfg.botToken ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { botToken: e.target.value })
                      }
                    />
                  </label>
                  <label className="field">
                    <span>{L("Destination Chat ID")}</span>
                    <input
                      type="text"
                      placeholder={L("Empty = reply in the Trigger's chat")}
                      value={String(cfg.chatId ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { chatId: e.target.value })
                      }
                    />
                  </label>
                </>
              ) : channel === "teams" ? (
                <label className="field">
                  <span>{L("Workflow webhook URL")}</span>
                  <input
                    type="password"
                    placeholder="${TEAMS_WEBHOOK_URL}"
                    value={String(cfg.webhookUrl ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { webhookUrl: e.target.value })}
                  />
                  <small>{L("In Teams: the channel's menu → Workflows → \"Post to a channel when a webhook request is received\". The address is a key: better save it as ${secret:teams}.")}</small>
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
                <span>{L("Message template")}</span>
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
