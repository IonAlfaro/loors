/** Settings: MCP servers. */

import { useEffect, useState } from "react";
import { PlugZap, Plus, Trash2 } from "lucide-react";
import { invoke } from "../lib/bridge";
import { splitArguments } from "../lib/commandArguments";
import { useI18n } from "../i18n";
import type { SavedMcpServer } from "../types/graph";
import { Notice } from "./Notice";
import { tr, translator } from "../translations/translate.ts";

interface McpToolInfo {
  name: string;
  description: string;
}

interface McpSettingsPanelProps {
  onNotice?: (msg: string) => void;
}

export function McpSettingsPanel({ onNotice }: McpSettingsPanelProps) {
  const { locale } = useI18n();
  const L = translator(locale);
  const [servers, setServers] = useState<SavedMcpServer[]>([]);
  const [loading, setLoading] = useState(true);
  const [testingId, setTestingId] = useState<string | null>(null);
  const [testResults, setTestResults] = useState<Record<string, string>>({});

  const [adding, setAdding] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [name, setName] = useState("");
  const [command, setCommand] = useState("npx");
  const [argsText, setArgsText] = useState("");
  const [envText, setEnvText] = useState("");

  useEffect(() => {
    invoke<SavedMcpServer[]>("get_mcp_servers")
      .then((list) => setServers(list))
      .catch((err) => setError(String(err)))
      .finally(() => setLoading(false));
  }, []);

  /** Edits the list as it is stored now: the one shown may be old, or have failed to load. */
  const persist = async (edit: (stored: SavedMcpServer[]) => SavedMcpServer[], toast?: string) => {
    setSaving(true);
    setError(null);
    try {
      const stored = await invoke<SavedMcpServer[]>("get_mcp_servers");
      await invoke("save_mcp_servers", { servers: edit(stored) });
      setServers(await invoke<SavedMcpServer[]>("get_mcp_servers"));
      if (toast) onNotice?.(toast);
      return true;
    } catch (err) {
      setError(String(err));
      return false;
    } finally {
      setSaving(false);
    }
  };

  const handleAdd = async () => {
    const cleanName = name.trim();
    const cleanCmd = command.trim();
    if (!cleanName || !cleanCmd) return;
    const args = splitArguments(argsText);
    const env: Record<string, string> = {};
    for (const line of envText.split("\n")) {
      const idx = line.indexOf("=");
      if (idx > 0) {
        const k = line.slice(0, idx).trim();
        const v = line.slice(idx + 1).trim();
        if (k) env[k] = v;
      }
    }
    const created: SavedMcpServer = {
      id: `mcp-${Date.now().toString(36)}`,
      name: cleanName,
      enabled: true,
      command: cleanCmd,
      args,
      env,
      allowedTools: [],
    };
    const saved = await persist(
      (stored) => [...stored, created],
      tr(locale, "MCP server '{cleanName}' saved for Agent Mode.", { cleanName })
    );
    if (!saved) return;
    setAdding(false);
    setName("");
    setCommand("npx");
    setArgsText("");
    setEnvText("");
  };

  const handleTest = async (srv: SavedMcpServer) => {
    setTestingId(srv.id);
    setTestResults((prev) => ({
      ...prev,
      [srv.id]: tr(locale, "Connecting..."),
    }));
    try {
      const tools = await invoke<McpToolInfo[]>("test_mcp_server", {
        config: {
          name: srv.name,
          command: srv.command,
          args: srv.args,
          env: srv.env,
          allowedTools: srv.allowedTools,
        },
        workspace: ".",
      });
      setTestResults((prev) => ({
        ...prev,
        [srv.id]:
          tools.length > 0
            ? `OK (${tools.length}): ${tools.slice(0, 6).map((t) => t.name).join(", ")}${tools.length > 6 ? "..." : ""}`
            : tr(locale, "Connected (0 tools)."),
      }));
    } catch (err) {
      setTestResults((prev) => ({
        ...prev,
        [srv.id]: `Error: ${String(err)}`,
      }));
    } finally {
      setTestingId(null);
    }
  };

  return (
    <div className="mcp-settings">
      <div className="mcp-list-head">
        <p>{L("Connect tools that the agent can use in its conversations.")}</p>
        {!adding && (
          <button type="button" className="btn-primary" onClick={() => setAdding(true)}>
            <Plus size={14} /> {L("Add server")}
          </button>
        )}
      </div>

      {error && <Notice className="mcp-settings-error">{error}</Notice>}

      {loading ? (
        <p className="mcp-settings-note" role="status">{L("Loading servers…")}</p>
      ) : servers.length > 0 ? (
        <ul className="mcp-server-list">
          {servers.map((server) => (
            <li key={server.id}>
              <div className="mcp-server-row">
                <span className="mcp-server-icon"><PlugZap size={16} /></span>
                <div className="mcp-server-meta">
                  <strong className="truncate-text" title={server.name}>{server.name}</strong>
                  <code className="truncate-text" title={server.command}>
                    {server.command} {server.args.length > 0 ? L("· {count} protected arguments", { count: server.args.length }) : ""}
                  </code>
                </div>
                <div className="mcp-server-actions">
                  <label className="mcp-server-enabled">
                    <span>{server.enabled ? L("Enabled") : L("Disabled")}</span>
                    <input type="checkbox" role="switch" checked={server.enabled} disabled={saving}
                      aria-label={`${L("Enable")} ${server.name}`}
                      onChange={(event) => {
                        const enabled = event.target.checked;
                        void persist((stored) => stored.map((item) => item.id === server.id ? { ...item, enabled } : item));
                      }} />
                  </label>
                  <button type="button" className="btn-secondary" disabled={testingId !== null || saving} onClick={() => void handleTest(server)}>
                    {testingId === server.id ? L("Testing…") : L("Test")}
                  </button>
                  <button type="button" className="icon-btn danger" disabled={saving || testingId === server.id}
                    aria-label={`${L("Remove")} ${server.name}`}
                    title={L("Remove server")}
                    onClick={() => void persist((stored) => stored.filter((item) => item.id !== server.id), L("MCP server removed."))}>
                    <Trash2 size={14} />
                  </button>
                </div>
              </div>
              {testResults[server.id] && (
                <p className="mcp-test-result" data-error={testResults[server.id].startsWith("Error:")} role="status">
                  {testResults[server.id]}
                </p>
              )}
            </li>
          ))}
        </ul>
      ) : !adding && !error && (
        <div className="mcp-settings-empty">
          <span className="mcp-server-icon"><PlugZap size={18} /></span>
          <div>
            <strong>{L("No servers configured")}</strong>
            <p>{L("Add a server to make its tools available to Agent Mode.")}</p>
          </div>
        </div>
      )}

      {adding && (
        <form className="mcp-add-form" onSubmit={(event) => { event.preventDefault(); if (!loading && !saving) void handleAdd(); }}>
          <h3>{L("New MCP server")}</h3>
          <div className="mcp-form-grid">
            <label className="field">
              <span>{L("Name")}</span>
              <input type="text" value={name} placeholder="filesystem" autoFocus required onChange={(event) => setName(event.target.value)} />
            </label>
            <label className="field">
              <span>{L("Command")}</span>
              <input type="text" value={command} placeholder="npx" required onChange={(event) => setCommand(event.target.value)} />
            </label>
          </div>
          <label className="field">
            <span>{L("Arguments")}</span>
            <input type="text" value={argsText} onChange={(event) => setArgsText(event.target.value)}
              placeholder={L("Separate arguments with spaces; use quotes for one that has them")} />
              <small>{L("Arguments are protected at rest, but may be visible to other processes while the server runs. Prefer environment variables for secrets when supported.")}</small>
          </label>
          <details className="mcp-form-advanced">
            <summary>{L("Environment variables")}</summary>
            <label className="field">
              <span>{L("Optional · one KEY=VALUE per line")}</span>
              <textarea rows={3} value={envText} onChange={(event) => setEnvText(event.target.value)}
                placeholder={"API_TOKEN=${API_TOKEN}"} />
            </label>
          </details>
          <div className="mcp-form-footer">
            <button type="button" className="btn-secondary" disabled={saving} onClick={() => setAdding(false)}>
              {L("Cancel")}
            </button>
            <button type="submit" className="btn-primary" disabled={loading || saving || !name.trim() || !command.trim()}>
              {saving ? L("Saving…") : L("Add server")}
            </button>
          </div>
        </form>
      )}
    </div>
  );
}
