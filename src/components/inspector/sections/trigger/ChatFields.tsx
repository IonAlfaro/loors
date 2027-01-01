/** Trigger fields for messages from Slack and Telegram. */

import { RichText } from "../../../RichText";
import type { InspectorCtx } from "../../nodeView";

export function SlackFields({ ctx }: { ctx: InspectorCtx }) {
  const { L, cfg, updateNodeConfig, node, fieldWarning } = ctx;
  return (
    <>
      <label className="field">
        <span>{L("App-level token (xapp-…, scope connections:write)")}</span>
        <input
          type="password"
          placeholder="${SLACK_APP_TOKEN}"
          value={String(cfg.slackAppToken ?? "")}
          onChange={(e) => updateNodeConfig(node.id, { slackAppToken: e.target.value })}
        />
        {fieldWarning("slackAppToken")}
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
        {fieldWarning("slackAllowedChannels")}
      </label>
      <div className="hw-note">
        {L("The app connects out to Slack (Socket Mode): no public URL or open port. At least one allowed channel or user is required; when both are set, both must match.")}
      </div>
    </>
  );
}

export function TelegramFields({ ctx }: { ctx: InspectorCtx }) {
  const { L, cfg, updateNodeConfig, node, fieldWarning } = ctx;
  return (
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
        {fieldWarning("botToken")}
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
        {fieldWarning("allowedChatId")}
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
  );
}
