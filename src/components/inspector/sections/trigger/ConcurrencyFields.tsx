/** What a trigger does when an event arrives during a run. */

import { RichText } from "../../../RichText";
import type { InspectorCtx } from "../../nodeView";

export function ConcurrencyFields({ ctx }: { ctx: InspectorCtx }) {
  const { cfg, L, updateNodeConfig, node } = ctx;
          const concurrencyPolicy = String(cfg.concurrencyPolicy ?? "");
          const maxConcurrent = Number(cfg.maxConcurrent ?? 2);
  return (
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
  );
}
