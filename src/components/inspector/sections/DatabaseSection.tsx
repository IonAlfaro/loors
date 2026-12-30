/** Inspector section of the database node. */

import {  } from "lucide-react";


import type { InspectorCtx } from "../nodeView";

export function DatabaseSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <div className="hw-note">
              {L("The SQL is static: put values in Parameters, never {{variables}} in the query. Read mode cannot modify anything; write mode must be chosen explicitly. For PostgreSQL / MySQL use a database user with only the permissions the workflow needs.")}
            </div>
            <label className="field">
              <span>{L("Engine")}</span>
              <select
                value={String(cfg.engine ?? "sqlite")}
                onChange={(e) => updateNodeConfig(node.id, { engine: e.target.value })}
              >
                <option value="sqlite">SQLite ({L("file in the workspace")})</option>
                <option value="postgres">PostgreSQL</option>
                <option value="mysql">MySQL / MariaDB</option>
                <option value="mssql">SQL Server</option>
                <option value="oracle">Oracle ({L("needs Oracle Instant Client")})</option>
              </select>
            </label>
            {String(cfg.engine ?? "sqlite") === "sqlite" ? (
              <label className="field">
                <span>{L("Database file (inside the workspace)")}</span>
                <input
                  type="text"
                  placeholder=".loors/db/loors.sqlite"
                  value={String(cfg.path ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { path: e.target.value })}
                />
              </label>
            ) : (
              <label className="field">
                <span>{L("Connection URL (use an environment variable, never the password itself)")}</span>
                <input
                  type="text"
                  placeholder={
                    String(cfg.engine) === "mysql"
                      ? "${DB_URL}  →  mysql://user:pass@host:3306/db"
                      : String(cfg.engine) === "oracle"
                        ? "${DB_URL}  →  oracle://user:pass@host:1521/SERVICE"
                        : String(cfg.engine) === "mssql"
                          ? "${DB_URL}  →  mssql://user:pass@host:1433/db"
                          : "${DB_URL}  →  postgres://user:pass@host:5432/db"
                  }
                  value={String(cfg.connectionUrl ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { connectionUrl: e.target.value })}
                />
              </label>
            )}
            <label className="field">
              <span>{L("Mode")}</span>
              <select
                value={String(cfg.mode ?? "read")}
                onChange={(e) => updateNodeConfig(node.id, { mode: e.target.value })}
              >
                <option value="read">{L("Read only (SELECT)")}</option>
                <option value="write">{L("Read and write")}</option>
              </select>
            </label>
            {String(cfg.mode ?? "read") === "write" && String(cfg.engine ?? "sqlite") === "sqlite" && (
              <>
                <label className="field">
                  <span>{L("Create the database if it does not exist")}</span>
                  <input
                    type="checkbox"
                    checked={Boolean(cfg.createIfMissing ?? false)}
                    onChange={(e) => updateNodeConfig(node.id, { createIfMissing: e.target.checked })}
                  />
                </label>
                <label className="field">
                  <span>{L("Initial schema (runs only when the file is created)")}</span>
                  <textarea
                    rows={4}
                    placeholder={L("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);")}
                    value={String(cfg.schemaSql ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { schemaSql: e.target.value })}
                  />
                </label>
              </>
            )}
            <label className="field">
              <span>
                {String(cfg.engine ?? "sqlite") === "postgres"
                  ? L("SQL (one statement, use $1, $2… for values)")
                  : String(cfg.engine ?? "sqlite") === "oracle"
                    ? L("SQL (one statement, use :1, :2… once each, in order)")
                    : String(cfg.engine ?? "sqlite") === "mssql"
                      ? L("SQL (one statement, use @P1, @P2… for values)")
                      : L("SQL (one statement, use ? for values)")}
              </span>
              <textarea
                rows={4}
                value={String(cfg.query ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { query: e.target.value })}
              />
            </label>
            <label className="field">
              <span>{L("Parameters (JSON array, supports {{variables}}; use {\"type\":\"int\",\"value\":\"{{x}}\"} to convert text)")}</span>
              <textarea
                rows={2}
                placeholder='["{{agent_output}}", 5]'
                value={String(cfg.paramsTemplate ?? "[]")}
                onChange={(e) => updateNodeConfig(node.id, { paramsTemplate: e.target.value })}
              />
            </label>
            <label className="field">
              <span>{L("Max rows (1–10000)")}</span>
              <input
                type="number"
                min={1}
                max={10000}
                value={Number(cfg.maxRows ?? 200)}
                onChange={(e) =>
                  updateNodeConfig(node.id, { maxRows: Math.min(10000, Math.max(1, Number(e.target.value))) })
                }
              />
            </label>
            <label className="field">
              <span>{L("Timeout in seconds")}</span>
              <input
                type="number"
                min={1}
                max={600}
                value={Number(cfg.timeoutSeconds ?? 30)}
                onChange={(e) =>
                  updateNodeConfig(node.id, { timeoutSeconds: Math.min(600, Math.max(1, Number(e.target.value))) })
                }
              />
            </label>
          </>
    </>
  );
}
