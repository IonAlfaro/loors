/** Inspector section of the HTTP request node. */
import { CONNECTED_ACCOUNTS_ENABLED } from "../../../lib/experimentalFeatures";



import type { InspectorCtx } from "../nodeView";

export function HttpRequestSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <label className="field">
              <span>{L("HTTP method")}</span>
              <select
                value={String(cfg.method ?? "GET")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { method: e.target.value })
                }
              >
                <option value="GET">GET</option>
                <option value="POST">POST</option>
                <option value="PUT">PUT</option>
                <option value="PATCH">PATCH</option>
                <option value="DELETE">DELETE</option>
              </select>
            </label>
            <label className="field">
              <span>{L("URL (supports {{vars}} and ${ENV_VAR})")}</span>
              <input
                type="text"
                value={String(cfg.url ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { url: e.target.value })
                }
              />
            </label>
            {(CONNECTED_ACCOUNTS_ENABLED || Boolean(cfg.connection)) && (
              <label className="field">
                <span>{L("OAuth connection (id from connections.json, optional)")}</span>
                <input
                  type="text"
                  list="loors-accounts"
                  value={String(cfg.connection ?? "")}
                  onChange={(e) =>
                    updateNodeConfig(node.id, { connection: e.target.value })
                  }
                />
              </label>
            )}
            <label className="field">
              <span>{L("Headers JSON (use \"${TOKEN}\" for secrets)")}</span>
              <textarea
                rows={4}
                value={String(cfg.headersJson ?? "{}")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { headersJson: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("JSON body (for POST/PUT/PATCH)")}</span>
              <textarea
                rows={4}
                value={String(cfg.bodyTemplate ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { bodyTemplate: e.target.value })
                }
              />
            </label>
          </>
    </>
  );
}
