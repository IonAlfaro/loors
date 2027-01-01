// Configuration fields for workflow triggers.
import type { InspectorCtx } from "../nodeView";
import { WebhookFields, CronFields, IntervalFields } from "./trigger/ServiceFields";
import { SlackFields, TelegramFields } from "./trigger/ChatFields";
import { EmailFields } from "./trigger/EmailFields";
import { ConcurrencyFields } from "./trigger/ConcurrencyFields";

const triggerFields: Record<string, typeof WebhookFields> = {
  webhook: WebhookFields,
  cron: CronFields,
  interval: IntervalFields,
  slack: SlackFields,
  telegram: TelegramFields,
  email: EmailFields,
};

export function TriggerSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  const tType = String(cfg.triggerType ?? "webhook");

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

      {renderTriggerFields(ctx, tType)}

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

      <ConcurrencyFields ctx={ctx} />
    </>
  );
}

function renderTriggerFields(ctx: InspectorCtx, type: string) {
  const Fields = Object.prototype.hasOwnProperty.call(triggerFields, type) ? triggerFields[type] : EmailFields;
  return <Fields ctx={ctx} />;
}
