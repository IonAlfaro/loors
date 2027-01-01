/** Trigger fields for a webhook and for a schedule. */

import { RichText } from "../../../RichText";
import type { InspectorCtx } from "../../nodeView";

export function WebhookFields({ ctx }: { ctx: InspectorCtx }) {
  const { cfg, L, updateNodeConfig, node, fieldWarning } = ctx;
  const port = Number(cfg.webhookPort ?? 14290);
  return (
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
        {fieldWarning("webhookToken")}
      </label>
      <div className="hw-note">
        Endpoint: <code>POST http://127.0.0.1:{port}/trigger</code>
        <br />
        {<RichText text={L("Requires <code>Authorization: Bearer <token></code> header. Starts with <strong>Run</strong> or <code>loors up</code>.")} />}
      </div>
    </>
  );
}

export function CronFields({ ctx }: { ctx: InspectorCtx }) {
  const { L, cfg, updateNodeConfig, node, fieldWarning } = ctx;
  return (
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
        {fieldWarning("cronExpr")}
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
  );
}

export function IntervalFields({ ctx }: { ctx: InspectorCtx }) {
  const { cfg, L, updateNodeConfig, node } = ctx;
  const mins = Number(cfg.intervalMinutes ?? 30);
  return (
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
        {<RichText text={L("Triggers automatically every {mins} min with <strong>Run</strong> or <code>loors up</code>.").replace("{mins}", String(mins))} />}
      </div>
    </>
  );
}
