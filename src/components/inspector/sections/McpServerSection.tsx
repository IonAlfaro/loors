import { PlugZap } from "lucide-react";


import { MCP_PRESETS } from "../helpers";
import type { InspectorCtx } from "../nodeView";

export function McpServerSection({ ctx }: { ctx: InspectorCtx }) {
  const { locale, L, updateNodeTitle, updateNodeConfig, mcpTools, mcpTesting, mcpError, handleTestMcp, cfg, node } = ctx;
  return (
    <>
          <>
            <div className="field">
              <span>{L("Quick MCP presets", "Presets rápidos de MCP")}</span>
              <div className="tool-chips">
                {Object.entries(MCP_PRESETS).map(([label, preset]) => (
                  <button
                    key={label}
                    type="button"
                    className="btn-mini"
                    onClick={() => {
                      updateNodeTitle(node.id, `MCP: ${label}`);
                      updateNodeConfig(node.id, preset);
                    }}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>
            <label className="field">
              <span>{L("Server name (prefix mcp__name__)", "Nombre del servidor (prefijo mcp__nombre__)")}</span>
              <input
                type="text"
                value={String(cfg.serverName ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { serverName: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Command (stdio)", "Comando (stdio)")}</span>
              <input
                type="text"
                placeholder={L("npx / uvx / node / binary", "npx / uvx / node / binario")}
                value={String(cfg.command ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { command: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Arguments", "Argumentos")}</span>
              <input
                type="text"
                placeholder="-y @modelcontextprotocol/server-filesystem ."
                value={String(cfg.args ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { args: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("Env JSON (use ${VAR} for secrets)", "Env JSON (usa ${VAR} para secretos)")}</span>
              <textarea
                rows={3}
                value={String(cfg.envJson ?? "{}")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { envJson: e.target.value })
                }
              />
            </label>
            <label className="field">
              <span>{L("HTTP URL (Streamable HTTP; replaces the command)", "URL HTTP (Streamable HTTP; sustituye al comando)")}</span>
              <input
                type="text"
                placeholder="https://mcp.company.internal/mcp"
                value={String(cfg.url ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { url: e.target.value })}
              />
            </label>
            {String(cfg.url ?? "").trim() !== "" && (
              <>
                <label className="field">
                  <span>{L("OAuth connection (optional)", "Conexión OAuth (opcional)")}</span>
                  <input
                    type="text"
                    list="loors-accounts"
                    value={String(cfg.connection ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { connection: e.target.value })}
                  />
                </label>
                <label className="field">
                  <span>{L("Headers JSON (use ${VAR} for credentials)", "Headers JSON (usa ${VAR} para credenciales)")}</span>
                  <textarea
                    rows={3}
                    value={String(cfg.headersJson ?? "{}")}
                    onChange={(e) => updateNodeConfig(node.id, { headersJson: e.target.value })}
                  />
                </label>
                <label className="field">
                  <span>{L("This server is on a private network", "Este servidor está en una red privada")}</span>
                  <input
                    type="checkbox"
                    checked={cfg.allowPrivateNetwork === true}
                    onChange={(e) => updateNodeConfig(node.id, { allowPrivateNetwork: e.target.checked })}
                  />
                </label>
              </>
            )}
            <label className="field">
              <span>{L("Tool allowlist (optional, comma-separated)", "Lista de herramientas permitidas (opcional, separadas por coma)")}</span>
              <input
                type="text"
                placeholder={L("e.g. get_issue, add_comment (empty = all)", "Ej: get_issue, add_comment (vacío = todas)")}
                value={String(cfg.allowedTools ?? "")}
                onChange={(e) =>
                  updateNodeConfig(node.id, { allowedTools: e.target.value })
                }
              />
            </label>
            <button
              type="button"
              className="btn-secondary"
              disabled={mcpTesting}
              onClick={() => handleTestMcp(cfg)}
            >
              <PlugZap size={14} />
              <span>
                {mcpTesting
                  ? L("Testing MCP connection…", "Probando conexión MCP…")
                  : L("Test MCP & list tools", "Probar MCP y listar herramientas")}
              </span>
            </button>
            {mcpError && <div className="hw-error">{mcpError}</div>}
            {mcpTools !== null && (
              <div className="scanned-models">
                <div className="hw-note">
                  {locale === "es"
                    ? `${mcpTools.length} herramienta(s) descubierta(s):`
                    : `${mcpTools.length} tool(s) discovered:`}
                </div>
                {mcpTools.map((t) => (
                  <div key={t.name} className="installed-item">
                    <div className="installed-meta">
                      <div className="installed-name">{t.name}</div>
                      <div className="installed-path">{t.description}</div>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </>
    </>
  );
}
