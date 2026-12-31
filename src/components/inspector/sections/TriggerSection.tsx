

import type { InspectorCtx } from "../nodeView";
import { RichText } from "../../RichText";

export function TriggerSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, fieldWarning, node } = ctx;
          const tType = String(cfg.triggerType ?? "webhook");
          const port = Number(cfg.webhookPort ?? 14290);
          const mins = Number(cfg.intervalMinutes ?? 30);
          const emailMode = String(cfg.emailMode ?? "webhook");
          const emailPort = Number(cfg.emailWebhookPort ?? 14291);
          const emailPollSecs = Number(cfg.emailPollSeconds ?? 60);
          const concurrencyPolicy = String(cfg.concurrencyPolicy ?? "");
          const maxConcurrent = Number(cfg.maxConcurrent ?? 2);

          return (
            <>
              <label className="field">
                <span>{L("Trigger type")}</span>
                <select
                  value={tType}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { triggerType: e.target.value })
                  }
                >
                  <option value="webhook">{L("Local HTTP Webhook (POST /trigger)")}</option>
                  <option value="cron">{L("Cron Schedule (e.g. 0 * * * * UTC)")}</option>
                  <option value="interval">{L("Periodic Interval (every N minutes)")}</option>
                  <option value="telegram">{L("Telegram Bot (receive messages)")}</option>
                  <option value="slack">{L("Slack (Socket Mode: mentions, DMs, slash commands)")}</option>
                  <option value="email">{L("Email Inbound (IMAP, webhook or mailbox API)")}</option>
                </select>
              </label>

              {tType === "webhook" ? (
                <>
                  <label className="field">
                    <span>{L("Local HTTP port (127.0.0.1)")}</span>
                    <input
                      type="number"
                      min={1024}
                      max={65535}
                      value={port}
                      onChange={(e) =>
                        updateNodeConfig(node.id, {
                          webhookPort: Number(e.target.value),
                        })
                      }
                    />
                  </label>
                  <label className="field">
                    <span>{L("Bearer Auth Token (min 32 chars)")}</span>
                    <input
                      type="password"
                      placeholder="${LOORS_WEBHOOK_TOKEN}"
                      value={String(cfg.webhookToken ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { webhookToken: e.target.value })
                      }
                    />
                    {fieldWarning("webhookToken", "Enter a webhook Bearer token (min 32 chars) or ${LOORS_WEBHOOK_TOKEN}.")}
                  </label>
                  <div className="hw-note">
                    Endpoint: <code>POST http://127.0.0.1:{port}/trigger</code>
                    <br />
                    {<RichText text={L("Requires <code>Authorization: Bearer <token></code> header. Starts with <strong>Run</strong> or <code>loors up</code>.")} />}
                  </div>
                </>
              ) : tType === "cron" ? (
                <>
                  <label className="field">
                    <span>{L("Cron expression (UTC)")}</span>
                    <input
                      type="text"
                      placeholder="0 * * * *"
                      value={String(cfg.cronExpr ?? "0 * * * *")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { cronExpr: e.target.value })
                      }
                    />
                    {fieldWarning("cronExpr", "Enter a valid 5-field UTC cron expression (e.g. 0 * * * *) or @hourly.")}
                  </label>
                  <label className="check-inline">
                    <input
                      type="checkbox"
                      checked={cfg.runOnStart === true}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { runOnStart: e.target.checked })
                      }
                    />
                    <span>{L("Also run immediately when service starts")}</span>
                  </label>
                  <div className="hw-note">
                    {<RichText text={L("Standard 5-field UTC format (<code>min hour dom month dow</code>) or <code>@hourly</code>, <code>@daily</code>, <code>@weekly</code>, <code>@monthly</code>. Every 4 hours: <code>0 */4 * * *</code>.")} />}
                  </div>
                </>
              ) : tType === "interval" ? (
                <>
                  <label className="field">
                    <span>{L("Run interval (minutes)")}</span>
                    <input
                      type="number"
                      min={1}
                      max={1440}
                      value={mins}
                      onChange={(e) =>
                        updateNodeConfig(node.id, {
                          intervalMinutes: Math.max(1, Number(e.target.value)),
                        })
                      }
                    />
                  </label>
                  <label className="check-inline">
                    <input
                      type="checkbox"
                      checked={cfg.runOnStart === true}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { runOnStart: e.target.checked })
                      }
                    />
                    <span>{L("Also run immediately when service starts")}</span>
                  </label>
                  <div className="hw-note">
                    {<RichText text={L("Triggers automatically every {mins} min with <strong>Run</strong> or <code>loors up</code>.", { mins })} />}
                  </div>
                </>
              ) : tType === "slack" ? (
                <>
                  <label className="field">
                    <span>{L("App-level token (xapp-…, scope connections:write)")}</span>
                    <input
                      type="password"
                      placeholder="${SLACK_APP_TOKEN}"
                      value={String(cfg.slackAppToken ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { slackAppToken: e.target.value })}
                    />
                    {fieldWarning("slackAppToken", "Enter a Slack app-level token (xapp-…) or reference a variable.")}
                  </label>
                  <label className="field">
                    <span>{L("Bot token (xoxb-…, lets Slack notify nodes answer)")}</span>
                    <input
                      type="password"
                      placeholder="${SLACK_BOT_TOKEN}"
                      value={String(cfg.slackBotToken ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { slackBotToken: e.target.value })}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Allowed channel ID(s)")}</span>
                    <input
                      type="text"
                      placeholder="C0123456789, D0123456789"
                      value={String(cfg.slackAllowedChannels ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { slackAllowedChannels: e.target.value })}
                    />
                  </label>
                  <label className="field">
                    <span>{L("Allowed user ID(s)")}</span>
                    <input
                      type="text"
                      placeholder="U0123456789"
                      value={String(cfg.slackAllowedUsers ?? "")}
                      onChange={(e) => updateNodeConfig(node.id, { slackAllowedUsers: e.target.value })}
                    />
                    {fieldWarning("slackAllowedChannels", "Enter at least one allowed channel or user.")}
                  </label>
                  <div className="hw-note">
                    {L("The app connects out to Slack (Socket Mode): no public URL or open port. At least one allowed channel or user is required; when both are set, both must match.")}
                  </div>
                </>
              ) : tType === "telegram" ? (
                <>
                  <label className="field">
                    <span>Bot Token (@BotFather)</span>
                    <input
                      type="password"
                      placeholder={L("123456:ABC... or ${TELEGRAM_BOT_TOKEN}")}
                      value={String(cfg.botToken ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, { botToken: e.target.value })
                      }
                    />
                    {fieldWarning("botToken", "Enter a Telegram bot token or reference a token variable.")}
                  </label>
                  <label className="field">
                    <span>{L("Allowed Chat ID(s) (required)")}</span>
                    <input
                      type="text"
                      placeholder={L("e.g. 123456789 or ${TELEGRAM_CHAT_ID}")}
                      value={String(cfg.allowedChatId ?? "")}
                      onChange={(e) =>
                        updateNodeConfig(node.id, {
                          allowedChatId: e.target.value,
                        })
                      }
                    />
                    {fieldWarning("allowedChatId", "Enter at least one allowed Telegram Chat ID.")}
                  </label>
                  <label className="field">
                    <span>{L("Also run on its own every (minutes, 0 = never)")}</span>
                    <input
                      type="number"
                      min={0}
                      value={Number(cfg.scheduleMinutes ?? 0)}
                      onChange={(e) =>
                        updateNodeConfig(node.id, {
                          scheduleMinutes: Math.max(0, Math.round(Number(e.target.value)) || 0),
                        })
                      }
                    />
                  </label>
                  {Number(cfg.scheduleMinutes ?? 0) > 0 ? (
                    <label className="field">
                      <span>{L("Message those runs receive")}</span>
                      <input
                        type="text"
                        placeholder="/check"
                        value={String(cfg.scheduleMessage ?? "")}
                        onChange={(e) => updateNodeConfig(node.id, { scheduleMessage: e.target.value })}
                      />
                      <small>{L("As if the first allowed chat had sent it: a Condition on {{prompt}} can tell them apart, and Notify nodes write to that chat.")}</small>
                    </label>
                  ) : null}
                  <div className="hw-note">
                    {<RichText text={L("Uses long polling (<code>getUpdates</code>) with persisted offset checkpoint: no public IP or open ports needed. Supports comma-separated IDs and <code>${ENV}</code> variables.")} />}
                  </div>
                </>
              ) : (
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
                          {fieldWarning("imapHost", "Enter the IMAP server host.")}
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
                          placeholder="quejas@empresa.com"
                          value={String(cfg.imapUser ?? "")}
                          onChange={(e) => updateNodeConfig(node.id, { imapUser: e.target.value })}
                        />
                        {fieldWarning("imapUser", "Enter the IMAP username.")}
                      </label>
                      <label className="field">
                        <span>{L("IMAP Password / App Password")}</span>
                        <input
                          type="password"
                          placeholder="${IMAP_PASSWORD}"
                          value={String(cfg.imapPassword ?? "")}
                          onChange={(e) => updateNodeConfig(node.id, { imapPassword: e.target.value })}
                        />
                        {fieldWarning("imapPassword", "Enter the IMAP password or ${ENV_VAR}.")}
                      </label>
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
                        {fieldWarning("emailPollUrl", "Enter the HTTPS mailbox JSON API URL.")}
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
                        {fieldWarning("emailAuthToken", "Enter an email webhook Bearer token (min 32 chars) or ${LOORS_EMAIL_TOKEN}.")}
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
              )}

              <label className="field">
                <span>{L("Default Payload / Prompt Template")}</span>
                <textarea
                  rows={3}
                  placeholder={L("Use {{payload}} to place incoming webhook, Telegram, or email content")}
                  value={String(cfg.payloadTemplate ?? "")}
                  onChange={(e) =>
                    updateNodeConfig(node.id, {
                      payloadTemplate: e.target.value,
                    })
                  }
                />
              </label>

              <details className="inspector-disclosure">
                <summary>{L("Service concurrency & CLI")}</summary>
                <label className="field">
                  <span>{L("Concurrency policy")}</span>
                  <select
                    value={concurrencyPolicy}
                    onChange={(e) =>
                      updateNodeConfig(node.id, { concurrencyPolicy: e.target.value })
                    }
                  >
                    <option value="">{L("Automatic (skip for cron/interval, queue for events)")}</option>
                    <option value="skip">{L("Skip if already running")}</option>
                    <option value="queue">{L("Queue incoming events (FIFO)")}</option>
                    <option value="parallel">{L("Parallel (up to N concurrent runs)")}</option>
                  </select>
                </label>
                {concurrencyPolicy === "parallel" && (
                  <label className="field">
                    <span>{L("Max concurrent runs")}</span>
                    <input
                      type="number"
                      min={1}
                      max={32}
                      value={maxConcurrent}
                      onChange={(e) =>
                        updateNodeConfig(node.id, {
                          maxConcurrent: Math.max(1, Math.min(32, Number(e.target.value))),
                        })
                      }
                    />
                  </label>
                )}
                <div className="hw-note">
                  {<RichText text={L("Run this workflow as a standalone service with <code>loors up my-workflow.loors.json</code> or multiple together via <code>loors daemon --dir ./workflows</code>.")} />}
                </div>
              </details>
            </>
          );
}
