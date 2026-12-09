import {  } from "lucide-react";


import type { InspectorCtx } from "../nodeView";

export function DatabaseSection({ ctx }: { ctx: InspectorCtx }) {
  const { L, updateNodeConfig, cfg, node } = ctx;
  return (
    <>
          <>
            <div className="hw-note">
              {L(
                "The SQL is static: put values in Parameters, never {{variables}} in the query. Read mode cannot modify anything; write mode must be chosen explicitly. For PostgreSQL / MySQL use a database user with only the permissions the workflow needs.",
                "El SQL es fijo: pon los valores en Parámetros, nunca {{variables}} en la consulta. El modo lectura no puede modificar nada; el modo escritura hay que elegirlo explícitamente. En PostgreSQL / MySQL usa un usuario de base de datos con solo los permisos que el flujo de trabajo necesita.",
              )}
            </div>
            <label className="field">
              <span>{L("Engine", "Motor")}</span>
              <select
                value={String(cfg.engine ?? "sqlite")}
                onChange={(e) => updateNodeConfig(node.id, { engine: e.target.value })}
              >
                <option value="sqlite">SQLite ({L("file in the workspace", "archivo en el workspace")})</option>
                <option value="postgres">PostgreSQL</option>
                <option value="mysql">MySQL / MariaDB</option>
                <option value="mssql">SQL Server</option>
                <option value="oracle">Oracle ({L("needs Oracle Instant Client", "requiere Oracle Instant Client")})</option>
              </select>
            </label>
            {String(cfg.engine ?? "sqlite") === "sqlite" ? (
              <label className="field">
                <span>{L("Database file (inside the workspace)", "Archivo de base de datos (dentro del workspace)")}</span>
                <input
                  type="text"
                  placeholder=".loors/db/loors.sqlite"
                  value={String(cfg.path ?? "")}
                  onChange={(e) => updateNodeConfig(node.id, { path: e.target.value })}
                />
              </label>
            ) : (
              <label className="field">
                <span>{L("Connection URL (use an environment variable, never the password itself)", "URL de conexión (usa una variable de entorno, nunca la contraseña en claro)")}</span>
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
              <span>{L("Mode", "Modo")}</span>
              <select
                value={String(cfg.mode ?? "read")}
                onChange={(e) => updateNodeConfig(node.id, { mode: e.target.value })}
              >
                <option value="read">{L("Read only (SELECT)", "Solo lectura (SELECT)")}</option>
                <option value="write">{L("Read and write", "Lectura y escritura")}</option>
              </select>
            </label>
            {String(cfg.mode ?? "read") === "write" && String(cfg.engine ?? "sqlite") === "sqlite" && (
              <>
                <label className="field">
                  <span>{L("Create the database if it does not exist", "Crear la base de datos si no existe")}</span>
                  <input
                    type="checkbox"
                    checked={Boolean(cfg.createIfMissing ?? false)}
                    onChange={(e) => updateNodeConfig(node.id, { createIfMissing: e.target.checked })}
                  />
                </label>
                <label className="field">
                  <span>{L("Initial schema (runs only when the file is created)", "Esquema inicial (solo se ejecuta al crear el archivo)")}</span>
                  <textarea
                    rows={4}
                    placeholder="CREATE TABLE notas (id INTEGER PRIMARY KEY, texto TEXT);"
                    value={String(cfg.schemaSql ?? "")}
                    onChange={(e) => updateNodeConfig(node.id, { schemaSql: e.target.value })}
                  />
                </label>
              </>
            )}
            <label className="field">
              <span>
                {String(cfg.engine ?? "sqlite") === "postgres"
                  ? L("SQL (one statement, use $1, $2… for values)", "SQL (una sentencia, usa $1, $2… para los valores)")
                  : String(cfg.engine ?? "sqlite") === "oracle"
                    ? L("SQL (one statement, use :1, :2… once each, in order)", "SQL (una sentencia, usa :1, :2… una vez cada uno y en orden)")
                    : String(cfg.engine ?? "sqlite") === "mssql"
                      ? L("SQL (one statement, use @P1, @P2… for values)", "SQL (una sentencia, usa @P1, @P2… para los valores)")
                      : L("SQL (one statement, use ? for values)", "SQL (una sentencia, usa ? para los valores)")}
              </span>
              <textarea
                rows={4}
                value={String(cfg.query ?? "")}
                onChange={(e) => updateNodeConfig(node.id, { query: e.target.value })}
              />
            </label>
            <label className="field">
              <span>{L('Parameters (JSON array, supports {{variables}}; use {"type":"int","value":"{{x}}"} to convert text)', 'Parámetros (array JSON, admite {{variables}}; usa {"type":"int","value":"{{x}}"} para convertir texto)')}</span>
              <textarea
                rows={2}
                placeholder='["{{agent_output}}", 5]'
                value={String(cfg.paramsTemplate ?? "[]")}
                onChange={(e) => updateNodeConfig(node.id, { paramsTemplate: e.target.value })}
              />
            </label>
            <label className="field">
              <span>{L("Max rows (1–10000)", "Máximo de filas (1–10000)")}</span>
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
              <span>{L("Timeout in seconds", "Tiempo máximo en segundos")}</span>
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
