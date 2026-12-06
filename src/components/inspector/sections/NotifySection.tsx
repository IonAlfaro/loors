

import { VarInserter } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function NotifySection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
          const channel = String(cfg.channel ?? "telegram");
          return (
            <>
              <label className="field">
                <span>{L("Delivery channel", "Canal de envío")}</span>
                <select
                  value={channel}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { channel: e.target.value })
                  }
                >
                  <option value="telegram">Telegram Bot</option>
                  <option value="slack">Slack</option>
                  <option value="discord">Discord Webhook</option>
                  <option value="webhook">Webhook HTTP (JSON POST)</option>
                </select>
              </label>

              {channel === "slack" ? (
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
